//! cpal 出力ストリームと、UI 側から操作するための [`EngineHandle`]。
//!
//! `cpal::Stream` は `Send` ではないので、専用スレッドを立ててそこでストリームを
//! 生成・保持する。UI 側には Send + Sync な [`EngineHandle`] だけを渡す。

use crate::data::{PlaybackData, SampleBank};
use crate::midi::{MidiConnection, MidiSink, MidiTake, RecordedNote, LIVE_NO_TRACK};
use crate::plugins::PluginOwner;
use crate::render::{Renderer, Shared, NO_SEEK};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use glaux_core::{Project, TempoMap, Tick, TrackId};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("出力デバイスが見つかりません")]
    NoDevice,
    #[error("サンプルフォーマット {0} は未対応です(f32 のみ)")]
    UnsupportedFormat(String),
    #[error("出力ストリームを開けません: {0}")]
    Stream(String),
}

/// 曲の新しさ。`opened` は曲を開くたびに、`version` は編集のたびに増える。版数は曲を切り替えると
/// 小さくなりうるので、(開いた番号, 版数) の順で比べる
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProjectStamp {
    pub opened: u64,
    pub version: u64,
}

/// UI(Tauri)側から再生を操作するハンドル。クローン可能・Send + Sync。
#[derive(Clone)]
/// ロックは毒化しても中身を取り出して使い続ける(どこかで 1 回落ちた後、以後の操作がすべて落ちないように)
pub struct EngineHandle {
    shared: Arc<Shared>,
    /// 出力のサンプルレート(f64 のビット列)。出力デバイスを切り替えると変わりうる
    sample_rate: Arc<AtomicU64>,
    /// オーディオスレッドへの制御要求(出力デバイスの切り替え)
    ctl: mpsc::Sender<Ctl>,
    /// 使用中の出力デバイス名
    output_name: Arc<Mutex<String>>,
    /// 出力バッファの大きさ(フレーム)の希望と、実際に開いたときの様子
    buffer: Arc<Mutex<BufferInfo>>,
    /// ラウドネス・スペクトルの計算(UI の問い合わせのスレッドで動く)
    meter: Arc<Mutex<crate::monitor::Meter>>,
    /// 録音・入力テストに使う入力デバイス(None = OS の既定)
    input_device: Arc<Mutex<Option<String>>>,
    /// 入力テスト(録音せずレベルだけ見る)
    monitor: Arc<Mutex<Option<crate::record::Recording>>>,
    /// 入力テストの音を出力で聴くか(入力テストを開き直しても続ける)と、最後に渡した受け口
    /// (オーディオスレッドで最後の参照が外れて解放されないよう、使い終わるまでここで持つ)
    listen_on: Arc<AtomicBool>,
    listen_keep: Arc<Mutex<Vec<Arc<crate::render::ListenTap>>>>,
    /// 再生ヘッドの tick 変換・シーク用に最新のテンポマップを持つ
    tempo: Arc<Mutex<TempoMap>>,
    /// ループ区間(tick)。テンポが変わったらサンプル位置を焼き直すために保持
    loop_ticks: Arc<Mutex<Option<(Tick, Tick)>>>,
    /// 差し替えた旧データの解放をオーディオスレッドで起こさないための退避場所
    graveyard: Arc<Mutex<Vec<Arc<PlaybackData>>>>,
    /// 同じく、片付けた聴き比べの音(数分ぶんの波形を持つことがある)
    ab_graveyard: Arc<Mutex<Vec<Arc<crate::ab::AbClip>>>>,
    /// 曲の差し替えの順番待ち(作り始めから差し替えの終わりまで持つ)と、反映済みの曲の新しさ。
    /// 作る時間は曲ごとに違うので、これが無いと古い曲が後から上書きしうる
    order: Arc<Mutex<Option<ProjectStamp>>>,
    /// 再生データ・テンポ・トラックの並び・ループ位置をひとまとまりで書き換えるための短いロック
    /// (取る順は order → update → それぞれの中身)
    update: Arc<Mutex<()>>,
    /// ノートの展開結果(ミキサーの操作などでは作り直さない)
    notes: Arc<Mutex<crate::data::NoteCache>>,
    /// デコード済みサンプルのキャッシュ(サンプラー音源用)
    bank: Arc<Mutex<SampleBank>>,
    /// 進行中の録音(あれば)
    recording: Arc<Mutex<Option<RecordSession>>>,
    /// 接続中の MIDI 入力
    midi: Arc<Mutex<Option<MidiConnection>>>,
    /// MIDI 録音のイベント(受信コールバックが書く)と、その付帯情報
    midi_take: Arc<Mutex<Option<MidiTake>>>,
    midi_rec: Arc<Mutex<Option<MidiRecSession>>>,
    /// 最後に MIDI を受信した時刻(`Shared::epoch` からの ms + 1。0 = 未受信)
    midi_seen: Arc<AtomicU64>,
    /// ライブ演奏の送り先トラックと、index 解決用の直近のトラック順
    live_target: Arc<Mutex<Option<TrackId>>>,
    track_order: Arc<Mutex<Vec<TrackId>>>,
    /// CLAP プラグイン(トラックへの割り当てとプラグインのスレッド)
    plugins: Arc<crate::plugins::PluginManager>,
}

/// 進行中の MIDI 録音の付帯情報。
struct MidiRecSession {
    clip_start: Tick,
    metronome_auto: bool,
}

/// MIDI 録音停止の結果。
pub struct MidiRecordOutcome {
    /// クリップを置く位置(カウントイン後)
    pub clip_start: Tick,
    /// 停止位置(tick)
    pub stop_tick: Tick,
    /// 組み立てたノート(絶対 tick)
    pub notes: Vec<RecordedNote>,
}

/// 進行中の録音の付帯情報。
struct RecordSession {
    rec: crate::record::Recording,
    /// クリップを置く位置(カウントイン後)
    clip_start: Tick,
    /// 入力ストリームが動き出した時刻と、再生を始めた時刻(準備時間 = 差)
    ready_at: std::time::Instant,
    play_at: Option<std::time::Instant>,
    /// 波形の頭から捨てる秒数(カウントイン + レイテンシ補正)
    skip_secs: f64,
    /// 録音開始時にメトロノームを自動 ON にした(停止時に戻す)
    metronome_auto: bool,
    /// メトロノームだけの録音(遅延の較正)
    click_only: bool,
}

/// 録音した波形の頭から捨てる長さ(サンプル): 再生が始まるまでの準備時間 + カウントインと
/// レイテンシ補正 + 曲の音が遅延補正で遅れて聞こえる分
fn take_offset(lead: f64, skip: f64, pdc: f64, sample_rate: u32) -> u64 {
    ((lead + (skip + pdc)).max(0.0) * sample_rate as f64) as u64
}

/// 録音停止の結果。
pub struct RecordOutcome {
    pub result: crate::record::RecordResult,
    /// クリップを置く位置
    pub clip_start: Tick,
    /// 波形の頭から捨てるサンプル数(準備時間 + カウントイン + レイテンシ補正)
    pub offset_samples: u64,
}

