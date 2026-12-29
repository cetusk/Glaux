//! オフラインレンダリングと WAV 書き出し。
//!
//! リアルタイム再生と同じ [`Renderer`](crate::render::Renderer) を使うので、
//! 「聴こえている音がそのまま書き出される」ことが保証される。
//! オーディオデバイスは不要(解析やヘッドレス環境でも使える)。

use crate::data::build_playback_data;
use crate::render::{Renderer, Shared};
use glaux_core::Project;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("プロジェクトにノートがありません")]
    Empty,
    #[error("WAV の書き込みに失敗: {0}")]
    Wav(#[from] hound::Error),
    #[error("書き込み先を作成できません: {0}")]
    Io(#[from] std::io::Error),
    #[error("FLAC の書き出しに失敗: {0}")]
    Flac(String),
    #[error("書き出しに失敗: {0}")]
    Render(String),
}

/// 書き出すファイルの形式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    /// 16 / 24bit 整数、32bit 浮動小数
    #[default]
    Wav,
    /// 可逆圧縮(WAV の半分前後の大きさ)。16 / 24bit 整数のみ
    Flac,
}

impl AudioFormat {
    pub fn extension(self) -> &'static str {
        match self {
            AudioFormat::Wav => "wav",
            AudioFormat::Flac => "flac",
        }
    }
}

/// プロジェクト全体をステレオ・インターリーブの f32 にレンダリングする。
/// 終端はレンダラの自動停止(余韻込み)に任せ、末尾の無音は切り詰める。
pub fn render_project(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
) -> Result<Vec<f32>, ExportError> {
    let _job = crate::budget::heavy();
    render_inner(project, sample_rate, bank, None, true)
}

/// マスターのクリップ防止を通さずに描き出す(トラックを音声にする用。0dBFS を超える音もそのまま)。
/// 呼び出し側で、対象のトラックだけを残してマスターのエフェクトを外したプロジェクトを渡す
pub fn render_stem(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
) -> Result<Vec<f32>, ExportError> {
    let _job = crate::budget::heavy();
    render_inner(project, sample_rate, bank, None, false)
}

/// トラックの音を、エフェクトの後・音量とパンの前で取り出す(音声クリップへの焼き込み用)。
/// 曲の頭からの位置(`sample_rate` のサンプル)`[from, to)` の分をステレオ(インターリーブ)で返す。
/// エフェクトの遅れは差し引く。マスターは通さない。
/// `project` には、取り出すトラック(ソロにしておく)と、そのサイドチェインの元だけを残して渡す
pub fn render_prefader(
    project: &Project,
    track: &glaux_core::TrackId,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    from: u64,
    to: u64,
) -> Result<Vec<f32>, ExportError> {
    let _job = crate::budget::heavy();
    let index = project
        .tracks
        .iter()
        .position(|t| &t.id == track)
        .ok_or(ExportError::Empty)?;
    let to = to.max(from);
    // 遅れの分だけ長めに描いて、頭を捨てる
    let more = to.saturating_add(crate::render::MAX_PDC as u64);
    let (mut out, latency) = render_one(
        project,
        sample_rate,
        bank,
        Some((from, more)),
        false,
        Some(index),
    )?;
    out.drain(..(latency as usize * 2).min(out.len()));
    out.resize((to - from) as usize * 2, 0.0);
    Ok(out)
}

/// 範囲の手前から描き出す長さ(残響・リリース・コンプの立ち上がりの分)
const PREROLL_SECS: f64 = 3.0;
/// 範囲の頭で鳴っている長い音のために遡る上限
const MAX_PREROLL_SECS: f64 = 30.0;

/// 秒の範囲 `[from, to)` だけを描き出す(解析用。曲全体を描き出すより速い)。
/// 範囲の少し手前から描き出して、残響やリリースを含めた「範囲の頭で聞こえている音」にする。
/// 範囲の頭で鳴っているノート・音声クリップは、その頭から鳴らす(最大 30 秒遡る)。
/// 返すのは範囲の分だけ(ステレオ・インターリーブ)。末尾の無音は切り詰めない
pub fn render_project_range(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    from_secs: f64,
    to_secs: f64,
) -> Result<Vec<f32>, ExportError> {
    let _job = crate::budget::heavy();
    let from = (from_secs.max(0.0) * sample_rate) as u64;
    let to = ((to_secs * sample_rate) as u64).max(from);
    render_inner(project, sample_rate, bank, Some((from, to)), true)
}

/// 解析用: マスターのクリップ防止を通さずに描き出す(`range` は秒の範囲。無ければ曲全体)。
/// 防止の掛かり方を測ってから、聞こえる音にするときは [`crate::render::soft_clip`] を通す
pub(crate) fn render_for_analysis_raw(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    range: Option<(f64, f64)>,
) -> Result<Vec<f32>, ExportError> {
    let range = range.map(|(from_secs, to_secs)| {
        let from = (from_secs.max(0.0) * sample_rate) as u64;
        (from, ((to_secs * sample_rate) as u64).max(from))
    });
    render_inner(project, sample_rate, bank, range, false)
}

fn render_inner(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    range: Option<(u64, u64)>,
    master_clip: bool,
) -> Result<Vec<f32>, ExportError> {
    // 曲全体なら、まずいくつかのスレッドに分けて描く(並べられない曲は 1 つで)
    if range.is_none() {
        if let Some(out) = crate::parallel::render_whole(project, sample_rate, bank, master_clip) {
            return Ok(trim_tail(out, sample_rate));
        }
    }
    render_serial(project, sample_rate, bank, range, master_clip)
}

/// 曲全体を 1 つのレンダラで描く(並べて描いた結果と比べる試験用)
#[cfg(test)]
pub(crate) fn render_serial_for_test(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    master_clip: bool,
) -> Result<Vec<f32>, ExportError> {
    render_serial(project, sample_rate, bank, None, master_clip)
}

/// 描き出す長さの上限(秒)。曲の遠くに置いたクリップ・極端に遅いテンポで、何十 GB もの確保を試みて
/// 受け止められない形で落ちていた
pub const MAX_RENDER_SECS: f64 = 3600.0;

/// 曲の終わり + 10 秒(上限 [`MAX_RENDER_SECS`])までのサンプル数
pub(crate) fn render_cap(end_sample: u64, sample_rate: f64) -> u64 {
    let cap = end_sample.saturating_add((10.0 * sample_rate) as u64);
    let max = (MAX_RENDER_SECS * sample_rate) as u64;
    if cap > max {
        tracing::warn!(
            "描き出しを {MAX_RENDER_SECS} 秒で打ち切ります(曲の終わり {end_sample} サンプル)"
        );
    }
    cap.min(max)
}

/// 1 つのレンダラで描く
fn render_serial(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    range: Option<(u64, u64)>,
    master_clip: bool,
) -> Result<Vec<f32>, ExportError> {
    render_one(project, sample_rate, bank, range, master_clip, None).map(|(out, _)| out)
}

