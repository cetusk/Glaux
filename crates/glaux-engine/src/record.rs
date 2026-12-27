//! 録音: オーディオ入力デバイス → WAV(モノラル。ステレオ指定で入力が 2 ch 以上なら最初の 2 ch をステレオで)。
//!
//! 入力コールバック(オーディオスレッド)はロックフリーのリングバッファに
//! 書くだけで、ファイル書き込みは専用スレッドが行う(CLAUDE.md の RT 条件)。
//! 入力ストリームは録音スレッドが所有し、停止要求で drop → WAV を確定して
//! 結果を返す。cpal の Stream はスレッドをまたげないので、生成から破棄まで
//! 同じスレッドで完結させている。

use crate::output::EngineError;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// リングバッファ容量(サンプル)。48kHz で約 21 秒ぶん。書き込みスレッドは
/// 20ms ごとに空けるので、これが溢れるのは書き込み側が固まったときだけ
const RING_CAP: usize = 1 << 20;

/// SPSC リングバッファ(f32 をビット列として AtomicU32 に入れる。unsafe なし)。
pub struct Ring {
    buf: Box<[AtomicU32]>,
    /// 書き込んだ総サンプル数(producer が進める)
    head: AtomicUsize,
    /// 読み出した総サンプル数(consumer が進める)
    tail: AtomicUsize,
    /// 溢れて捨てたサンプル数
    dropped: AtomicU64,
    /// OS が知らせた入力の音切れ(バッファのあふれ・不足)の回数
    xruns: AtomicU64,
    /// 直近のピーク(絶対値、f32 のビット列)。正の f32 はビット列の大小と値の大小が
    /// 一致するので fetch_max で最大を取れる
    peak_bits: AtomicU32,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Ring {
            buf: (0..cap).map(|_| AtomicU32::new(0)).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            peak_bits: AtomicU32::new(0),
        }
    }

    /// ピークを記録する(オーディオスレッド)。
    pub fn note_peak(&self, v: f32) {
        self.peak_bits
            .fetch_max(v.abs().to_bits(), Ordering::Relaxed);
    }

    /// ピーク(dBFS)を読み出してリセットする。
    pub fn take_peak_db(&self) -> f32 {
        let p = f32::from_bits(self.peak_bits.swap(0, Ordering::AcqRel));
        20.0 * p.max(1e-6).log10()
    }

    /// producer(オーディオスレッド)。満杯なら捨てて false。
    pub fn push(&self, v: f32) -> bool {
        let cap = self.buf.len();
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        if h - t >= cap {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.buf[h % cap].store(v.to_bits(), Ordering::Relaxed);
        self.head.store(h + 1, Ordering::Release);
        true
    }

    /// producer(オーディオスレッド)。左右の 2 サンプルを組で積む(片方だけ入って組がずれないように)。
    pub fn push_pair(&self, a: f32, b: f32) -> bool {
        let cap = self.buf.len();
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        if h - t + 2 > cap {
            self.dropped.fetch_add(2, Ordering::Relaxed);
            return false;
        }
        self.buf[h % cap].store(a.to_bits(), Ordering::Relaxed);
        self.buf[(h + 1) % cap].store(b.to_bits(), Ordering::Relaxed);
        self.head.store(h + 2, Ordering::Release);
        true
    }

    /// consumer(書き込みスレッド)。溜まっている分を全部 `out` に移す。
    pub fn drain_into(&self, out: &mut Vec<f32>) {
        let cap = self.buf.len();
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        for i in t..h {
            out.push(f32::from_bits(self.buf[i % cap].load(Ordering::Relaxed)));
        }
        self.tail.store(h, Ordering::Release);
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 入力の音切れの回数
    pub fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    /// consumer。1 サンプル取り出す(空なら None。オーディオスレッドで使える: ロック・確保なし)
    pub fn pop(&self) -> Option<f32> {
        let cap = self.buf.len();
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        if t == h {
            return None;
        }
        let v = f32::from_bits(self.buf[t % cap].load(Ordering::Relaxed));
        self.tail.store(t + 1, Ordering::Release);
        Some(v)
    }

    /// consumer。溜まっているサンプル数
    pub fn buffered(&self) -> usize {
        let t = self.tail.load(Ordering::Relaxed);
        self.head.load(Ordering::Acquire).saturating_sub(t)
    }

    /// consumer。溜まりすぎた古い分を `keep` サンプルだけ残して捨てる(聴く音の遅れを詰める)
    pub fn keep_latest(&self, keep: usize) {
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        if h - t > keep {
            self.tail.store(h - keep, Ordering::Release);
        }
    }
}

/// 録音結果。
#[derive(Clone, Debug)]
pub struct RecordResult {
    pub path: PathBuf,
    pub frames: u64,
    pub sample_rate: u32,
    /// 1 = モノラル、2 = ステレオ
    pub channels: u16,
    /// 入力がフルスケールを超えた(WAV 上でクリップした)サンプル数
    pub clipped: u64,
    /// リングバッファ溢れで失ったサンプル数(0 が正常)
    pub dropped: u64,
    /// OS が知らせた入力の音切れの回数(パソコンが忙しく、入力を取りこぼした。0 が正常)
    pub xruns: u64,
}

/// 聴く用に入力の音を写す小さなリング(約 1.4 秒 @48kHz。出力側が 40ms ほどの遅れで読む)
const TAP_CAP: usize = 1 << 16;

/// 進行中の録音(または入力テスト)。`stop` で確定する。
pub struct Recording {
    stop: Arc<AtomicBool>,
    done: mpsc::Receiver<Result<RecordResult, EngineError>>,
    pub path: Option<PathBuf>,
    pub sample_rate: u32,
    ring: Arc<Ring>,
    /// 入力テストの音(モノラル)の写し。出力で鳴らして自分の声を聴く([`crate::render::ListenTap`])
    pub tap: Option<Arc<Ring>>,
}

impl Recording {
    /// 入力デバイスを開かない、音の写しだけのもの
    #[cfg(test)]
    pub(crate) fn for_test(sample_rate: u32) -> Self {
        Recording {
            stop: Default::default(),
            done: mpsc::channel().1,
            path: None,
            sample_rate,
            ring: Arc::new(Ring::new(1024)),
            tap: Some(Arc::new(Ring::new(1024))),
        }
    }

    /// 入力レベルのピーク(dBFS)を読み出してリセットする。
    pub fn take_peak_db(&self) -> f32 {
        self.ring.take_peak_db()
    }

    /// 録音を止めて WAV を確定する。
    pub fn stop(self) -> Result<RecordResult, EngineError> {
        self.stop.store(true, Ordering::Release);
        self.done
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| EngineError::Stream("録音スレッドが応答しません".into()))?
    }
}