/// 退避した旧データのうち、ここだけが持っている(= オーディオスレッドがもう使っていない)ものを解放する。
/// 差し替えた後のデータは ArcSwap から外れているので、参照が 1 から増えることはない。
/// ほかのスレッドが触っている最中なら何もしない(次の機会に回す)。解放そのものはロックの外で行う
fn reclaim<T>(graveyard: &Mutex<Vec<Arc<T>>>) {
    let mut g = match graveyard.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if g.is_empty() {
        return;
    }
    let (in_use, unused): (Vec<_>, Vec<_>) = g.drain(..).partition(|d| Arc::strong_count(d) > 1);
    *g = in_use;
    drop(g);
    drop(unused);
}

impl EngineHandle {
    /// 開いた出力(または試験用の共有データ)からハンドルを組み立てる
    fn assemble(
        shared: Arc<Shared>,
        sample_rate: f64,
        output_name: String,
        buffer: BufferInfo,
        ctl: mpsc::Sender<Ctl>,
    ) -> Self {
        let plugins = Arc::new(crate::plugins::PluginManager::start(
            shared.plugin_slots.clone(),
        ));
        EngineHandle {
            shared,
            sample_rate: Arc::new(AtomicU64::new(sample_rate.to_bits())),
            ctl,
            output_name: Arc::new(Mutex::new(output_name)),
            buffer: Arc::new(Mutex::new(buffer)),
            meter: Arc::new(Mutex::new(crate::monitor::Meter::default())),
            input_device: Arc::new(Mutex::new(None)),
            monitor: Arc::new(Mutex::new(None)),
            listen_on: Arc::new(AtomicBool::new(false)),
            listen_keep: Arc::new(Mutex::new(Vec::new())),
            tempo: Arc::new(Mutex::new(TempoMap::default())),
            loop_ticks: Arc::new(Mutex::new(None)),
            graveyard: Arc::new(Mutex::new(Vec::new())),
            ab_graveyard: Arc::new(Mutex::new(Vec::new())),
            order: Arc::new(Mutex::new(None)),
            update: Arc::new(Mutex::new(())),
            notes: Arc::new(Mutex::new(Default::default())),
            bank: Arc::new(Mutex::new(SampleBank::default())),
            recording: Arc::new(Mutex::new(None)),
            midi: Arc::new(Mutex::new(None)),
            midi_take: Arc::new(Mutex::new(None)),
            midi_rec: Arc::new(Mutex::new(None)),
            midi_seen: Arc::new(AtomicU64::new(0)),
            live_target: Arc::new(Mutex::new(None)),
            track_order: Arc::new(Mutex::new(Vec::new())),
            plugins,
        }
    }

    pub fn sample_rate(&self) -> f64 {
        f64::from_bits(self.sample_rate.load(Ordering::Acquire))
    }

    /// プロジェクトから再生データを構築して差し替える(UI スレッドで呼ぶ)。
    /// `project_dir` はサンプラー音源の WAV 解決に使う。
    ///
    /// 呼んだ順に必ず反映する。複数のスレッドから曲を送るときは、古い曲で上書きしないよう
    /// [`set_project_versioned`](Self::set_project_versioned) を使う。
    pub fn set_project(&self, project: &Project, project_dir: &std::path::Path) {
        let _order = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.replace_project(project, project_dir);
    }

    /// 確定した曲を反映する。反映済みの曲より古ければ捨てて false を返す
    /// (同じ版は反映し直す。出力デバイスを替えたときの作り直しと、試し聴きから元の曲へ戻すため)
    pub fn set_project_versioned(
        &self,
        project: &Project,
        project_dir: &std::path::Path,
        stamp: ProjectStamp,
    ) -> bool {
        let mut applied = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if applied.is_some_and(|a| stamp < a) {
            return false;
        }
        self.replace_project(project, project_dir);
        *applied = Some(stamp);
        true
    }

    /// 確定前の試し(つまみを動かしている間など)を反映する。`base` は元にした曲の新しさで、
    /// それより新しい曲がもう反映されていれば捨てて false を返す
    pub fn set_preview_project(
        &self,
        project: &Project,
        project_dir: &std::path::Path,
        base: ProjectStamp,
    ) -> bool {
        // 反映済みの新しさは進めない(同じ版の確定した曲で、後から元に戻せるように)
        let applied = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if applied.is_some_and(|a| base < a) {
            return false;
        }
        self.replace_project(project, project_dir);
        true
    }

