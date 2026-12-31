//! # glaux-engine
//!
//! リアルタイムオーディオエンジン(MVP)。
//!
//! 構成(`docs/HANDOFF.md` のプロセス構成に対応):
//! - [`data`]: `Project` → 再生データ(絶対サンプルに展開・ソート済みイベント列)。
//!   **UI スレッドで**構築する
//! - [`render`]: RT セーフなレンダラ。アロケーション・ロックなし。
//!   音源は `glaux-dsp` の内蔵楽器 5 種 + 音声クリップの直接再生
//! - [`output`]: cpal ストリームを専用スレッドで保持し、[`EngineHandle`] を UI に渡す
//! - [`plugins`]: CLAP プラグイン(外部の音源)の管理(プラグインのスレッド・窓口の受け渡し)
//! - [`budget`]: オフライン処理のスレッドの予算(RT 用のコアの予約・入れ子の並列の禁止・重い処理の同時実行の上限)
//! - [`record`]: 入力デバイスからの録音(リングバッファ → WAV)
//! - [`midi`]: MIDI キーボード入力(ライブ発音キュー・MIDI 録音)
//! - [`separate`]: 内蔵の音源分離(HPSS。打楽器 / 音程楽器)
//! - [`sf2`]: SoundFont の読み込みとゾーン構築
//! - [`perceptual`]: 聞こえ方の 16 の軸(明るさ・歪み・余韻など)と、その実測
//! - [`tensor_fold`]: 曲全体の音を小節の格子に折り畳み、 起こした音符を決め直して、トラックへ振り分ける(試作。調査文書 13.26 節)
//! - [`phase_carrier`]: 位相・倍音・低い音の経路を証拠として足し合わせ、起こした音符を選び直す(試作。調査文書 13.27 節)
//! - [`inverse_render`]: 起こした音符を合成して元の音から差し引き、余分な倍音・低い音の候補を選び直す(試作。調査文書 13.28 節)
//! - [`homomorphic_pitch`]: フィルタと音量が激しく動く音の高さを、フィルタの形を知らずに求め、音符を選ぶ手がかりにする(調査文書 13.30・13.33 節)
//! - [`track_partition`]: 選び直した音符を、学んだ散り方と曲の中での決め直しでトラックへ振り分ける(曲から起こす機能の本番の経路。調査文書 13.29 節)
//! - [`self_metric`]: 曲の中の「同じトラックの組」「違うトラックの組」だけから重みを決め、何通りもの分け方の合意でトラックへ振り分ける(試作。調査文書 13.31 節)
//! - [`shaping`]: 音を 1 つずつ鳴らして測りながら、聞こえ方の目標をかなえるつまみの動かし方を決める
//!
//! 割り切り(将来課題):
//! - 音声クリップのテンポ追従(Stretch::Follow)は WSOLA でオフライン伸縮(`SampleBank` にキャッシュ)。
//!   伸縮の品質は声・単音・リズム素材向け(和音の多い素材で大きく伸ばすと揺れが出る)

pub mod ab;
pub mod analyze;
pub mod bassline;
pub mod budget;
pub mod calibrate;
pub mod data;
pub mod distortion;
pub mod drum_transcribe;
pub mod export;
pub mod feel;
pub mod genre;
pub mod homomorphic_pitch;
pub mod inverse_render;
pub mod loudness;
pub mod mastering;
pub mod midi;
pub mod mir_eval;
pub mod mixcheck;
pub mod monitor;
mod note_key;
pub mod note_probe;
pub mod notefit;
pub mod notestream;
pub mod offset_knee;
pub mod output;
mod parallel;
pub mod perceptual;
pub mod perceptual_knobs;
pub mod phase_carrier;
mod plugin_knobs;
pub mod plugin_state;
pub mod plugins;
pub mod preset_paths;
pub mod record;
pub mod render;
pub mod self_metric;
pub mod separate;
pub mod sf2;
pub mod sfz;
pub mod shaping;
pub mod sound_match;
pub mod structure;
pub mod tensor_fold;
pub mod timbre;
pub mod timeline;
pub mod tonal;
pub mod track_partition;
pub mod transcribe;

pub use analyze::{
    analyze_mix, analyze_project, analyze_project_tracks, compare_projects, Analysis, Comparison,
    MaskingIssue, MixAnalysis, TrackAnalysis,
};
pub use data::{
    build_playback_data, build_playback_data_cached, load_wav, load_wav_mono, render_clip_wave,
    reverse_and_shift, warped_clip_sound, wave_peaks, ClipWave, PlaybackData, SampleBank,
};
pub use export::{
    export_audio, export_wav, limit_peaks, note_harmonics, render, render_prefader, render_project,
    render_project_range, render_stem, render_track_note, write_audio, write_flac, write_wav,
    write_wav_with, AudioFormat, ExportError, ExportOptions, ExportReport,
};
pub use midi::list_midi_inputs;
pub use output::{
    list_devices, start_engine, DeviceList, EngineError, EngineHandle, MidiRecordOutcome,
    ProjectStamp, RecordOutcome,
};
pub use record::RecordResult;