fn device_name(d: &cpal::Device) -> String {
    d.description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| "unknown".into())
}

/// 名前で入力デバイスを探す。
pub fn find_input_device(name: &str) -> Option<cpal::Device> {
    cpal::default_host()
        .input_devices()
        .ok()?
        .find(|d| device_name(d) == name)
}

/// OS 既定の入力デバイス名。
pub fn default_input_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .map(|d| device_name(&d))
}

/// 入力を開始する。`path` があれば 16bit WAV に録音し、None なら
/// レベル測定だけ(入力テスト。音の写し `tap` も作り、出力で聴けるようにする)。
/// `device` は入力デバイス名(None で OS 既定)。
/// `stereo` なら入力が 2 ch 以上のとき最初の 2 ch をステレオで録る(1 ch の入力はモノラル)。
pub fn start_input(
    path: Option<PathBuf>,
    device: Option<&str>,
    stereo: bool,
) -> Result<Recording, EngineError> {
    let tap = path.is_none().then(|| Arc::new(Ring::new(TAP_CAP)));
    let tap_in = tap.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, Arc<Ring>), EngineError>>();
    let stop_flag = stop.clone();
    let out_path = path.clone();
    let device = device.map(str::to_owned);

    std::thread::Builder::new()
        .name("glaux-record".into())
        .spawn(move || {
            let (stream, sample_rate, ring, out_ch) =
                match open_input(device.as_deref(), stereo, tap_in) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(EngineError::Stream(e.to_string())));
                return;
            }
            let _ = ready_tx.send(Ok((sample_rate, ring.clone())));

            let result = match &out_path {
                Some(p) => write_loop(p, sample_rate, out_ch, &ring, &stop_flag),
                None => discard_loop(sample_rate, &ring, &stop_flag),
            };
            drop(stream);
            let _ = done_tx.send(result);
        })
        .map_err(|e| EngineError::Stream(e.to_string()))?;

    let (sample_rate, ring) = ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| EngineError::Stream("入力デバイスの初期化がタイムアウト".into()))??;
    Ok(Recording {
        stop,
        done: done_rx,
        path,
        sample_rate,
        ring,
        tap,
    })
}