    /// 再生データを作って差し替える。`order` を持って呼ぶこと
    fn replace_project(&self, project: &Project, project_dir: &std::path::Path) {
        let data = {
            let mut bank = self
                .bank
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            bank.sync(project, project_dir);
            bank.plugin_slots = self.plugins.sync(project, self.sample_rate());
            let mut notes = self
                .notes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::new(crate::data::build_playback_data_cached(
                project,
                self.sample_rate(),
                &bank,
                &mut notes,
            ))
        };
        let update = self
            .update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old = self.shared.data.swap(data);
        // 退避してから先へ進む(ここから先で何が起きても、最後の参照をオーディオスレッドに渡さない)
        self.graveyard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(old);
        *self
            .tempo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = project.tempo_map.clone();
        *self
            .track_order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            project.tracks.iter().map(|t| t.id.clone()).collect();
        self.update_live_track();
        // テンポが変わっているかもしれないのでループ区間のサンプル位置を焼き直す
        if let Some((start, end)) = *self
            .loop_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            self.write_loop_samples(start, end);
        }
        drop(update);
        self.reclaim_graveyard();
    }

    /// 差し替えた旧データ(曲・聴き比べの音・入力テストの受け口)のうち、オーディオスレッドが使い終わったものを解放する。
    /// 画面が定期的に呼ぶ読み出し([`take_stats`](Self::take_stats) など)からも呼び、
    /// 次の編集を待たずに片付ける。オーディオスレッドからは呼ばない
    pub fn reclaim_graveyard(&self) {
        reclaim(&self.graveyard);
        reclaim(&self.ab_graveyard);
        reclaim(&self.listen_keep);
    }

    /// アプリから鳴る音の音量(dB)。聴く音量だけで、曲・メーター・書き出しには入らない。-60 以下で無音
    pub fn set_output_volume_db(&self, db: f32) {
        let amp = if db <= -60.0 {
            0.0
        } else {
            10f32.powf(db.min(12.0) / 20.0)
        };
        self.shared
            .output_gain
            .store(amp.to_bits(), Ordering::Relaxed);
    }

    pub fn play(&self) {
        self.shared.playing.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Release);
    }

    /// 停止 = 一時停止 + 先頭へ。
    pub fn stop(&self) {
        self.pause();
        self.shared.seek.store(0, Ordering::Release);
        // 停止中はレンダラが seek を消費するまで pos が古いままなので、表示用に即反映
        self.shared.show_pos(0);
    }

    pub fn seek_tick(&self, tick: Tick) {
        let seconds = self
            .tempo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tick_to_seconds(tick);
        // 巨大な tick(遅いテンポの曲の遠く)でも、「シークなし」の印と取り違えない
        let sample = ((seconds * self.sample_rate()) as u64).min(NO_SEEK - 1);
        self.shared.seek.store(sample, Ordering::Release);
        self.shared.show_pos(sample);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    /// ループ区間を設定する(tick)。再生位置が終端に達すると区間頭へ戻る。
    pub fn set_loop(&self, start: Tick, end: Tick) -> Result<(), String> {
        if end <= start {
            return Err("ループ終端は始端より後にすること".to_owned());
        }
        // 曲の差し替えの途中に割り込んで、前のテンポの位置で上書きしないように
        let _update = self
            .update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *self
            .loop_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((start, end));
        self.write_loop_samples(start, end);
        Ok(())
    }

    /// ループを解除する。
    pub fn clear_loop(&self) {
        let _update = self
            .update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *self
            .loop_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        // end を先に 0 にしてから start を消す(常に「無効」側へ倒れる)
        self.shared.loop_end.store(0, Ordering::Release);
        self.shared.loop_start.store(0, Ordering::Release);
    }

    /// 現在のループ区間(tick)。
    pub fn loop_region(&self) -> Option<(Tick, Tick)> {
        *self
            .loop_ticks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_loop_samples(&self, start: Tick, end: Tick) {
        let tempo = self
            .tempo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let s = (tempo.tick_to_seconds(start) * self.sample_rate()) as u64;
        let e = (tempo.tick_to_seconds(end) * self.sample_rate()) as u64;
        drop(tempo);
        if e <= s {
            self.shared.loop_end.store(0, Ordering::Release);
            self.shared.loop_start.store(0, Ordering::Release);
            return;
        }
        // 旧区間との混合で end <= start にならないよう、end を後から書く
        self.shared.loop_start.store(s, Ordering::Release);
        self.shared.loop_end.store(e, Ordering::Release);
    }

    /// ノートを 1 音だけ試聴する(ピアノロールの編集フィードバック用)。
    /// 停止中でも鳴る。`track_index` のトラックの音源・音量・パンを使う。
    pub fn preview_note(&self, track_index: usize, pitch: u8, vel: u8, dur_ms: u16) {
        use std::sync::atomic::AtomicU64;
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed) & 0xFFFF;
        let packed = (counter.max(1) << 48)
            | (((track_index as u64) & 0xFFFF) << 32)
            | ((dur_ms as u64) << 16)
            | ((pitch as u64) << 8)
            | (vel as u64);
        self.shared.preview.store(packed, Ordering::Release);
    }

    /// 画面の鍵盤から 1 音を押す(離すまで鳴る。停止中でも鳴る)。`track_index` のトラックの音源で鳴らす。
    /// 音色エディタの試しの鍵盤・押している間鳴る絵に使う(MIDI キーボードと同じライブの列)
    pub fn live_note_on(&self, track_index: usize, pitch: u8, vel: u8) {
        self.shared.live.push(crate::midi::LiveEvent::NoteOn {
            track: (track_index as u32).min(crate::midi::LIVE_NO_TRACK - 1),
            pitch: pitch.min(127),
            vel: vel.clamp(1, 127),
            ch: 0,
        });
    }

    /// [`live_note_on`](Self::live_note_on) で押した音を離す
    pub fn live_note_off(&self, pitch: u8) {
        self.shared.live.push(crate::midi::LiveEvent::NoteOff {
            pitch: pitch.min(127),
            ch: 0,
        });
    }

    /// 押している音を全部離す(音色エディタを閉じる・取り消す・切り替えるとき)
    pub fn live_all_off(&self) {
        self.shared.live.push(crate::midi::LiveEvent::AllOff);
    }

    /// 録音を開始する(既定の入力デバイス → `path` に WAV。`stereo` なら 2 ch 以上の入力をステレオで)。
    /// `count_in_ticks` ぶん先の位置にクリップを置き、その間はメトロノームで
    /// カウントインする(`metronome_on` なら録音中メトロノームを自動 ON)。
    /// `latency_secs` は出力レイテンシ補正(聴いて歌う分の遅れを前へ詰める)。
    /// 戻り値はクリップを置く位置(tick)。既に録音中ならエラー。
    /// 呼び出し側はこの直後に [`play`](Self::play) → [`mark_play_started`](Self::mark_play_started)。
    pub fn start_recording(
        &self,
        path: std::path::PathBuf,
        count_in_ticks: Tick,
        latency_secs: f64,
        metronome_on: bool,
        stereo: bool,
    ) -> Result<Tick, EngineError> {
        let mut slot = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() || self.is_midi_recording() {
            return Err(EngineError::Stream("既に録音中です".into()));
        }
        let now = self.position_tick();
        let clip_start = now + count_in_ticks;
        let count_in_secs = {
            let tempo = self
                .tempo
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tempo.tick_to_seconds(clip_start) - tempo.tick_to_seconds(now)
        };
        // 入力テスト中なら止める(同じデバイスを二重に開かない)。聴くのもやめる
        self.listen_on.store(false, Ordering::Release);
        self.attach_listen(None);
        if let Some(m) = self
            .monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = m.stop();
        }
        let device = self
            .input_device
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let rec = crate::record::start_input(Some(path), device.as_deref(), stereo)?;
        let metronome_auto = metronome_on && !self.shared.metronome.load(Ordering::Acquire);
        if metronome_on {
            self.shared.metronome.store(true, Ordering::Release);
        }
        self.shared.recording.store(true, Ordering::Release);
        *slot = Some(RecordSession {
            rec,
            clip_start,
            ready_at: std::time::Instant::now(),
            play_at: None,
            skip_secs: count_in_secs + latency_secs,
            click_only: self.shared.click_only.load(Ordering::Acquire),
            metronome_auto,
        });
        Ok(clip_start)
    }

    /// 再生を始めた時刻を記録する(録音開始の準備時間を波形の頭から差し引くため)。
    pub fn mark_play_started(&self) {
        if let Some(s) = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            s.play_at = Some(std::time::Instant::now());
        }
    }

    /// 録音を止めて WAV を確定する。
    pub fn stop_recording(&self) -> Result<RecordOutcome, EngineError> {
        let taken = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.shared.recording.store(false, Ordering::Release);
        let Some(s) = taken else {
            return Err(EngineError::Stream("録音していません".into()));
        };
        if s.metronome_auto {
            self.shared.metronome.store(false, Ordering::Release);
        }
        let result = s.rec.stop()?;
        let lead = s
            .play_at
            .map(|p| p.duration_since(s.ready_at).as_secs_f64())
            .unwrap_or(0.0);
        // 曲の音は遅延補正の分だけ遅れて聞こえ、演奏もそれに合わせて遅れる。
        // 較正中のクリックは補正を通らないので入れない(入れると較正の値に混ざる)
        let pdc_secs = if s.click_only {
            0.0
        } else {
            self.output_latency_secs()
        };
        let offset_samples = take_offset(lead, s.skip_secs, pdc_secs, result.sample_rate);
        Ok(RecordOutcome {
            result,
            clip_start: s.clip_start,
            offset_samples,
        })
    }

    pub fn is_recording(&self) -> bool {
        self.recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    // ---- CLAP プラグイン ----

    /// 載っている CLAP プラグイン(トラックの音源・エフェクト)の今の状態(base64。プロジェクトへ保存する用)と、
    /// 上書きしているパラメータの今の値を返す。
    pub fn save_plugin_state(
        &self,
        owner: &PluginOwner,
    ) -> Result<(String, Vec<(u32, f64)>), String> {
        self.plugins.save_state(owner)
    }

    /// プラグインの画面を開く。
    pub fn open_plugin_gui(&self, owner: &PluginOwner, title: &str) -> Result<(), String> {
        self.plugins.open_gui(owner, title)
    }

    pub fn close_plugin_gui(&self, owner: &PluginOwner) {
        self.plugins.close_gui(owner);
    }

    /// プラグインのスレッドからの知らせ(状態の変化・画面を閉じた)。
    pub fn take_plugin_events(&self) -> Vec<(PluginOwner, crate::plugins::PluginEvent)> {
        self.plugins.take_events()
    }

    /// 保存した状態をプロジェクトに書いたことを知らせる(読み込み直しを防ぐ)。
    pub fn note_plugin_state_saved(&self, owner: &PluginOwner, state: &str, params: &[(u32, f64)]) {
        self.plugins.note_state_saved(owner, state, params);
    }

    // ---- MIDI キーボード ----

    /// MIDI 入力に接続する(None = 切断)。以前の接続は切る。
    pub fn set_midi_input(&self, name: Option<String>) -> Result<(), EngineError> {
        let mut slot = self
            .midi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = None;
        // 押しっぱなしで切断されても音が残らないように
        self.shared.live.push(crate::midi::LiveEvent::AllOff);
        let Some(name) = name else {
            return Ok(());
        };
        let sink = MidiSink {
            shared: self.shared.clone(),
            tempo: self.tempo.clone(),
            sample_rate: self.sample_rate.clone(),
            take: self.midi_take.clone(),
            last_seen: self.midi_seen.clone(),
            bends: Default::default(),
        };
        *slot = Some(MidiConnection::open(&name, sink).map_err(EngineError::Stream)?);
        Ok(())
    }

    /// 接続中の MIDI 入力名。
    pub fn midi_input(&self) -> Option<String> {
        self.midi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|c| c.name.clone())
    }

    /// 最後に MIDI を受信してからの経過ミリ秒(未受信なら None)。受信ランプ用。
    pub fn midi_idle_ms(&self) -> Option<u64> {
        let seen = self.midi_seen.load(Ordering::Acquire);
        (seen > 0)
            .then(|| (self.shared.epoch.elapsed().as_millis() as u64).saturating_sub(seen - 1))
    }

    /// ライブ演奏(MIDI キーボード)の送り先トラック。None なら既定音色で鳴らす。
    /// 切り替えたら発音中の音は離す。
    pub fn set_live_target(&self, track: Option<TrackId>) {
        let _update = self
            .update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *self
            .live_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = track;
        self.shared.live.push(crate::midi::LiveEvent::AllOff);
        self.update_live_track();
    }

    pub fn live_target(&self) -> Option<TrackId> {
        self.live_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn update_live_track(&self) {
        let target = self
            .live_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let index = target.and_then(|id| {
            self.track_order
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .position(|t| *t == id)
        });
        self.shared.live_track.store(
            index.map_or(LIVE_NO_TRACK, |i| (i as u32).min(LIVE_NO_TRACK - 1)),
            Ordering::Release,
        );
    }

    /// MIDI 録音を開始する。`count_in_ticks` ぶん先にクリップを置き、その間は
    /// カウントインする。戻り値はクリップを置く位置。呼び出し側はこの直後に
    /// [`play`](Self::play) する。
    pub fn start_midi_recording(
        &self,
        count_in_ticks: Tick,
        metronome_on: bool,
    ) -> Result<Tick, EngineError> {
        let mut rec = self
            .midi_rec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if rec.is_some() || self.is_recording() {
            return Err(EngineError::Stream("既に録音中です".into()));
        }
        if self.midi_input().is_none() {
            return Err(EngineError::Stream(
                "MIDI 入力が接続されていません(設定で選んでください)".into(),
            ));
        }
        let clip_start = self.position_tick() + count_in_ticks;
        let metronome_auto = metronome_on && !self.shared.metronome.load(Ordering::Acquire);
        if metronome_on {
            self.shared.metronome.store(true, Ordering::Release);
        }
        self.shared.recording.store(true, Ordering::Release);
        *self
            .midi_take
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(MidiTake::default());
        *rec = Some(MidiRecSession {
            clip_start,
            metronome_auto,
        });
        Ok(clip_start)
    }

    /// MIDI 録音を止めてノートを組み立てる。
    pub fn stop_midi_recording(&self) -> Result<MidiRecordOutcome, EngineError> {
        let Some(s) = self
            .midi_rec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return Err(EngineError::Stream("MIDI 録音していません".into()));
        };
        let stop_tick = {
            let sample = self.shared.audible_pos();
            let tempo = self
                .tempo
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tempo.seconds_to_tick(sample / self.sample_rate())
        };
        let take = self
            .midi_take
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .unwrap_or_default();
        self.shared.recording.store(false, Ordering::Release);
        if s.metronome_auto {
            self.shared.metronome.store(false, Ordering::Release);
        }
        Ok(MidiRecordOutcome {
            clip_start: s.clip_start,
            stop_tick,
            notes: crate::midi::pair_notes(&take.events, stop_tick.0 as f64),
        })
    }

    pub fn is_midi_recording(&self) -> bool {
        self.midi_rec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// オーディオ処理の負荷統計(直近区間の平均・最大はリセットされる)。
    pub fn take_stats(&self) -> crate::render::DspStats {
        self.reclaim_graveyard();
        self.shared.stats.take()
    }

    /// トラック(再生データの並び = プロジェクトのトラックの並び)とマスターの直近のピーク(dBFS)。
    /// 読むとリセットされる(ミキサーのメーター用)
    pub fn take_levels(&self) -> (Vec<f32>, f32) {
        self.reclaim_graveyard();
        let n = self.shared.data.load().tracks.len();
        self.shared.levels.take(n)
    }

    /// 音量を抑えるエフェクト(コンプ・サイドチェイン・リミッター・ゲート)ごとの、前回からのいちばん大きい
    /// ゲインリダクション(エフェクト ID → dB、0 以上)。読むとリセットされる。切ってあるものは入らない
    pub fn take_fx_reductions(&self) -> std::collections::BTreeMap<String, f32> {
        let data = self.shared.data.load();
        self.shared.reductions.take(&data.gr_effects)
    }

    /// トラック(プロジェクトの並び)とマスターの、前回からの処理の重さ(%)。読むとリセットされる
    pub fn take_loads(&self) -> (Vec<f32>, f32) {
        let n = self.shared.data.load().tracks.len();
        self.shared.stats.take_loads(n)
    }

    // ---- オーディオデバイス ----

    /// 使用中の出力デバイス名。
    pub fn output_device(&self) -> String {
        self.output_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 出力デバイスを切り替える(None = OS の既定)。再生位置は保つ。
    /// サンプルレートが変わりうるので、呼び出し側は続けて [`set_project`](Self::set_project)
    /// で再生データを作り直すこと。
    pub fn set_output_device(&self, name: Option<String>) -> Result<(), EngineError> {
        let (reply, rx) = mpsc::channel();
        self.ctl
            .send(Ctl::SwitchOutput { name, reply })
            .map_err(|_| EngineError::Stream("オーディオスレッドが停止しています".into()))?;
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| EngineError::Stream("出力デバイスの切り替えが応答しません".into()))?
    }

    /// 出力バッファの大きさ(フレーム)を変えて、同じデバイスを開き直す。再生位置は保つ
    pub fn set_buffer_frames(&self, frames: u32) -> Result<(), EngineError> {
        self.buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requested = frames.clamp(16, 8192);
        let (reply, rx) = mpsc::channel();
        self.ctl
            .send(Ctl::Reopen { reply })
            .map_err(|_| EngineError::Stream("オーディオスレッドが停止しています".into()))?;
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|_| EngineError::Stream("出力の開き直しが応答しません".into()))?
    }

    /// 出力バッファの大きさの希望と、実際に開いたときの様子
    pub fn buffer_info(&self) -> BufferInfo {
        *self
            .buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 直前のブロックの大きさ(フレーム。OS が実際に呼んできた大きさ)
    pub fn block_frames(&self) -> u32 {
        self.shared.block_frames.load(Ordering::Relaxed)
    }

    /// 録音・入力テストに使う入力デバイス(None = OS の既定)。
    pub fn set_input_device(&self, name: Option<String>) -> Result<(), EngineError> {
        if let Some(n) = &name {
            if crate::record::find_input_device(n).is_none() {
                return Err(EngineError::Stream(format!(
                    "入力デバイスが見つかりません: {n}"
                )));
            }
        }
        *self
            .input_device
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = name;
        // 入力テスト中なら新しいデバイスで開き直す
        let was = self
            .monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(m) = was {
            let _ = m.stop();
            self.set_input_monitor(true)?;
        }
        Ok(())
    }

    /// 選択中(未選択なら OS 既定)の入力デバイス名。
    pub fn input_device(&self) -> Option<String> {
        self.input_device
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .or_else(crate::record::default_input_name)
    }

    /// 入力テスト(録音せずに入力レベルだけ測る)の開始・停止。録音中は何もしない。
    pub fn set_input_monitor(&self, on: bool) -> Result<(), EngineError> {
        let mut slot = self
            .monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !on {
            // 入力テストを止めたら、聴くのもやめる(次に始めたとき、いきなり鳴らさない)
            self.listen_on.store(false, Ordering::Release);
            self.attach_listen(None);
            if let Some(m) = slot.take() {
                let _ = m.stop();
            }
            return Ok(());
        }
        if slot.is_some() || self.is_recording() {
            return Ok(());
        }
        let device = self
            .input_device
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let m = crate::record::start_input(None, device.as_deref(), false)?;
        if self.listen_on.load(Ordering::Acquire) {
            self.attach_listen(Some(&m));
        }
        *slot = Some(m);
        Ok(())
    }

    /// 入力テストの音を出力で聴く(自分の声の確認。スピーカーだとハウリングするのでヘッドホンで)。
    /// 入力テスト中だけ鳴る。聴く音量は掛かるが、曲・メーター・書き出しには入らない
    pub fn set_input_listen(&self, on: bool) {
        self.listen_on.store(on, Ordering::Release);
        let slot = self
            .monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.attach_listen(if on { slot.as_ref() } else { None });
    }

    /// 入力テストの音を聴いているか
    pub fn input_listen(&self) -> bool {
        self.listen_on.load(Ordering::Acquire)
    }

    fn attach_listen(&self, m: Option<&crate::record::Recording>) {
        let tap = m.and_then(|m| {
            Some(Arc::new(crate::render::ListenTap {
                ring: m.tap.clone()?,
                rate: m.sample_rate,
            }))
        });
        self.shared.listen.store(tap.clone());
        // 受け口はここ(UI 側のスレッド)で手放す。いま使っているものと、差し替えた直後でオーディオスレッドが
        // まだ読んでいるものだけを持っておく(読み終えたら、次の reclaim_graveyard で解放する)
        self.listen_keep
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(tap);
        reclaim(&self.listen_keep);
    }

    pub fn input_monitoring(&self) -> bool {
        self.monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// 入力レベルのピーク(dBFS)を読み出してリセットする。録音も入力テストも
    /// していなければ None。
    pub fn take_input_peak_db(&self) -> Option<f32> {
        if let Some(s) = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            return Some(s.rec.take_peak_db());
        }
        self.monitor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|m| m.take_peak_db())
    }

    /// 較正用: 楽曲を鳴らさずメトロノームだけにする。
    pub fn set_click_only(&self, on: bool) {
        self.shared.click_only.store(on, Ordering::Release);
    }

    /// 聴き方(モノ・サイド・左右入れ替え)とクロスフィード。出力デバイスへの音だけに掛かる
    pub fn set_monitor(&self, mode: crate::monitor::MonitorMode, crossfeed: bool) {
        self.shared.monitor.set(mode, crossfeed);
    }

    /// 小さなスピーカーのシミュレーション(出力デバイスへの音だけに掛かる)
    pub fn set_speaker(&self, speaker: crate::monitor::Speaker) {
        self.shared.monitor.set_speaker(speaker);
    }

    pub fn speaker(&self) -> crate::monitor::Speaker {
        self.shared.monitor.speaker()
    }

    pub fn monitor(&self) -> (crate::monitor::MonitorMode, bool) {
        self.shared.monitor.get()
    }

    /// マスターの左右の相関(ほぼ無音なら None)
    pub fn correlation(&self) -> Option<f32> {
        self.shared.monitor.correlation()
    }

    /// マスターのラウドネス(M / S / I)と True Peak。前回から増えた音を読んで進める(再生を始めるたびに測り直す)
    pub fn loudness(&self) -> crate::monitor::LoudnessReading {
        let playing = self.shared.playing.load(Ordering::Acquire);
        self.meter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(&self.shared.monitor, self.sample_rate(), playing)
    }

    /// 音量をそろえた A/B の聴き比べの音を置く(None で片付ける。片付けたらふつうの再生に戻る)
    pub fn set_ab_clip(&self, clip: Option<crate::ab::AbClip>) {
        if clip.is_none() {
            self.shared.ab_side.store(0, Ordering::Release);
        }
        // store だと、オーディオスレッドが読んでいる間に外れた旧データの最後の参照が
        // オーディオスレッドに残り、そこで(数分ぶんの波形の)解放が起きる。退避してから、ここで解放する
        let old = self.shared.ab.swap(clip.map(Arc::new));
        if let Some(old) = old {
            self.ab_graveyard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(old);
        }
        self.reclaim_graveyard();
    }

    /// 聴き比べでどちらを鳴らすか(Off でふつうの再生)
    pub fn set_ab_side(&self, side: crate::ab::AbSide) {
        self.shared.ab_side.store(side.code(), Ordering::Release);
    }

    pub fn ab_side(&self) -> crate::ab::AbSide {
        crate::ab::AbSide::from_code(self.shared.ab_side.load(Ordering::Acquire))
    }

    /// 参考曲の聴き方(参考曲のトラックが無ければ何をしても ふつう と同じ)
    pub fn set_reference_mode(&self, mode: crate::render::RefMode) {
        self.shared.ref_mode.store(mode.code(), Ordering::Release);
    }

    pub fn reference_mode(&self) -> crate::render::RefMode {
        crate::render::RefMode::from_code(self.shared.ref_mode.load(Ordering::Acquire))
    }

    /// 参考曲と曲の音量をそろえる倍率(dB)。聴き比べの曲側・参考曲側と、重ねるときの参考曲
    pub fn set_reference_gains(&self, song_db: f32, ref_db: f32, overlay_db: f32) {
        let amp = |db: f32| 10f32.powf(db.clamp(-48.0, 12.0) / 20.0).to_bits();
        self.shared
            .ref_gain_song
            .store(amp(song_db), Ordering::Relaxed);
        self.shared
            .ref_gain_ref
            .store(amp(ref_db), Ordering::Relaxed);
        self.shared
            .ref_gain_overlay
            .store(amp(overlay_db), Ordering::Relaxed);
    }

    /// 再生の速さ(1.0 = ふつう、0.5 = 半分。音程は変えない。書き出しには効かない)
    pub fn set_speed(&self, speed: f32) {
        let s = speed.clamp(glaux_dsp::varispeed::MIN_SPEED, 1.0);
        self.shared.speed.store(s.to_bits(), Ordering::Release);
    }

    pub fn speed(&self) -> f32 {
        f32::from_bits(self.shared.speed.load(Ordering::Acquire))
    }

    /// 聴き比べの音が置いてあるか
    pub fn has_ab_clip(&self) -> bool {
        self.shared.ab.load().is_some()
    }

    /// 統合ラウドネスと True Peak の最大を測り直す
    pub fn reset_loudness(&self) {
        self.meter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
    }

    /// マスターの直近のスペクトル(1/3 オクターブ、dB)。帯域の中心は `monitor::SPECTRUM_BANDS`
    pub fn spectrum(&self) -> Vec<f32> {
        self.meter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .spectrum(&self.shared.monitor, self.sample_rate())
    }

    /// ゴニオメーターの点(古い順の (左, 右))
    pub fn scope_points(&self) -> Vec<(f32, f32)> {
        self.shared.monitor.scope_points()
    }

    pub fn set_metronome(&self, on: bool) {
        self.shared.metronome.store(on, Ordering::Release);
    }

    pub fn metronome(&self) -> bool {
        self.shared.metronome.load(Ordering::Acquire)
    }

    /// 画面に出す再生ヘッドの位置(tick)。再生中は、遅延補正で遅れて出てくる音の位置に合わせる
    /// (遅延補正が無ければ [`Self::position_tick`] と同じ)。
    pub fn playhead_tick(&self) -> Tick {
        self.reclaim_graveyard();
        self.sample_to_tick(self.shared.shown_pos())
    }

    /// これから描く音の位置(tick)。録音を置く位置・後で戻る位置など、曲の処理の基準に使う。
    pub fn position_tick(&self) -> Tick {
        self.sample_to_tick(self.shared.pos.load(Ordering::Acquire))
    }

    /// 出口までの遅延補正の合計(秒)。
    pub fn output_latency_secs(&self) -> f64 {
        self.shared.out_latency.load(Ordering::Acquire) as f64 / self.sample_rate()
    }

    fn sample_to_tick(&self, sample: u64) -> Tick {
        let seconds = sample as f64 / self.sample_rate();
        self.tempo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .seconds_to_tick(seconds)
    }
}