/// 1 つのレンダラで描き、波形と出口までの遅れ(サンプル)を返す。
/// `prefader` のトラックは、音量・パン・送りを通さずにそのままマスターへ出す
fn render_one(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    range: Option<(u64, u64)>,
    master_clip: bool,
    prefader: Option<usize>,
) -> Result<(Vec<f32>, u32), ExportError> {
    // CLAP の音源・エフェクトがあれば、このスレッドで書き出し専用のインスタンスを作る
    let has_plugins = !crate::plugins::project_plugins(project).is_empty();
    let slots = if has_plugins {
        Arc::new(crate::plugins::new_slots())
    } else {
        crate::plugins::no_slots().clone()
    };
    let (offline, mut data) = if has_plugins {
        let (offline, map) = crate::plugins::OfflinePlugins::create(project, sample_rate, &slots);
        let mut bank = bank.clone();
        bank.plugin_slots = map;
        (
            Some(offline),
            build_playback_data(project, sample_rate, &bank),
        )
    } else {
        (None, build_playback_data(project, sample_rate, bank))
    };
    if data.events.is_empty() && data.audio_events.is_empty() {
        if let Some(o) = offline {
            o.finish(slots.iter().filter_map(|s| s.take_incoming()).collect());
        }
        return Err(ExportError::Empty);
    }
    if let Some(t) = prefader.and_then(|i| data.tracks.get_mut(i)) {
        // ステレオの釣り合いのパン(中央 0dB)で、音量 0dB = 掛け算なし
        t.stereo = true;
        (t.base_amp, t.base_pan, t.gain_l, t.gain_r) = (1.0, 0.0, 1.0, 1.0);
        t.vol_db_auto.clear();
        t.pan_auto.clear();
        t.sends.clear();
        t.output = None;
    }
    // 範囲は曲の終わり + 10 秒まで(終わりを省いた解析は終わりが u64::MAX になり、長さの計算が桁あふれ・
    // 巨大な確保で落ちていた)
    let song_end = render_cap(data.end_sample, sample_rate);
    let range = range.map(|(from, to)| {
        let to = to.min(song_end);
        (from.min(to), to)
    });
    // 範囲指定なら、描き出しの開始位置(範囲の頭で鳴っている音の頭まで遡る)
    let start = range.map(|(from, _)| {
        let preroll = (PREROLL_SECS * sample_rate) as u64;
        let limit = from.saturating_sub((MAX_PREROLL_SECS * sample_rate) as u64);
        let sounding = data
            .events
            .iter()
            .filter(|e| e.start < from && e.end > from)
            .map(|e| e.start)
            .chain(
                data.audio_events
                    .iter()
                    .filter(|a| a.start < from && a.end > from)
                    .map(|a| a.start),
            )
            .min()
            .unwrap_or(from);
        sounding.min(from.saturating_sub(preroll)).max(limit)
    });
    let shared = Arc::new(Shared::new_offline(data, slots));
    shared.playing.store(true, Ordering::Release);
    shared.no_master_clip.store(!master_clip, Ordering::Release);
    if let Some(start) = start {
        shared.seek.store(start, Ordering::Release);
    }
    let mut renderer = Renderer::new_offline(shared.clone());

    const BLOCK: usize = 4096;
    // 安全上限: 曲の終端 + 10 秒(自動停止が先に来るのが通常)。範囲指定なら範囲の終わりまで
    let cap = match (range, start) {
        (Some((_, to)), Some(start)) => (to - start) as usize,
        _ => render_cap(shared.data.load().end_sample, sample_rate) as usize,
    };

    // 見込みの長さを先に確保する(伸ばすたびの写し直しを避ける。曲の終わり + 余韻 2 秒)
    let expected = match (range, start) {
        (Some(_), Some(_)) => cap,
        _ => {
            let d = shared.data.load();
            // 先に確保するのは 10 分まで(それより長ければ伸ばしながら)
            ((d.end_sample + (2.0 * sample_rate) as u64) as usize)
                .min(cap)
                .min((600.0 * sample_rate) as usize)
        }
    };
    let mut out: Vec<f32> = Vec::with_capacity((expected + BLOCK) * 2);
    let mut buf = [0.0f32; BLOCK * 2];
    while shared.playing.load(Ordering::Acquire) && out.len() / 2 < cap {
        renderer.process(&mut buf, 2);
        out.extend_from_slice(&buf);
    }
    if let Some(o) = offline {
        o.finish(renderer.take_plugins());
    }
    let latency = shared.out_latency.load(Ordering::Acquire);

    if let (Some((from, to)), Some(start)) = (range, start) {
        // 手前に描き出した分を捨て、範囲の分だけにする(自動停止で足りなければ無音で埋める)
        let skip = ((from - start) as usize * 2).min(out.len());
        out.drain(..skip);
        out.resize((to - from) as usize * 2, 0.0);
        return Ok((out, latency));
    }

    Ok((trim_tail(out, sample_rate), latency))
}

/// 末尾の無音を切り詰める(+0.5 秒の余白を残す)
pub(crate) fn trim_tail(mut out: Vec<f32>, sample_rate: f64) -> Vec<f32> {
    let last_audible = out
        .iter()
        .rposition(|s| s.abs() > 1e-4)
        .unwrap_or(out.len().saturating_sub(1));
    let keep = (last_audible / 2 + 1 + (0.5 * sample_rate) as usize) * 2;
    out.truncate(keep.min(out.len()));
    out
}

/// トラックの音源(とエフェクト)で 1 音だけ鳴らした音(モノラル)。音色の解析・比較用。
/// トラックの他のクリップ・オートメーション・音量・パン、マスターのエフェクトは使わない。
/// `seconds` は鍵盤を押している長さで、余韻の分だけ後ろに伸びる(最大 +2 秒程度)。
pub fn render_track_note(
    project: &Project,
    track_id: &glaux_core::TrackId,
    pitch: u8,
    velocity: u8,
    seconds: f64,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
) -> Result<Vec<f32>, ExportError> {
    use glaux_core::{
        Clip, ClipContent, ClipId, Note, NoteId, TempoEvent, TempoMap, Tick, TrackKind,
    };
    // 1 音の長さは 60 秒まで(巨大な値で、描き出しの確保に失敗して落ちていた)
    let seconds = if seconds.is_finite() {
        seconds.clamp(0.01, 60.0)
    } else {
        1.0
    };
    let track = project
        .track(track_id)
        .filter(|t| t.kind == TrackKind::Midi)
        .ok_or(ExportError::Empty)?;
    // 曲は写さない(ノートが何万個もある曲で、1 音のたびに全体を複製して捨てていた)。
    // 鳴らすトラックの設定だけを、ほかに何も無い曲に置く
    let mut p = Project::new("");
    p.ppq = project.ppq;
    p.time_sig_map = project.time_sig_map.clone();
    // 120 BPM 固定(1 秒 = 1920 tick)
    p.tempo_map = TempoMap::new(vec![TempoEvent {
        tick: Tick::ZERO,
        bpm: 120.0,
    }])
    .map_err(|_| ExportError::Empty)?;
    let mut t = track.shell();
    t.automation.clear();
    t.mute = false;
    t.solo = false;
    t.volume_db = 0.0;
    t.pan = 0.0;
    let dur = ((seconds.max(0.05) * 1920.0) as u64).max(1);
    let mut clip = Clip::new_midi(ClipId::new(), "test", Tick::ZERO, Tick(dur + 1920));
    if let ClipContent::Midi { notes, .. } = &mut clip.content {
        notes.push(Note {
            locked: false,
            // 音の揺らぎの種はノートの ID から作るので、決まった ID にする(同じ音色は何度測っても同じ音)
            id: NoteId::parse("nt_audition").map_err(|_| ExportError::Empty)?,
            pos: Tick::ZERO,
            dur: Tick(dur),
            pitch: pitch.min(127),
            vel: velocity.clamp(1, 127),
            articulation: Default::default(),
            pitch_curve: vec![],
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
        });
    }
    t.clips = vec![clip];
    p.tracks = vec![t];
    // 1 音だけの短い描き出し(音色エディタ・試聴)なので、長い書き出しの順番待ち(budget::heavy)には並ばない
    let stereo = render_inner(&p, sample_rate, bank, None, true)?;
    Ok(stereo
        .chunks(2)
        .map(|c| (c[0] + c.get(1).copied().unwrap_or(c[0])) * 0.5)
        .collect())
}