/// 入力テスト用: リングを空け続けるだけ(ピークはコールバック側で記録済み)。
fn discard_loop(
    sample_rate: u32,
    ring: &Ring,
    stop: &AtomicBool,
) -> Result<RecordResult, EngineError> {
    let mut chunk = Vec::with_capacity(8192);
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(20));
        ring.drain_into(&mut chunk);
        chunk.clear();
    }
    Ok(RecordResult {
        path: PathBuf::new(),
        frames: 0,
        sample_rate,
        channels: 1,
        clipped: 0,
        dropped: ring.dropped(),
        xruns: ring.xruns(),
    })
}

type Input = (cpal::Stream, u32, Arc<Ring>, u16);

fn open_input(
    name: Option<&str>,
    stereo: bool,
    tap: Option<Arc<Ring>>,
) -> Result<Input, EngineError> {
    let host = cpal::default_host();
    let device = match name {
        Some(n) => find_input_device(n)
            .ok_or_else(|| EngineError::Stream(format!("入力デバイスが見つかりません: {n}")))?,
        None => host.default_input_device().ok_or(EngineError::NoDevice)?,
    };
    let config = device
        .default_input_config()
        .map_err(|e| EngineError::Stream(e.to_string()))?;
    let sample_rate = config.sample_rate();
    let channels = config.channels().max(1) as usize;
    let out_ch: u16 = if stereo && channels >= 2 { 2 } else { 1 };
    let ring = Arc::new(Ring::new(RING_CAP));
    // 音切れ(バッファのあふれ・不足)はよくあることなので数えるだけにする(出力と同じ)。録音なら結果で知らせる
    let err_fn = {
        let ring = ring.clone();
        move |e: cpal::Error| match e.kind() {
            cpal::ErrorKind::Xrun => {
                ring.xruns.fetch_add(1, Ordering::Relaxed);
                tracing::debug!("入力の音切れ: {e}");
            }
            _ => tracing::error!("録音ストリームエラー: {e}"),
        }
    };
    let stream_config = config.config();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            let ring = ring.clone();
            let tap = tap.clone();
            device.build_input_stream(
                stream_config,
                move |data: &[f32], _| {
                    push_frames(&ring, data, channels, out_ch, |v| v);
                    push_tap(tap.as_deref(), data, channels, |v| v);
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let ring = ring.clone();
            let tap = tap.clone();
            device.build_input_stream(
                stream_config,
                move |data: &[i16], _| {
                    push_frames(&ring, data, channels, out_ch, |v| v as f32 / 32768.0);
                    push_tap(tap.as_deref(), data, channels, |v| v as f32 / 32768.0);
                },
                err_fn,
                None,
            )
        }
        other => return Err(EngineError::UnsupportedFormat(other.to_string())),
    }
    .map_err(|e| EngineError::Stream(e.to_string()))?;
    let name = device_name(&device);
    tracing::info!("録音入力: {name} / {sample_rate} Hz / {channels} ch → {out_ch} ch");
    Ok((stream, sample_rate, ring, out_ch))
}