/// オーディオスレッドへの制御要求。
enum Ctl {
    SwitchOutput {
        name: Option<String>,
        reply: mpsc::Sender<Result<(), EngineError>>,
    },
    /// 同じデバイスを開き直す(バッファの大きさを変えたとき)
    Reopen {
        reply: mpsc::Sender<Result<(), EngineError>>,
    },
}

/// 出力バッファの既定の大きさ(フレーム。48kHz で約 11ms)。鍵盤を弾いたときの遅れと途切れにくさの釣り合い
/// (途切れるときは設定で大きくする)
pub const DEFAULT_BUFFER_FRAMES: u32 = 512;

/// 出力バッファの大きさ。小さいほど操作から音までが速いが、処理が間に合わず途切れやすい
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct BufferInfo {
    /// 希望(フレーム)
    pub requested: u32,
    /// 実際に指定できた大きさ(ドライバが受け付けず、OS 任せで開いたときは None)
    pub applied: Option<u32>,
    /// デバイスが受け付ける範囲(分からなければ None)
    pub min: Option<u32>,
    pub max: Option<u32>,
}

impl Default for BufferInfo {
    fn default() -> Self {
        BufferInfo {
            requested: DEFAULT_BUFFER_FRAMES,
            applied: None,
            min: None,
            max: None,
        }
    }
}