/// 1 音の音(モノラル)の、鍵盤の高さ `f0` の倍数ごとの強さ(線形の振幅)。音色エディタの「出口の音の倍音」用。
/// `times` は「いちばん大きくなった所から何秒後」の列。倍数は `step` 刻みで `max_mult` まで(0.5 刻みなら 1 オクターブ下の成分も見える)。
/// 窓は鍵盤の高さの 8 周期ぶんのハン窓で、倍数の所の成分を直に求める(Goertzel と同じ)
pub fn note_harmonics(
    samples: &[f32],
    sample_rate: f64,
    f0: f64,
    times: &[f64],
    step: f64,
    max_mult: f64,
) -> Vec<Vec<f32>> {
    // 刻みが 0・NaN・極端に小さいと、点の数が巨大になって確保で落ちていた
    let step = if step.is_finite() {
        step.clamp(0.05, 4.0)
    } else {
        0.5
    };
    let max_mult = if max_mult.is_finite() {
        max_mult.clamp(1.0, 128.0)
    } else {
        40.0
    };
    let n = ((sample_rate / f0.max(1.0)) * 8.0)
        .round()
        .clamp(256.0, 16384.0) as usize;
    // いちばん大きくなった所(窓の長さの単位の音量で探す。最初の 2 秒の中)
    let hop = (n / 4).max(1);
    let search = samples.len().min((sample_rate * 2.0) as usize);
    let mut peak_at = 0usize;
    let mut peak = -1.0f64;
    let mut i = 0;
    while i + n <= search.max(n).min(samples.len()) {
        let e: f64 = samples[i..i + n]
            .iter()
            .map(|v| (*v as f64) * (*v as f64))
            .sum();
        if e > peak {
            peak = e;
            peak_at = i;
        }
        i += hop;
    }
    let win: Vec<f64> = (0..n)
        .map(|k| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * k as f64 / n as f64).cos())
        .collect();
    let wsum: f64 = win.iter().sum::<f64>().max(1e-9);
    let count = (max_mult / step).floor().max(0.0) as usize;
    let omegas: Vec<f64> = (1..=count)
        .map(|j| 2.0 * std::f64::consts::PI * f0 * (j as f64 * step) / sample_rate)
        .collect();
    let mut windowed = vec![0.0f64; n];
    times
        .iter()
        .map(|t| {
            let start = peak_at.saturating_add((t.max(0.0) * sample_rate) as usize);
            let Some(part) = start.checked_add(n).and_then(|end| samples.get(start..end)) else {
                return vec![0.0; count];
            };
            // 窓は倍数によらないので、時刻ごとに 1 回だけ掛ける
            for ((w, x), h) in windowed.iter_mut().zip(part).zip(&win) {
                *w = *x as f64 * h;
            }
            omegas
                .chunks(LANES)
                .flat_map(|ws| {
                    let mags = tone_magnitudes(&windowed, ws);
                    (0..ws.len()).map(move |i| (2.0 * mags[i] / wsum) as f32)
                })
                .collect()
        })
        .collect()
}

/// [`tone_magnitudes`] が 1 度に求める周波数の数
const LANES: usize = 8;

/// `x` の、角周波数 `omegas`(rad/サンプル、最大 [`LANES`] 個)の成分の大きさ。
/// 1 サンプルごとに cos・sin を計算せず、単位円の上を回す(掛け算 4 つ)。倍精度なので、最長の
/// 16384 サンプル回しても誤差は 1e-11 程度
fn tone_magnitudes(x: &[f64], omegas: &[f64]) -> [f64; LANES] {
    // 1 サンプルぶんの回転と、今の位置
    let (mut dc, mut ds) = ([1.0f64; LANES], [0.0f64; LANES]);
    for ((c, s), w) in dc.iter_mut().zip(&mut ds).zip(omegas) {
        (*s, *c) = w.sin_cos();
    }
    let (mut c, mut s) = ([1.0f64; LANES], [0.0f64; LANES]);
    let (mut re, mut im) = ([0.0f64; LANES], [0.0f64; LANES]);
    for v in x {
        for i in 0..LANES {
            re[i] += v * c[i];
            im[i] -= v * s[i];
            let nc = c[i] * dc[i] - s[i] * ds[i];
            s[i] = s[i] * dc[i] + c[i] * ds[i];
            c[i] = nc;
        }
    }
    std::array::from_fn(|i| (re[i] * re[i] + im[i] * im[i]).sqrt())
}

/// プロジェクトを 16bit ステレオ WAV に書き出す。返り値は書き出した秒数。
pub fn export_wav(
    project: &Project,
    path: &Path,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
) -> Result<f64, ExportError> {
    let _job = crate::budget::heavy();
    let samples = render_project(project, sample_rate, bank)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sample_rate as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    let mut shaper = Shaper::new(sample_rate);
    for (i, s) in samples.iter().enumerate() {
        writer.write_sample(shaper.quantize(*s, i % 2))?;
    }
    writer.finalize()?;
    Ok(samples.len() as f64 / 2.0 / sample_rate)
}

// ---- 書き出しの選択肢 ------------------------------------------------------

/// 書き出しの設定。
#[derive(Clone, Debug, PartialEq)]
pub struct ExportOptions {
    /// 44100 か 48000
    pub sample_rate: u32,
    /// 16 / 24(整数、ディザあり)/ 32(浮動小数)
    pub bits: u16,
    /// 秒の範囲 [開始, 終了)。None で曲全体
    pub range_secs: Option<(f64, f64)>,
    /// 音量の目標(統合ラウドネス LUFS)。None でそのまま
    pub target_lufs: Option<f64>,
    /// 音量を合わせるときのピークの上限(dBTP = True Peak)。超える所はリミッタで抑える
    pub ceiling_db: f64,
    /// 16bit のとき、量子化の雑音を耳につきにくい帯域へ寄せる(ノイズシェーピング)
    pub noise_shaping: bool,
    /// ファイルの形式(FLAC は 16 / 24bit のみ)
    pub format: AudioFormat,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            sample_rate: 48_000,
            bits: 16,
            range_secs: None,
            target_lufs: None,
            ceiling_db: -1.0,
            noise_shaping: true,
            format: AudioFormat::Wav,
        }
    }
}

/// 書き出しの結果(書き出した音の測定値)。
#[derive(Clone, Debug, serde::Serialize)]
pub struct ExportReport {
    pub seconds: f64,
    /// 統合ラウドネス(LUFS)
    pub lufs: f64,
    /// サンプルのピーク(dBFS)
    pub peak_db: f64,
    /// True Peak(dBTP。サンプルの間の山も含む)
    pub true_peak_db: f64,
    /// PLR(True Peak − 統合ラウドネス、dB)。小さいほど潰れている
    pub plr_db: f64,
    /// 音量を合わせるために掛けたゲイン(dB)
    pub gain_db: f64,
    /// リミッタで最も下げた量(dB。0 なら掛かっていない)。AES TD1008 は 1 dB 程度までを出発点に勧めている
    pub limiter_db: f64,
    /// 配信サービスで再生されたときの音量の調整の予測
    pub streaming: Vec<crate::loudness::StreamingPreview>,
}