/// 入力フレームを `out_ch`(1 = モノラルに合算、2 = 最初の 2 ch)にしてリングへ
/// (オーディオスレッド。アロケーションなし)。
fn push_frames<T: Copy>(
    ring: &Ring,
    data: &[T],
    channels: usize,
    out_ch: u16,
    conv: impl Fn(T) -> f32,
) {
    if out_ch < 2 || channels < 2 {
        push_mono(ring, data, channels, conv);
        return;
    }
    let mut peak = 0.0f32;
    for frame in data.chunks(channels) {
        let (l, r) = (conv(frame[0]), conv(frame[1.min(frame.len() - 1)]));
        peak = peak.max(l.abs()).max(r.abs());
        ring.push_pair(l, r);
    }
    ring.note_peak(peak);
}

/// 入力テストの音の写し(モノラル)をリングへ(オーディオスレッド。アロケーションなし)。
/// 聴いていない間も積むが、溢れた分は捨てるだけ(出力側が読むときに古い分を詰める)
fn push_tap<T: Copy>(tap: Option<&Ring>, data: &[T], channels: usize, conv: impl Fn(T) -> f32) {
    let Some(tap) = tap else {
        return;
    };
    for frame in data.chunks(channels) {
        let sum: f32 = frame.iter().map(|v| conv(*v)).sum();
        tap.push(sum / channels as f32);
    }
}

/// 入力フレームをモノラル化してリングへ(オーディオスレッド。アロケーションなし)。
fn push_mono<T: Copy>(ring: &Ring, data: &[T], channels: usize, conv: impl Fn(T) -> f32) {
    let mut peak = 0.0f32;
    for frame in data.chunks(channels) {
        let sum: f32 = frame.iter().map(|v| conv(*v)).sum();
        let v = sum / channels as f32;
        peak = peak.max(v.abs());
        ring.push(v);
    }
    ring.note_peak(peak);
}