/// 開いた出力ストリームと、その様子
struct Opened {
    stream: cpal::Stream,
    sample_rate: f64,
    name: String,
    buffer: BufferInfo,
}

/// 利用できるオーディオデバイスの一覧。
#[derive(Clone, Debug, serde::Serialize)]
pub struct DeviceList {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    pub default_output: Option<String>,
    pub default_input: Option<String>,
}

fn device_name(d: &cpal::Device) -> String {
    d.description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| "unknown".into())
}

/// OS が認識しているオーディオデバイスを列挙する。
pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    let outputs = host
        .output_devices()
        .map(|it| it.map(|d| device_name(&d)).collect())
        .unwrap_or_default();
    let inputs = host
        .input_devices()
        .map(|it| it.map(|d| device_name(&d)).collect())
        .unwrap_or_default();
    DeviceList {
        outputs,
        inputs,
        default_output: host.default_output_device().map(|d| device_name(&d)),
        default_input: host.default_input_device().map(|d| device_name(&d)),
    }
}

/// オーディオスレッドを起動してハンドルを返す。
/// デバイスが無い環境ではエラーを返す(アプリ側は再生なしで動作を続ける)。
pub fn start_engine() -> Result<EngineHandle, EngineError> {
    let (tx, rx) = mpsc::channel::<Result<EngineHandle, EngineError>>();
    disable_power_throttling();

    std::thread::Builder::new()
        .name("glaux-audio".into())
        .spawn(move || {
            let shared = Arc::new(Shared::new(PlaybackData {
                sample_rate: 48_000.0,
                ..PlaybackData::default()
            }));
            let opened = match open_stream(None, &shared, DEFAULT_BUFFER_FRAMES) {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let (stream, sample_rate, name) = (opened.stream, opened.sample_rate, opened.name);
            let (ctl, ctl_rx) = mpsc::channel();
            let handle =
                EngineHandle::assemble(shared.clone(), sample_rate, name, opened.buffer, ctl);
            SampleBank::register_engine_bank(&handle.bank);
            let _ = tx.send(Ok(handle.clone()));
            // ストリームはこのスレッドが持ち続ける(cpal::Stream は Send でない)
            let mut stream = Some(stream);
            // 選んでいる出力デバイス(None = OS の既定)。開き直すときに使う
            let mut choice: Option<String> = None;
            let adopt = |o: Opened, stream: &mut Option<cpal::Stream>| {
                *stream = Some(o.stream);
                handle
                    .sample_rate
                    .store(o.sample_rate.to_bits(), Ordering::Release);
                *handle
                    .output_name
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = o.name;
                *handle
                    .buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = o.buffer;
            };
            while let Ok(req) = ctl_rx.recv() {
                let reply = match req {
                    Ctl::SwitchOutput { name, reply } => {
                        choice = name;
                        reply
                    }
                    Ctl::Reopen { reply } => reply,
                };
                let frames = handle
                    .buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .requested;
                // 再生位置を保つため、新しいレンダラに現在位置へのシークを渡す
                let pos = shared.pos.load(Ordering::Acquire);
                drop(stream.take());
                shared.seek.store(pos, Ordering::Release);
                let result = match open_stream(choice.as_deref(), &shared, frames) {
                    Ok(o) => {
                        adopt(o, &mut stream);
                        Ok(())
                    }
                    Err(e) => {
                        // 失敗したら既定デバイスに戻す
                        choice = None;
                        if let Ok(o) = open_stream(None, &shared, frames) {
                            adopt(o, &mut stream);
                        }
                        Err(e)
                    }
                };
                let _ = reply.send(result);
            }
        })
        .expect("audio thread spawn");

    rx.recv().unwrap_or(Err(EngineError::NoDevice))
}

/// 出力ストリームを開いて再生を始める。`frames` はバッファの大きさの希望
/// (デバイスの受け付ける範囲に丸める。ドライバが拒否したら OS 任せで開く)。
fn open_stream(
    name: Option<&str>,
    shared: &Arc<Shared>,
    frames: u32,
) -> Result<Opened, EngineError> {
    let host = cpal::default_host();
    let device = match name {
        Some(n) => host
            .output_devices()
            .map_err(|e| EngineError::Stream(e.to_string()))?
            .find(|d| device_name(d) == n)
            .ok_or_else(|| EngineError::Stream(format!("出力デバイスが見つかりません: {n}")))?,
        None => host.default_output_device().ok_or(EngineError::NoDevice)?,
    };
    let config = device
        .default_output_config()
        .map_err(|e| EngineError::Stream(e.to_string()))?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err(EngineError::UnsupportedFormat(
            config.sample_format().to_string(),
        ));
    }
    let sample_rate = config.sample_rate() as f64;
    let channels = config.channels() as usize;
    let dev_name = device_name(&device);
    tracing::info!("オーディオ出力: {dev_name} / {sample_rate} Hz / {channels} ch");

    // 既定は 512 フレーム(≒ 11ms @48k)。途切れるなら設定で大きく、遅れが気になるなら小さくできる。
    // デバイスの受け付ける範囲に丸め、ドライバが拒否したら OS 任せで開く
    let (min, max) = match config.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => (Some(*min), Some(*max)),
        cpal::SupportedBufferSize::Unknown => (None, None),
    };
    let want = frames.clamp(min.unwrap_or(16).max(16), max.unwrap_or(8192).min(8192));
    let mut stream_config = config.config();
    stream_config.buffer_size = cpal::BufferSize::Fixed(want);
    let mut applied = Some(want);
    // 開き直したら、前の出力で止めた知らせを消す
    shared.stats.audio_panicked.store(false, Ordering::Release);
    let stream = match device.build_output_stream(
        stream_config,
        {
            let mut r = Renderer::new_at(shared.clone(), sample_rate)
                .with_retire(crate::render::retire_channel());
            let mut cb = guarded_callback(move |out| r.process(out, channels), shared);
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| cb(out)
        },
        stream_error_handler(shared),
        None,
    ) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("バッファ {want} での起動に失敗({e})。既定バッファで再試行");
            applied = None;
            let mut r = Renderer::new_at(shared.clone(), sample_rate)
                .with_retire(crate::render::retire_channel());
            device
                .build_output_stream(
                    config.config(),
                    {
                        let mut cb = guarded_callback(move |out| r.process(out, channels), shared);
                        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| cb(out)
                    },
                    stream_error_handler(shared),
                    None,
                )
                .map_err(|e| EngineError::Stream(e.to_string()))?
        }
    };
    stream
        .play()
        .map_err(|e| EngineError::Stream(e.to_string()))?;
    Ok(Opened {
        stream,
        sample_rate,
        name: dev_name,
        buffer: BufferInfo {
            requested: frames,
            applied,
            min,
            max,
        },
    })
}