fn db(a: f64) -> f64 {
    20.0 * a.max(1e-9).log10()
}

/// 範囲の指定があればその範囲、無ければ全体を描き出す。`master_clip` が false ならマスターのクリップ防止を通さない
pub fn render(
    project: &Project,
    sample_rate: f64,
    bank: &crate::data::SampleBank,
    range_secs: Option<(f64, f64)>,
    master_clip: bool,
) -> Result<Vec<f32>, ExportError> {
    let _job = crate::budget::heavy();
    let range = range_secs.map(|(a, b)| {
        let from = (a.max(0.0) * sample_rate) as u64;
        (from, ((b * sample_rate) as u64).max(from))
    });
    render_inner(project, sample_rate, bank, range, master_clip)
}

/// True Peak を `ceiling_db`(dBTP)以下に抑える先読み付きのリミッタ(書き出し用。全体を先に持っているので先読みできる)。
/// ピークの 5ms 前からゲインを下げ始め、過ぎたら 80ms ほどで戻す。ゲインの変化で波形が変わり
/// サンプルの間の山がわずかに残ることがあるので、測り直して超えていればもう一度かける。
/// 最後にサンプル値でも上限でクリップして保証する。最も下げた量(dB、正の値)を返す
pub fn limit_peaks(stereo: &mut [f32], sample_rate: f64, ceiling_db: f64) -> f64 {
    limit_peaks_measured(stereo, sample_rate, ceiling_db).0
}

/// [`limit_peaks`] と、かけ終わった後の True Peak(dBTP。途中で測った値が最後の状態のものなら
/// それを返し、測り直しを省けるようにする。2 回かけたときは None)
fn limit_peaks_measured(
    stereo: &mut [f32],
    sample_rate: f64,
    ceiling_db: f64,
) -> (f64, Option<f64>) {
    let mut reduced = limit_once(stereo, sample_rate, ceiling_db);
    let tp = crate::loudness::true_peak_db(stereo);
    let over = tp - ceiling_db;
    if over > 0.02 {
        reduced += limit_once(stereo, sample_rate, ceiling_db - over - 0.05);
        return (reduced, None);
    }
    (reduced, Some(tp))
}

fn limit_once(stereo: &mut [f32], sample_rate: f64, ceiling_db: f64) -> f64 {
    let ceil = 10f32.powf(ceiling_db as f32 / 20.0);
    let n = stereo.len() / 2;
    if n == 0 {
        return 0.0;
    }
    // 各フレームで必要なゲイン(True Peak で判定)
    let need: Vec<f32> = crate::loudness::true_peak_frames(stereo)
        .into_iter()
        .map(|p| if p > ceil { ceil / p } else { 1.0 })
        .collect();
    let look = ((0.005 * sample_rate) as usize).max(1);
    // 先読みの窓の最小値(単調な両端キューで O(n))
    let mut env = vec![1.0f32; n];
    let mut dq: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for j in (0..n).rev() {
        while dq.back().is_some_and(|&k| need[k] >= need[j]) {
            dq.pop_back();
        }
        dq.push_back(j);
        while dq.front().is_some_and(|&k| k > j + look) {
            dq.pop_front();
        }
        env[j] = need[*dq.front().expect("入れた直後")];
    }
    // 戻り(リリース)は前向き、下げ始め(アタック)は後ろ向きに滑らかに
    let rel = 1.0 - (-1.0 / (0.08 * sample_rate)).exp() as f32;
    let att = 1.0 - (-1.0 / (look as f64 / 3.0)).exp() as f32;
    for i in 1..n {
        env[i] = env[i].min(env[i - 1] + (1.0 - env[i - 1]) * rel);
    }
    for i in (0..n - 1).rev() {
        env[i] = env[i].min(env[i + 1] + (1.0 - env[i + 1]) * att);
    }
    for i in 0..n {
        for c in 0..2 {
            let v = &mut stereo[i * 2 + c];
            *v = (*v * env[i]).clamp(-ceil, ceil);
        }
    }
    let min = env.iter().copied().fold(1.0f32, f32::min);
    -20.0 * (min as f64).max(1e-9).log10()
}

/// 曲の統合ラウドネス(LUFS)。48kHz は既存の測り方、それ以外は ebur128(サンプルレートに合わせた K 特性)
pub fn lufs_at(stereo: &[f32], sample_rate: u32) -> f64 {
    if sample_rate == 48_000 {
        crate::analyze::integrated_lufs(stereo)
    } else {
        ebur128::EbuR128::new(2, sample_rate, ebur128::Mode::I)
            .ok()
            .and_then(|mut m| {
                m.add_frames_f32(stereo).ok()?;
                m.loudness_global().ok()
            })
            .filter(|v| v.is_finite())
            .unwrap_or(f64::NAN)
    }
}

/// 設定に従って描き出し、音量を合わせて(指定があれば)WAV に書く。
pub fn export_audio(
    project: &Project,
    path: &Path,
    opts: &ExportOptions,
    bank: &crate::data::SampleBank,
) -> Result<ExportReport, ExportError> {
    let _job = crate::budget::heavy();
    let sr = opts.sample_rate as f64;
    let mut stereo = render(
        project,
        sr,
        bank,
        opts.range_secs,
        opts.target_lufs.is_none(),
    )?;
    let mut gain_db = 0.0;
    let mut limiter_db = 0.0;
    let mut measured_tp = None;
    if let Some(target) = opts.target_lufs {
        // ラウドネスは 48kHz なら既存の測り方、それ以外は ebur128(そのサンプルレートの K 特性)で測る
        // (以前は測るためだけに 48kHz で曲をもう一度描き出していた)
        let measured = lufs_at(&stereo, opts.sample_rate);
        if measured.is_finite() {
            gain_db = target - measured;
            let g = 10f32.powf(gain_db as f32 / 20.0);
            stereo.iter_mut().for_each(|v| *v *= g);
        }
        (limiter_db, measured_tp) = limit_peaks_measured(&mut stereo, sr, opts.ceiling_db);
    }
    write_audio(
        path,
        &stereo,
        opts.sample_rate,
        opts.bits,
        opts.noise_shaping,
        opts.format,
    )?;
    let lufs = lufs_at(&stereo, opts.sample_rate);
    let peak = stereo.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    let true_peak = measured_tp.unwrap_or_else(|| crate::loudness::true_peak_db(&stereo));
    let round = |v: f64| (v * 10.0).round() / 10.0;
    Ok(ExportReport {
        seconds: stereo.len() as f64 / 2.0 / sr,
        lufs: round(lufs),
        peak_db: round(db(peak)),
        true_peak_db: round(true_peak),
        plr_db: if lufs.is_finite() {
            round(true_peak - lufs)
        } else {
            f64::NAN
        },
        gain_db: round(gain_db),
        limiter_db: round(limiter_db),
        streaming: crate::loudness::streaming_previews(lufs, true_peak),
    })
}

/// ステレオ・インターリーブを WAV に書く(16 / 24 はディザ付きの整数、32 は浮動小数)。
/// 16bit はノイズシェーピング付き([`write_wav_with`] で切れる)
pub fn write_wav(
    path: &Path,
    stereo: &[f32],
    sample_rate: u32,
    bits: u16,
) -> Result<(), ExportError> {
    write_wav_with(path, stereo, sample_rate, bits, true)
}