/// 停止要求まで 20ms ごとにリングを WAV へ書き出す(書き込みスレッド)。
fn write_loop(
    path: &PathBuf,
    sample_rate: u32,
    out_ch: u16,
    ring: &Ring,
    stop: &AtomicBool,
) -> Result<RecordResult, EngineError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| EngineError::Stream(e.to_string()))?;
    }
    let spec = hound::WavSpec {
        channels: out_ch,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer =
        hound::WavWriter::create(path, spec).map_err(|e| EngineError::Stream(e.to_string()))?;
    let mut chunk: Vec<f32> = Vec::with_capacity(8192);
    let mut samples = 0u64;
    let mut clipped = 0u64;
    {
        let mut flush = |chunk: &mut Vec<f32>| -> Result<(), EngineError> {
            for &v in chunk.iter() {
                if v.abs() > 1.0 {
                    clipped += 1;
                }
                let s = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
                writer
                    .write_sample(s)
                    .map_err(|e| EngineError::Stream(e.to_string()))?;
            }
            samples += chunk.len() as u64;
            chunk.clear();
            Ok(())
        };
        loop {
            std::thread::sleep(Duration::from_millis(20));
            ring.drain_into(&mut chunk);
            flush(&mut chunk)?;
            if stop.load(Ordering::Acquire) {
                // 停止後にまだ入力が残っているかもしれないので、もう一度だけ回収
                std::thread::sleep(Duration::from_millis(30));
                ring.drain_into(&mut chunk);
                flush(&mut chunk)?;
                break;
            }
        }
    }
    writer
        .finalize()
        .map_err(|e| EngineError::Stream(e.to_string()))?;
    Ok(RecordResult {
        path: path.clone(),
        frames: samples / out_ch.max(1) as u64,
        sample_rate,
        channels: out_ch,
        clipped,
        dropped: ring.dropped(),
        xruns: ring.xruns(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_roundtrips_and_wraps() {
        let ring = Ring::new(8);
        for i in 0..6 {
            assert!(ring.push(i as f32));
        }
        let mut out = Vec::new();
        ring.drain_into(&mut out);
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        // 容量をまたいで書き続けても順序が保たれる
        for i in 6..12 {
            assert!(ring.push(i as f32));
        }
        out.clear();
        ring.drain_into(&mut out);
        assert_eq!(out, vec![6.0, 7.0, 8.0, 9.0, 10.0, 11.0]);
        // 満杯なら捨てる
        for i in 0..8 {
            assert!(ring.push(i as f32));
        }
        assert!(!ring.push(99.0));
        assert_eq!(ring.dropped(), 1);
    }

    #[test]
    fn write_loop_produces_readable_wav_and_counts_clipping() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rec/take.wav");
        let ring = Arc::new(Ring::new(1024));
        let stop = Arc::new(AtomicBool::new(false));
        // 入力の代わりに 300 サンプル(うち 2 つはクリップ)を積んでから停止
        for i in 0..300 {
            let v = if i == 10 || i == 20 { 1.5 } else { 0.25 };
            ring.push(v);
        }
        stop.store(true, Ordering::Release);
        let r = write_loop(&path, 48_000, 1, &ring, &stop).unwrap();
        assert_eq!(r.frames, 300);
        assert_eq!(r.clipped, 2);
        assert_eq!(r.dropped, 0);
        let reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().sample_rate, 48_000);
        assert_eq!(reader.duration(), 300);
    }

    #[test]
    fn stereo_frames_keep_pairs_and_write_two_channels() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rec/st.wav");
        let ring = Arc::new(Ring::new(1024));
        let stop = Arc::new(AtomicBool::new(false));
        // 4 ch の入力から最初の 2 ch を取る(左 0.5、右 -0.25)
        let data: Vec<f32> = (0..100).flat_map(|_| [0.5f32, -0.25, 0.9, 0.9]).collect();
        push_frames(&ring, &data, 4, 2, |v| v);
        stop.store(true, Ordering::Release);
        let r = write_loop(&path, 48_000, 2, &ring, &stop).unwrap();
        assert_eq!((r.frames, r.channels), (100, 2));
        let mut reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().channels, 2);
        let s: Vec<i16> = reader.samples::<i16>().map(|v| v.unwrap()).collect();
        assert!(s[0] > 16_000 && s[1] < -8_000, "{:?}", &s[..4]);
        // 満杯のときは組ごと捨てる(片方だけ入らない)
        let small = Ring::new(3);
        assert!(small.push_pair(1.0, 2.0));
        assert!(!small.push_pair(3.0, 4.0));
        let mut out = Vec::new();
        small.drain_into(&mut out);
        assert_eq!(out, vec![1.0, 2.0]);
    }

    #[test]
    fn peak_is_tracked_and_reset() {
        let ring = Ring::new(64);
        push_mono(&ring, &[0.1f32, -0.5, 0.25], 1, |v| v);
        let db = ring.take_peak_db();
        assert!((db - 20.0 * 0.5f32.log10()).abs() < 0.01, "{db}");
        // 読み出すとリセットされる
        assert!(ring.take_peak_db() < -100.0);
    }

    #[test]
    fn push_mono_downmixes_channels() {
        let ring = Ring::new(16);
        push_mono(&ring, &[1.0f32, 0.0, 0.5, 0.5], 2, |v| v);
        let mut out = Vec::new();
        ring.drain_into(&mut out);
        assert_eq!(out, vec![0.5, 0.5]);
        push_mono(&ring, &[16384i16, -16384], 1, |v| v as f32 / 32768.0);
        out.clear();
        ring.drain_into(&mut out);
        assert_eq!(out, vec![0.5, -0.5]);
    }
}