/// オーディオスレッドの処理を包む(#69)。中で panic したら、その回から出力を無音にして止め、
/// 画面に知らせる(`audio_panicked`)。止めずに呼び続けると、壊れた状態で毎回 panic して
/// そのたびに記録を書く(オーディオスレッドでファイルを書く)ことになるため。出力を開き直すと戻る。
/// panic しない間は catch_unwind の費用はかからない
fn guarded_callback(
    mut process: impl FnMut(&mut [f32]) + Send + 'static,
    shared: &Arc<Shared>,
) -> impl FnMut(&mut [f32]) + Send + 'static {
    let shared = shared.clone();
    let mut broken = false;
    move |out: &mut [f32]| {
        if !broken {
            let ok =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process(out))).is_ok();
            if ok {
                return;
            }
            broken = true;
            shared.stats.audio_panicked.store(true, Ordering::Release);
        }
        out.fill(0.0);
    }
}

/// ストリームのエラーの受け口。音切れ(xrun)とリアルタイム優先度の拒否は数えて UI に出す
fn stream_error_handler(shared: &Arc<Shared>) -> impl FnMut(cpal::Error) + Send + 'static {
    let shared = shared.clone();
    move |e: cpal::Error| match e.kind() {
        cpal::ErrorKind::Xrun => {
            shared.stats.xruns.fetch_add(1, Ordering::Relaxed);
        }
        cpal::ErrorKind::RealtimeDenied => {
            shared.stats.realtime_denied.store(true, Ordering::Relaxed);
            tracing::warn!("オーディオスレッドのリアルタイム優先度が認められませんでした: {e}");
        }
        _ => tracing::error!("オーディオストリームエラー: {e}"),
    }
}