/// [`write_wav`] と同じ。`noise_shaping` が false なら 16bit も TPDF ディザだけ
pub fn write_wav_with(
    path: &Path,
    stereo: &[f32],
    sample_rate: u32,
    bits: u16,
    noise_shaping: bool,
) -> Result<(), ExportError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let float = bits == 32;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: if float {
            32
        } else if bits == 24 {
            24
        } else {
            16
        },
        sample_format: if float {
            hound::SampleFormat::Float
        } else {
            hound::SampleFormat::Int
        },
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    if float {
        for &s in stereo {
            w.write_sample(s)?;
        }
    } else {
        for v in to_ints(stereo, sample_rate, bits, noise_shaping) {
            w.write_sample(v)?;
        }
    }
    w.finalize()?;
    Ok(())
}

/// 形式を選んで書く([`write_wav_with`] か FLAC)
pub fn write_audio(
    path: &Path,
    stereo: &[f32],
    sample_rate: u32,
    bits: u16,
    noise_shaping: bool,
    format: AudioFormat,
) -> Result<(), ExportError> {
    match format {
        AudioFormat::Wav => write_wav_with(path, stereo, sample_rate, bits, noise_shaping),
        AudioFormat::Flac => write_flac(path, stereo, sample_rate, bits, noise_shaping),
    }
}

/// 16 / 24bit の整数にする(ディザ付き。16bit は `noise_shaping` でノイズシェーピング)。WAV と FLAC で共通
fn to_ints(stereo: &[f32], sample_rate: u32, bits: u16, noise_shaping: bool) -> Vec<i32> {
    let mut dither = Tpdf::new();
    let mut shaper = (bits == 16 && noise_shaping).then(|| Shaper::new(sample_rate as f64));
    stereo
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            if bits == 24 {
                let full = 8_388_607.0f32;
                let v = (s.clamp(-1.0, 1.0) * full + dither.next()).round();
                v.clamp(-full - 1.0, full) as i32
            } else if let Some(sh) = shaper.as_mut() {
                sh.quantize(s, i % 2) as i32
            } else {
                to_i16_dithered(s, &mut dither) as i32
            }
        })
        .collect()
}