// ハンドルは UI・MCP の複数スレッドで共有する(MIDI 接続を持っても Send + Sync を保つ)
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<EngineHandle>();
};

/// Windows の電力抑制(EcoQoS)からこのプロセスを外す。ハイブリッド CPU で省電力のコアへ回されたり
/// 実行速度を落とされたりすると、音が途切れる原因になる(Steinberg も案内している対策)
fn disable_power_throttling() {
    #[cfg(windows)]
    // SAFETY: 自分のプロセスの電力抑制の設定を変えるだけ。構造体は API の定義どおり
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
            PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            PROCESS_POWER_THROTTLING_STATE,
        };
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            // ControlMask に立てて StateMask に立てない = 抑制しない
            StateMask: 0,
        };
        let ok = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        if ok == 0 {
            tracing::warn!("電力抑制(EcoQoS)を外せませんでした");
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn a_panicking_callback_goes_silent_and_reports_once() {
        let shared = Arc::new(Shared::new(crate::data::PlaybackData::default()));
        let mut calls = 0;
        let mut cb = guarded_callback(
            move |out: &mut [f32]| {
                calls += 1;
                out.fill(0.5);
                if calls == 2 {
                    panic!("テスト用の panic");
                }
            },
            &shared,
        );
        let mut buf = [0.0f32; 8];
        cb(&mut buf);
        assert_eq!(buf, [0.5; 8]);
        assert!(!shared.stats.audio_panicked.load(Ordering::Acquire));
        cb(&mut buf);
        assert_eq!(buf, [0.0; 8], "panic した回は無音");
        assert!(shared.stats.audio_panicked.load(Ordering::Acquire));
        cb(&mut buf);
        assert_eq!(buf, [0.0; 8], "その後も呼ばずに無音");
    }
}