/// ステレオ・インターリーブを FLAC(可逆圧縮)で書く。16 / 24bit のみ
pub fn write_flac(
    path: &Path,
    stereo: &[f32],
    sample_rate: u32,
    bits: u16,
    noise_shaping: bool,
) -> Result<(), ExportError> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    if !matches!(bits, 16 | 24) {
        return Err(ExportError::Flac(
            "FLAC は 16 か 24bit で書き出してください".to_owned(),
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let ints = to_ints(stereo, sample_rate, bits, noise_shaping);
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| ExportError::Flac(format!("{e:?}")))?;
    let source =
        flacenc::source::MemSource::from_samples(&ints, 2, bits as usize, sample_rate as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| ExportError::Flac(format!("{e:?}")))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| ExportError::Flac(format!("{e:?}")))?;
    let mut bytes = sink.as_slice().to_vec();
    // STREAMINFO の最小ブロック長は「最後のブロックを除く」(仕様)。flacenc は最後の短いブロックの長さを
    // 入れるため、最小と最大が違う = 可変ブロック長のストリームと読まれ、symphonia(Glaux の取り込みも)が
    // 読めなかった。固定長で書いているので最大と同じにする(先頭 4 バイト "fLaC" + ブロックの頭 4 バイトの後)
    if bytes.len() >= 12 && &bytes[..4] == b"fLaC" && bytes[4] & 0x7f == 0 {
        let max = [bytes[10], bytes[11]];
        bytes[8..10].copy_from_slice(&max);
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// TPDF ディザ(三角分布の雑音)。16bit に丸めるときの量子化の歪みを、耳につきにくい
/// 一様な雑音に変える(フェードアウトや静かな余韻が「ジリジリ」しない)
struct Tpdf(u32);

impl Tpdf {
    fn new() -> Self {
        Tpdf(0x9E37_79B9)
    }

    /// -1..1 LSB の三角分布(一様乱数 2 つの差)
    fn next(&mut self) -> f32 {
        let mut u = || {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32
        };
        u() - u()
    }
}

/// ノイズシェーピングの段数(Wannamaker と同じ 9 次)
const SHAPE_ORDER: usize = 9;

/// ノイズシェーピングの係数を設計する(サンプルレートごと)。
///
/// 量子化の雑音の形 NTF(z) = 1 + Σ a_k z^-k の、聞こえやすさで重み付けした雑音の大きさ
/// ∫ |NTF(ω)|² W(ω) dω を最小にする 9 係数を求める。W は人が聞こえる最小の音(Terhardt の絶対閾)の逆で、
/// 耳が敏感な 2〜5kHz ほど重い。これは線形予測(LPC)と同じ形なので、W の自己相関から Levinson-Durbin で解け、
/// 答えは必ず最小位相(誤差の帰還が安定)になる。W の幅は 50dB で下を切る(聞こえにくい高域へ雑音を
/// 押しやりすぎない)。SoX の係数表(LGPL)は使わず、ここで作る
fn design_noise_shaping(sample_rate: f64) -> [f32; SHAPE_ORDER] {
    const M: usize = 4096;
    let ath = |f_hz: f64| -> f64 {
        let f = (f_hz / 1000.0).max(0.02);
        3.64 * f.powf(-0.8) - 6.5 * (-0.6 * (f - 3.3).powi(2)).exp() + 1e-3 * f.powi(4)
    };
    // 0..ナイキストの重み(聞こえやすさ)。最大から 50dB 下で切る
    let w_db: Vec<f64> = (0..M)
        .map(|k| -ath((k as f64 + 0.5) / M as f64 * sample_rate / 2.0))
        .collect();
    let top = w_db.iter().copied().fold(f64::MIN, f64::max);
    let w: Vec<f64> = w_db
        .iter()
        .map(|d| 10f64.powf(d.max(top - 50.0) / 10.0))
        .collect();
    // 自己相関 r[k] = ∫ W(ω) cos(kω) dω
    let r: Vec<f64> = (0..=SHAPE_ORDER)
        .map(|k| {
            w.iter()
                .enumerate()
                .map(|(i, wi)| {
                    let om = (i as f64 + 0.5) / M as f64 * std::f64::consts::PI;
                    wi * (k as f64 * om).cos()
                })
                .sum::<f64>()
        })
        .collect();
    // Levinson-Durbin
    let mut a = [0.0f64; SHAPE_ORDER + 1];
    a[0] = 1.0;
    let mut err = r[0];
    for m in 1..=SHAPE_ORDER {
        let acc: f64 = (1..m).map(|k| a[k] * r[m - k]).sum::<f64>() + r[m];
        let kappa = -acc / err;
        let prev = a;
        for k in 1..m {
            a[k] = prev[k] + kappa * prev[m - k];
        }
        a[m] = kappa;
        err *= 1.0 - kappa * kappa;
    }
    std::array::from_fn(|k| a[k + 1] as f32)
}

/// 16bit へのノイズシェーピング付きの量子化(TPDF ディザ + 誤差の帰還、左右別)
struct Shaper {
    coefs: [f32; SHAPE_ORDER],
    /// 直近の量子化誤差(左右、新しい順)
    err: [[f32; SHAPE_ORDER]; 2],
    dither: Tpdf,
}

impl Shaper {
    fn new(sample_rate: f64) -> Self {
        Shaper {
            coefs: design_noise_shaping(sample_rate),
            err: [[0.0; SHAPE_ORDER]; 2],
            dither: Tpdf::new(),
        }
    }

    /// 1 サンプルを 16bit に(`ch` は 0 = 左、1 = 右)
    fn quantize(&mut self, s: f32, ch: usize) -> i16 {
        let full = i16::MAX as f32;
        let e = &mut self.err[ch];
        let fb: f32 = self.coefs.iter().zip(e.iter()).map(|(a, x)| a * x).sum();
        let v = s.clamp(-1.0, 1.0) * full + fb;
        let q = (v + self.dither.next())
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32);
        // 誤差は大きく振り切れたとき(クリップ)に暴れないよう抑える
        let err = (q - v).clamp(-4.0, 4.0);
        e.copy_within(0..SHAPE_ORDER - 1, 1);
        e[0] = err;
        q as i16
    }
}

/// f32(-1..1)を 16bit に。ディザを足してから丸める(以前は切り捨て)
fn to_i16_dithered(s: f32, dither: &mut Tpdf) -> i16 {
    let scaled = s.clamp(-1.0, 1.0) * i16::MAX as f32 + dither.next();
    scaled.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::{Clip, ClipContent, ClipId, Note, NoteId, Tick, Track, TrackId, TrackKind};

    /// 量子化の誤差(元の音との差、LSB)を、聞こえやすさ(絶対閾)で重み付けした雑音の大きさ(dB)と、重みなしの大きさ
    fn noise_db(err: &[f64], sr: f64) -> (f64, f64) {
        use rustfft::{num_complex::Complex, FftPlanner};
        let n = 8192;
        let fft = FftPlanner::<f64>::new().plan_fft_forward(n);
        let (mut weighted, mut plain) = (0.0, 0.0);
        for chunk in err.chunks_exact(n) {
            let mut buf: Vec<Complex<f64>> = chunk
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
                    Complex::new(v * w, 0.0)
                })
                .collect();
            fft.process(&mut buf);
            for (k, c) in buf[1..n / 2].iter().enumerate() {
                let f = ((k + 1) as f64 * sr / n as f64 / 1000.0).max(0.02);
                let ath =
                    3.64 * f.powf(-0.8) - 6.5 * (-0.6 * (f - 3.3).powi(2)).exp() + 1e-3 * f.powi(4);
                let p = c.norm_sqr();
                plain += p;
                weighted += p * 10f64.powf(-ath / 10.0);
            }
        }
        (10.0 * weighted.log10(), 10.0 * plain.log10())
    }

    #[test]
    fn noise_shaping_moves_noise_away_from_sensitive_bands() {
        for sr in [44_100.0f64, 48_000.0] {
            // 静かな(-60dBFS)1kHz の音を 16bit にしたときの誤差
            let x: Vec<f32> = (0..(sr as usize * 2))
                .map(|i| (i as f64 * 1000.0 * std::f64::consts::TAU / sr).sin() as f32 * 0.001)
                .collect();
            let mut shaper = Shaper::new(sr);
            let mut tpdf = Tpdf::new();
            let full = i16::MAX as f64;
            let shaped: Vec<f64> = x
                .iter()
                .map(|v| shaper.quantize(*v, 0) as f64 - *v as f64 * full)
                .collect();
            let plain: Vec<f64> = x
                .iter()
                .map(|v| to_i16_dithered(*v, &mut tpdf) as f64 - *v as f64 * full)
                .collect();
            let (ws, us) = noise_db(&shaped, sr);
            let (wp, up) = noise_db(&plain, sr);
            // 聞こえやすさで重み付けすると 10dB 以上静か(重みなしの雑音は増える)
            assert!(
                ws < wp - 10.0,
                "{sr}: 重み付き シェーピング {ws:.1} / TPDF {wp:.1}"
            );
            assert!(us > up, "{sr}: 重みなしの雑音は増える {us:.1} / {up:.1}");
        }
        // 大きな音(振り切れる所を含む)でも暴れない
        let mut shaper = Shaper::new(48_000.0);
        for i in 0..48_000 {
            let v = (i as f32 * 0.05).sin() * 1.2;
            let q = shaper.quantize(v, 1) as f32 / i16::MAX as f32;
            assert!((q - v.clamp(-1.0, 1.0)).abs() < 0.01, "{i}: {q} / {v}");
        }
    }

    #[test]
    fn limiter_keeps_peaks_under_the_ceiling_and_leaves_quiet_parts() {
        let sr = 48_000.0;
        // 静かな音の途中に大きな山
        let mut x: Vec<f32> = (0..48_000)
            .flat_map(|i| {
                let t = i as f32 / 48_000.0;
                let a = if (0.5..0.52).contains(&t) { 1.8 } else { 0.2 };
                let v = a * (t * 440.0 * std::f32::consts::TAU).sin();
                [v, v]
            })
            .collect();
        limit_peaks(&mut x, sr, -1.0);
        let ceil = 10f32.powf(-1.0 / 20.0);
        assert!(x.iter().all(|v| v.abs() <= ceil + 1e-6));
        // サンプルの間の山(True Peak)も上限を超えない
        let tp = crate::loudness::true_peak_db(&x);
        assert!(tp <= -1.0 + 0.05, "True Peak も上限以下: {tp:.2} dBTP");
        // 山から離れた静かな所はそのまま
        let quiet = x[2 * 10_000..2 * 10_100]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((quiet - 0.2).abs() < 0.01, "{quiet}");
    }

    #[test]
    fn export_hits_the_loudness_target_and_the_format() {
        let tmp = tempfile::tempdir().unwrap();
        let project = test_project();
        let path = tmp.path().join("out.wav");
        let opts = ExportOptions {
            sample_rate: 44_100,
            bits: 24,
            target_lufs: Some(-14.0),
            ..Default::default()
        };
        let r = export_audio(&project, &path, &opts, &Default::default()).unwrap();
        let reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().sample_rate, 44_100);
        assert_eq!(reader.spec().bits_per_sample, 24);
        assert!(r.peak_db <= -0.9, "{r:?}");
        // True Peak も上限(-1 dBTP)以下で、44.1kHz でもラウドネスを測って配信の予測を返す
        assert!(r.true_peak_db <= -0.9, "{r:?}");
        assert!((r.lufs + 14.0).abs() < 1.0, "{r:?}");
        assert!(r.streaming.iter().any(|s| s.service == "Spotify"));
        // 48kHz で書き出せばラウドネスを測って返す。目標に ±1 LU
        let path48 = tmp.path().join("out48.wav");
        let r = export_audio(
            &project,
            &path48,
            &ExportOptions {
                target_lufs: Some(-14.0),
                ..Default::default()
            },
            &Default::default(),
        )
        .unwrap();
        assert!((r.lufs + 14.0).abs() < 1.0, "{r:?}");
    }

    /// FLAC を symphonia で読み戻す(左右インターリーブの整数と、1 サンプルのビット数)
    fn read_flac(path: &Path) -> (Vec<i32>, u32, u32) {
        use symphonia::core::audio::SampleBuffer;
        use symphonia::core::codecs::DecoderOptions;
        use symphonia::core::formats::FormatOptions;
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;
        use symphonia::core::probe::Hint;
        let file = std::fs::File::open(path).unwrap();
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("flac");
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .unwrap();
        let mut format = probed.format;
        let track = format.default_track().unwrap();
        let params = track.codec_params.clone();
        let mut dec = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .unwrap();
        let mut out = Vec::new();
        while let Ok(packet) = format.next_packet() {
            let buf = dec.decode(&packet).unwrap();
            let mut sb = SampleBuffer::<i32>::new(buf.capacity() as u64, *buf.spec());
            sb.copy_interleaved_ref(buf);
            out.extend_from_slice(sb.samples());
        }
        (
            out,
            params.sample_rate.unwrap(),
            params.bits_per_sample.unwrap(),
        )
    }

    #[test]
    fn flac_is_lossless_and_smaller_than_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let n = 48_000;
        let stereo: Vec<f32> = (0..n)
            .flat_map(|i| {
                let t = i as f32 / 48_000.0;
                let x = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5 * (-t * 2.0).exp();
                [x, x * 0.7]
            })
            .collect();
        for bits in [16u16, 24] {
            let path = tmp.path().join(format!("a{bits}.flac"));
            write_audio(&path, &stereo, 44_100, bits, true, AudioFormat::Flac).unwrap();
            let (got, sr, b) = read_flac(&path);
            assert_eq!((sr, b), (44_100, bits as u32));
            // 読み戻した整数が、書く前の整数とぴったり同じ(可逆)。symphonia は 32bit に左寄せで返す
            let want = to_ints(&stereo, 44_100, bits, true);
            let shift = 32 - bits as u32;
            assert_eq!(got.len(), want.len());
            assert!(got.iter().zip(&want).all(|(g, w)| g >> shift == *w));
            let wav = tmp.path().join(format!("a{bits}.wav"));
            write_audio(&wav, &stereo, 44_100, bits, true, AudioFormat::Wav).unwrap();
            let (fs, ws) = (
                std::fs::metadata(&path).unwrap().len(),
                std::fs::metadata(&wav).unwrap().len(),
            );
            assert!(fs * 2 < ws, "{bits}bit: FLAC {fs} / WAV {ws}");
        }
        // 32bit(浮動小数)は FLAC にできない
        assert!(write_audio(
            &tmp.path().join("x.flac"),
            &stereo,
            48_000,
            32,
            false,
            AudioFormat::Flac
        )
        .is_err());
    }

    #[test]
    fn dither_turns_a_tiny_signal_into_noise_instead_of_silence_or_steps() {
        // 0.3 LSB のサイン波: 切り捨てなら全部 0(消える)。ディザなら平均として形が残る
        let mut d = Tpdf::new();
        let n = 48_000;
        let amp = 0.3 / i16::MAX as f32;
        let mut acc = 0.0f64;
        for i in 0..n {
            let x = amp * (i as f32 * 0.01).sin();
            let q = to_i16_dithered(x, &mut d) as f64;
            acc += q * (i as f32 * 0.01).sin() as f64;
        }
        // 相関が正(信号の形が雑音の中に残っている)
        assert!(acc / n as f64 > 0.05, "{}", acc / n as f64);
        // 大きな音はほぼそのまま(±1 LSB)
        let mut d = Tpdf::new();
        assert!((to_i16_dithered(0.5, &mut d) as i32 - 16_383).abs() <= 1);
        assert_eq!(to_i16_dithered(2.0, &mut d), i16::MAX);
    }

    /// 終わりを省いた範囲(終わりが u64::MAX)・曲より長い範囲でも描き出せる(桁あふれ・巨大な確保で落ちていた)
    #[test]
    fn huge_range_is_clamped_to_the_song() {
        let p = test_project();
        let bank = Default::default();
        let a = crate::analyze::analyze_project(&p, None, Some((Tick(0), Tick(u64::MAX))), &bank);
        assert!(a.is_ok(), "{:?}", a.err());
        let out = render_project_range(&p, 48_000.0, &bank, 0.0, 1e12).unwrap();
        assert!(out.len() < 48_000 * 2 * 60, "曲 + 10 秒まで: {}", out.len());
    }

    fn test_project() -> Project {
        let mut project = Project::new("Export");
        let mut track = Track::new(TrackId::new(), "T", TrackKind::Midi);
        let mut clip = Clip::new_midi(ClipId::new(), "c", Tick(0), Tick(1920));
        if let ClipContent::Midi { notes, .. } = &mut clip.content {
            notes.push(Note {
                locked: false,
                articulation: Default::default(),
                pitch_curve: vec![],
                id: NoteId::new(),
                pos: Tick(0),
                dur: Tick(960),
                pitch: 60,
                vel: 100,
                glide_ms: None,
                vibrato: None,
                volume_curve: vec![],
                brightness_curve: vec![],
                condition: None,
            });
        }
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    #[test]
    fn renders_project_offline() {
        let samples = render_project(&test_project(), 48_000.0, &Default::default()).unwrap();
        // 0.5 秒のノート + 余韻。ステレオなので偶数長
        assert!(samples.len().is_multiple_of(2));
        assert!(samples.len() as f64 / 2.0 / 48_000.0 > 0.5);
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        assert!(rms > 0.01, "音が入っているはず");
    }

    #[test]
    fn tempo_synced_effects_follow_the_song_position() {
        // 2 秒の持続音にトランスゲート(halftime: 1 拍目と 3 拍目の 16 分だけ開く)。120 BPM の 16 分 = 0.125 秒
        let mut p = test_project();
        if let ClipContent::Midi { notes, .. } = &mut p.tracks[0].clips[0].content {
            notes[0].dur = Tick(3840);
        }
        p.tracks[0].clips[0].length = Tick(3840);
        let mut fx = glaux_core::Effect::builtin(glaux_core::FxId::new(), "trance_gate");
        fx.params.insert(
            "pattern".into(),
            glaux_core::ParamValue::Enum("halftime".into()),
        );
        p.tracks[0].effects.push(fx);
        let s = render_project(&p, 48_000.0, &Default::default()).unwrap();
        let rms = |a: usize, b: usize| {
            let x = &s[a * 2..b * 2];
            (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
        };
        // 1 拍目の 16 分(0〜0.125 秒)は開き、2 拍目の頭(0.5〜0.625 秒)は閉じ、3 拍目の頭(1.0〜1.125 秒)は開く
        let open1 = rms(1_000, 5_500);
        let closed = rms(24_500, 29_500);
        let open3 = rms(48_500, 53_500);
        assert!(
            open1 > closed * 10.0 && open3 > closed * 10.0,
            "{open1} {closed} {open3}"
        );
    }

    #[test]
    fn note_volume_and_brightness_curves_change_the_sound() {
        let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt();
        // 0.25〜0.5 秒(音の後半)の大きさ
        let late = |p: &Project| {
            let s = render_project(p, 48_000.0, &Default::default()).unwrap();
            rms(&s[24_000..48_000])
        };
        let plain = test_project();
        let mut faded = test_project();
        let mut dark = test_project();
        let set = |p: &mut Project, f: &dyn Fn(&mut Note)| {
            if let ClipContent::Midi { notes, .. } = &mut p.tracks[0].clips[0].content {
                f(&mut notes[0]);
            }
        };
        set(&mut faded, &|n| {
            n.volume_curve = vec![
                glaux_core::CurvePoint::new(Tick(0), 0.0, Default::default()),
                glaux_core::CurvePoint::new(Tick(480), -30.0, Default::default()),
            ]
        });
        set(&mut dark, &|n| {
            n.brightness_curve = vec![glaux_core::CurvePoint::new(
                Tick(0),
                -0.9,
                Default::default(),
            )]
        });
        let base = late(&plain);
        assert!(late(&faded) < base * 0.1, "音量の曲線で後半が小さくなる");
        assert!(late(&dark) < base, "暗くすると高い成分が減って小さくなる");
    }

    #[test]
    fn writes_valid_wav() {
        let dir = std::env::temp_dir().join("glaux-export-test");
        let path = dir.join("out.wav");
        let seconds = export_wav(&test_project(), &path, 48_000.0, &Default::default()).unwrap();
        assert!(seconds > 0.5);

        let reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(reader.duration() as f64 / 48_000.0, seconds);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_project_is_an_error() {
        let project = Project::new("Empty");
        assert!(matches!(
            render_project(&project, 48_000.0, &Default::default()),
            Err(ExportError::Empty)
        ));
    }
}

#[cfg(test)]
mod track_note_tests {
    use super::*;
    use crate::data::SampleBank;
    use glaux_core::{ClipContent, Tick, TrackKind};

    /// 曲を丸ごと写してから 1 音だけにする作り方(軽い曲で描く前のもの)
    fn from_whole_song(project: &Project, i: usize, pitch: u8, secs: f64) -> Vec<f32> {
        let mut p = project.clone();
        p.tempo_map = glaux_core::TempoMap::constant(120.0).unwrap();
        p.master.effects.clear();
        p.master.fx_links = None;
        p.master.automation.clear();
        p.master.volume_db = 0.0;
        let mut t = p.tracks[i].clone();
        t.automation.clear();
        (t.mute, t.solo, t.volume_db, t.pan) = (false, false, 0.0, 0.0);
        let dur = (secs * 1920.0) as u64;
        let mut clip = glaux_core::Clip::new_midi(
            glaux_core::ClipId::new(),
            "test",
            Tick::ZERO,
            Tick(dur + 1920),
        );
        clip.notes_mut().unwrap().push(glaux_core::Note {
            locked: false,
            id: glaux_core::NoteId::parse("nt_audition").unwrap(),
            pos: Tick::ZERO,
            dur: Tick(dur),
            pitch,
            vel: 100,
            articulation: Default::default(),
            pitch_curve: vec![],
            glide_ms: None,
            vibrato: None,
            volume_curve: vec![],
            brightness_curve: vec![],
            condition: None,
        });
        t.clips = vec![clip];
        p.tracks = vec![t];
        render_inner(&p, 48_000.0, &SampleBank::default(), None, true)
            .unwrap()
            .chunks(2)
            .map(|c| (c[0] + c[1]) * 0.5)
            .collect()
    }

    /// 曲を写さずに描いた 1 音が、曲を丸ごと写したときとビット単位で同じ(デモ曲の全トラック)
    #[test]
    fn audition_equals_the_whole_song_copy() {
        let mut p = Project::from_json(include_str!("../../../app/src-tauri/demo/CyberNeon.json"))
            .expect("デモ曲");
        p.master.volume_db = -5.0;
        let mut checked = 0;
        for (i, t) in p.tracks.iter().enumerate() {
            if t.kind != TrackKind::Midi {
                continue;
            }
            let want = from_whole_song(&p, i, 48, 0.4);
            let got = render_track_note(&p, &t.id, 48, 100, 0.4, 48_000.0, &SampleBank::default())
                .unwrap();
            assert_eq!(got.len(), want.len(), "{}", t.name);
            assert!(
                got.iter()
                    .zip(&want)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{}",
                t.name
            );
            checked += 1;
        }
        assert!(checked >= 3);
        // 元の曲は変えない
        assert!(p.tracks.iter().any(
            |t| matches!(&t.clips[0].content, ClipContent::Midi { notes, .. } if notes.len() > 1)
        ));
    }
}

#[cfg(test)]
mod harmonics_tests {
    use super::note_harmonics;

    /// 回して求めた値が、1 サンプルごとに cos・sin を計算した値と合う(窓の長さの両端・割り切れない個数でも)
    #[test]
    fn recurrence_matches_direct_sin_cos() {
        let sr = 48_000.0;
        let mut r = 1u32;
        let x: Vec<f32> = (0..60_000)
            .map(|i| {
                r ^= r << 13;
                r ^= r >> 17;
                r ^= r << 5;
                let noise = r as f32 / u32::MAX as f32 - 0.5;
                ((i as f32 * 0.03).sin() * 0.6 + noise * 0.3) * (-(i as f32) / 30_000.0).exp()
            })
            .collect();
        // (高さ, 刻み, 倍数の上限): 窓が 16384 点・ふつう・256 点になる高さ
        for (f0, step, max) in [(20.0, 0.5, 40.0), (220.0, 0.5, 10.3), (6000.0, 1.0, 3.0)] {
            let times = [0.0, 0.3, 100.0];
            let got = note_harmonics(&x, sr, f0, &times, step, max);
            let n = ((sr / f0) * 8.0).round().clamp(256.0, 16384.0) as usize;
            let win: Vec<f64> = (0..n)
                .map(|k| 0.5 - 0.5 * (std::f64::consts::TAU * k as f64 / n as f64).cos())
                .collect();
            let wsum: f64 = win.iter().sum();
            let hop = (n / 4).max(1);
            let energy =
                |i: usize| -> f64 { x[i..i + n].iter().map(|v| (*v as f64).powi(2)).sum() };
            let mut peak = (0usize, -1.0f64);
            for i in (0..=x.len() - n).step_by(hop) {
                let e = energy(i);
                if e > peak.1 {
                    peak = (i, e);
                }
            }
            for (t, row) in times.iter().zip(&got) {
                let start = peak.0 + (t * sr) as usize;
                assert_eq!(row.len(), (max / step).floor() as usize);
                for (j, g) in row.iter().enumerate() {
                    let want = if start + n > x.len() {
                        0.0
                    } else {
                        let w = std::f64::consts::TAU * f0 * ((j + 1) as f64 * step) / sr;
                        let (mut re, mut im) = (0.0f64, 0.0f64);
                        for k in 0..n {
                            let v = x[start + k] as f64 * win[k];
                            re += v * (w * k as f64).cos();
                            im -= v * (w * k as f64).sin();
                        }
                        (2.0 * (re * re + im * im).sqrt() / wsum) as f32
                    };
                    assert!((g - want).abs() < 1e-7, "{f0}Hz {j}: {g} / {want}");
                }
            }
        }
    }

    /// 基音と半分の強さの 2 倍音の音: 1 倍 ≒ 1、1.5 倍 ≒ 0、2 倍 ≒ 0.5(いちばん大きい所から測る)
    #[test]
    fn measures_multiples_of_the_pitch() {
        let sr = 48_000.0;
        let f0 = 220.0;
        let x: Vec<f32> = (0..48_000)
            .map(|i| {
                let t = i as f64 / sr;
                let env = (t / 0.01).min(1.0);
                (env * ((2.0 * std::f64::consts::PI * f0 * t).sin()
                    + 0.5 * (2.0 * std::f64::consts::PI * 2.0 * f0 * t).sin()))
                    as f32
            })
            .collect();
        let h = note_harmonics(&x, sr, f0, &[0.0, 0.5], 0.5, 4.0);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].len(), 8);
        assert!((h[0][1] - 1.0).abs() < 0.05, "{:?}", h[0]);
        assert!(h[0][2] < 0.05, "{:?}", h[0]);
        assert!((h[0][3] - 0.5).abs() < 0.05, "{:?}", h[0]);
        assert!((h[1][1] - 1.0).abs() < 0.05, "{:?}", h[1]);
    }
}