#[cfg(test)]
mod handle_tests {
    use super::*;
    use std::path::Path;

    /// 出力デバイスを開かないハンドル
    fn handle() -> EngineHandle {
        let shared = Arc::new(Shared::new(PlaybackData {
            sample_rate: 48_000.0,
            ..PlaybackData::default()
        }));
        EngineHandle::assemble(
            shared,
            48_000.0,
            "試験".into(),
            BufferInfo::default(),
            mpsc::channel().0,
        )
    }

    fn song(bpm: f64) -> Project {
        let mut p = Project::new("試験");
        p.tempo_map = TempoMap::constant(bpm).unwrap();
        p
    }

    fn bpm(h: &EngineHandle) -> f64 {
        h.tempo.lock().unwrap().bpm_at(Tick(0))
    }

    fn at(opened: u64, version: u64) -> ProjectStamp {
        ProjectStamp { opened, version }
    }

    fn clip() -> crate::ab::AbClip {
        crate::ab::AbClip {
            start: 0,
            takes: vec![vec![0.0; 64]; 2],
            gains: vec![1.0; 2],
        }
    }

    #[test]
    fn an_ab_clip_in_use_is_kept_until_the_reader_lets_go() {
        let h = handle();
        h.set_ab_clip(Some(clip()));
        // オーディオスレッドが読んでいる最中のつもり
        let reading = h.shared.ab.load();
        let weak = Arc::downgrade(reading.as_ref().expect("置いた音がある"));
        h.set_ab_clip(None);
        assert!(!h.has_ab_clip());
        assert_eq!(h.ab_graveyard.lock().unwrap().len(), 1, "退避してある");
        h.take_stats();
        assert_eq!(weak.strong_count(), 2, "読んでいる間は解放しない");
        // 読み手が離しても、最後の参照は退避場所にある(読み手の側では解放されない)
        drop(reading);
        assert_eq!(weak.strong_count(), 1);
        // 次の編集を待たず、画面の定期的な読み出しで片付く
        h.take_stats();
        assert_eq!(weak.strong_count(), 0);
        assert!(h.ab_graveyard.lock().unwrap().is_empty());
    }

    /// 遅延補正の分だけ、画面の位置は手前に・録音の頭は多めに捨てる。補正が無ければこれまでと同じ
    #[test]
    fn playhead_and_recording_account_for_the_output_latency() {
        let h = handle();
        h.set_project(&song(120.0), Path::new("."));
        h.seek_tick(Tick(1920));
        assert_eq!(
            (h.playhead_tick(), h.position_tick()),
            (Tick(1920), Tick(1920))
        );
        assert_eq!(h.output_latency_secs(), 0.0);
        assert_eq!(
            take_offset(0.02, 2.05, 0.0, 44_100),
            (2.07 * 44_100.0) as u64
        );
        // 出口まで 1200 サンプル(25ms)遅れる曲を鳴らしている
        h.shared.out_latency.store(1_200, Ordering::Release);
        h.shared.heard_pos.store(48_000 - 1_200, Ordering::Release);
        h.play();
        assert_eq!(h.position_tick(), Tick(1920));
        assert_eq!(h.playhead_tick(), Tick(1920 - 48));
        assert_eq!(h.output_latency_secs(), 0.025);
        let extra = take_offset(0.02, 2.05, 0.025, 48_000) - take_offset(0.02, 2.05, 0.0, 48_000);
        assert!((1_199..=1_201).contains(&extra), "{extra}");
        h.stop();
        assert_eq!((h.playhead_tick(), h.position_tick()), (Tick(0), Tick(0)));
    }

    #[test]
    fn old_playback_data_is_freed_without_another_edit() {
        let h = handle();
        h.set_project(&song(120.0), Path::new("."));
        let reading = h.shared.data.load_full();
        let weak = Arc::downgrade(&reading);
        h.set_project(&song(130.0), Path::new("."));
        assert_eq!(h.graveyard.lock().unwrap().len(), 1);
        drop(reading);
        h.playhead_tick();
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn input_listen_taps_are_kept_only_while_in_use() {
        let h = handle();
        let input = || crate::record::Recording::for_test(48_000);
        let first = input();
        h.attach_listen(Some(&first));
        // オーディオスレッドが読んでいる最中のつもり
        let reading = h.shared.listen.load();
        let weak = Arc::downgrade(reading.as_ref().expect("受け口がある"));
        h.attach_listen(Some(&input()));
        assert_eq!(h.listen_keep.lock().unwrap().len(), 2, "読んでいる間は残す");
        drop(reading);
        assert_eq!(weak.strong_count(), 1, "読み手の側では解放されない");
        h.take_stats();
        assert_eq!(weak.strong_count(), 0);
        // いま使っているものだけが残り、聴くのをやめたら何も残らない
        assert_eq!(h.listen_keep.lock().unwrap().len(), 1);
        h.attach_listen(None);
        assert!(h.listen_keep.lock().unwrap().is_empty());
    }

    #[test]
    fn reclaiming_does_not_wait_for_the_lock() {
        let h = handle();
        h.set_ab_clip(Some(clip()));
        let held = h.ab_graveyard.lock().unwrap();
        h.reclaim_graveyard();
        drop(held);
    }

    #[test]
    fn an_older_song_never_overwrites_a_newer_one() {
        let h = handle();
        let dir = Path::new(".");
        assert!(h.set_project_versioned(&song(120.0), dir, at(1, 5)));
        assert!(!h.set_project_versioned(&song(90.0), dir, at(1, 4)));
        assert!(!h.set_preview_project(&song(91.0), dir, at(1, 4)));
        assert_eq!(bpm(&h), 120.0);
        // 同じ版の試しは反映し、同じ版の確定した曲で戻せる
        assert!(h.set_preview_project(&song(121.0), dir, at(1, 5)));
        assert_eq!(bpm(&h), 121.0);
        assert!(h.set_project_versioned(&song(120.0), dir, at(1, 5)));
        assert_eq!(bpm(&h), 120.0);
        // 曲を切り替えると版数は小さくなるが、開いた番号が新しいので反映する
        assert!(h.set_project_versioned(&song(140.0), dir, at(2, 0)));
        assert!(!h.set_preview_project(&song(121.0), dir, at(1, 9)));
        assert_eq!(bpm(&h), 140.0);
    }

    #[test]
    fn concurrent_updates_end_with_the_newest_song_and_matching_loop() {
        let h = handle();
        h.set_loop(Tick(960), Tick(1920)).unwrap();
        std::thread::scope(|s| {
            for v in 0..16u64 {
                let h = &h;
                s.spawn(move || {
                    let p = song(100.0 + v as f64);
                    h.set_project_versioned(&p, Path::new("."), at(1, v));
                    h.set_preview_project(&song(60.0), Path::new("."), at(1, v.min(14)));
                });
            }
        });
        assert_eq!(bpm(&h), 115.0, "最後に残るのは最も新しい版");
        let start = h.shared.loop_start.load(Ordering::Acquire);
        let sec = song(115.0).tempo_map.tick_to_seconds(Tick(960));
        assert_eq!(start, (sec * 48_000.0) as u64, "ループ位置も同じ曲のテンポ");
    }
}
