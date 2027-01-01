//! # glaux-dsp
//!
//! 内蔵楽器デバイスと、その [`ParamSpec`](glaux_core::ParamSpec) レジストリ。
//!
//! - すべてのボイスは **RT セーフ**(アロケーション・ロックなし)。
//!   glaux-engine のオーディオスレッドから 1 サンプルずつ呼ばれる
//! - パラメータの意味情報(範囲・単位・**聴感上の効果を書いた説明**)はここが持ち、
//!   MCP の `list_params` がそのまま AI に返す。説明文の質が AI の操作精度を決める
//! - ファイル(`project.json`)には値だけが載る。[`bake_instrument`] が
//!   「スペックのデフォルト + 上書き値」を再生用の構造体に焼き込む
//!
//! 現在の内蔵楽器:
//! - `subtractive`: 減算方式シンセ(PolyBLEP オシレータ + SVF ローパス + ADSR)
//! - `drum`: ドラムシンセ(MIDI ノート番号でキック/スネア/ハイハット等を弾き分け)
//! - `pluck`: 撥弦の物理モデル(Karplus-Strong。ギター/ベース/ハープ)
//! - `sampler`: 単一サンプル再生(実録の質感。ループ・ADSR・フィルタ・ステレオ・スライス・テンポ追従)
//! - `sf2`: マルチサンプラー(SoundFont のゾーンを再生。GM 音源一式が鳴る)
//! - `fm`: FM シンセ(2 オペレーター + フィードバック。エレピ・ベル)
//! - `wavetable`: ウェーブテーブルシンセ(波形の並びを行き来して音色を動かす)
//! - `fm4`: 4 オペレーターの FM シンセ(8 アルゴリズム。DX のエレピ・ベル・ブラス・オルガン)
//! - `granular`: グラニュラー(音声素材から粒を切り出して重ねる。パッド・きらめき・時間を止めた声)
//! - `additive`: 加算合成(正弦波の部分音を最大 64 本。傾き・奇数偶数・フォルマント・部分音ごとの減衰)
//! - `acoustic_string`: 生の弦楽器の物理モデル(ピアノ・アコギ・ウッドベース。ハンマーとピック・共鳴弦・胴・マイクまで)
//! - `acoustic_bow`: 擦弦楽器の物理モデル(ヴァイオリン・ヴィオラ・チェロ・コントラバス。弓と弦の摩擦・胴・マイクまで)
//! - `acoustic_wind`: 管楽器の物理モデル(フルート・クラリネット・サックス・トランペット・ホルン。息と管・ベル・マイクまで)
//! - `acoustic_perc`: 生の打楽器とフォーリーの物理モデル(スネア・キックとタム・シンバル・ティンパニ・マリンバ / 打撃・足音・機械)
//! - `electric_string`: エレキギターとエレキベースの物理モデル(鋼弦・磁気ピックアップ・RLC トーン回路・パームミュート・DI 出力)

mod acoustic_bow;
mod acoustic_perc;
mod acoustic_stage;
mod acoustic_string;
#[cfg(test)]
mod acoustic_trial;
mod acoustic_wind;
mod additive;
mod analog_comp;
mod analog_delay;
mod analog_reverb;
pub mod convolver;
mod drum;
mod dynamics;
mod effects;
mod electric_string;
mod expr;
mod fm;
mod fm4;
mod grain_delay;
mod granular;
pub mod limiter;
mod modfx;
mod multi;
mod oversample;
mod params;
mod pedal_drive;
mod pitch;
mod player;
mod pluck;
pub mod resonance;
mod resonator;
mod reverb;
mod sampler;
mod sine;
mod special_filter;
pub mod spectral;
pub mod stretch;
pub mod stretch_hq;
pub mod string_pool;
mod studio;
mod studio_mic;
mod subtractive;
pub mod tone;
mod tube_amp;
pub mod varispeed;
mod vocoder;
mod voice;
mod wave;
mod waveguide;
mod wavetable;
mod width;
pub mod wtedit;
mod wtexpr;
pub mod zerobuf;

pub use acoustic_bow::{
    AcousticBowParams, AcousticBowVoice, BowModel, MODEL_NAMES as ACOUSTIC_BOW_MODELS,
};
pub use acoustic_perc::{
    AcousticPercParams, AcousticPercVoice, PercModel, MODEL_NAMES as ACOUSTIC_PERC_MODELS,
};
pub use acoustic_stage::{AcousticPatch, AcousticStage, StudioKnobs};
pub use acoustic_string::{
    AcousticStringParams, AcousticStringVoice, StringModel, MODEL_NAMES as ACOUSTIC_STRING_MODELS,
};
pub use acoustic_wind::{
    AcousticWindParams, AcousticWindVoice, WindModel, MODEL_NAMES as ACOUSTIC_WIND_MODELS,
};
pub use additive::{AdditiveParams, AdditiveVoice};
pub use analog_comp::{AnalogCompParams, AnalogCompState, CompModel, COMP_MODEL_NAMES};
pub use analog_delay::{
    AnalogDelayModel, AnalogDelayParams, AnalogDelayState, HeadMode, DELAY_MODEL_NAMES,
    HEAD_MODE_NAMES,
};
pub use analog_reverb::{
    AnalogReverbModel, AnalogReverbParams, AnalogReverbState, REVERB_MODEL_NAMES,
};
pub use drum::{DrumKit, DrumParams};
pub use effects::{
    amp_cab_name, bake_effect, convolution_length, effect_catalog, effect_params_spec, AmpCab,
    ConvParams, EffectParams, EffectState, SvfCoeffs, SvfState,
};
pub use electric_string::{
    ElectricModel, ElectricStringParams, ElectricStringVoice, PickupPos, PickupType,
    MODEL_NAMES as ELECTRIC_STRING_MODELS,
};
pub use expr::{articulation_cents, articulation_moves_pitch, NoteShape, PitchCurve, VibratoSpec};
pub use fm::{FmParams, FmVoice};
pub use fm4::{Fm4Op, Fm4Params, Fm4Voice};
pub use granular::{GrainWindow, GranularParams, GranularVoice};
pub use multi::{
    LiveCc, MultiSamplerParams, MultiVoice, Zone, ZoneCc, ZoneEnv, ZoneMod, ZonePlay, CC_POINTS,
    LIVE_CCS, MAX_LAYERS,
};
pub use params::{
    articulations_for, bake_granular, bake_instrument, bake_sampler, bake_sf2, instrument_catalog,
    instrument_params, parse_key_adjust, sampler_orig_bpm, ArticulationInfo, InstrumentInfo,
    KeyAdjust,
};
pub use pedal_drive::{PedalDriveParams, PedalDriveState, PedalModel, PEDAL_MODEL_NAMES};
pub use pluck::PluckParams;
pub use sampler::{detect_slices, hermite, Mips, SampleData, SamplerParams, SamplerVoice};
pub use studio_mic::{
    MicKind, Miking, Polar, RoomKind, SourcePoint, StudioMicParams, StudioMicSetup, StudioMicStage,
    StudioMicState, MAX_SOURCES,
};
pub use subtractive::{NoiseColor, SubtractiveParams, Waveform};
pub use tube_amp::{
    CabMic, SpeakerCab, TubeAmpModel, TubeAmpParams, TubeAmpState, AMP_MODEL_NAMES, CAB_NAMES,
    MIC_NAMES,
};
pub use voice::{InstrumentKind, InstrumentParams, Rendered, VoiceState};
pub use wave::Wave;
pub use wavetable::{
    builtin_cycle, cycles_from_audio, UserTable, UserTableRef, WavetableParams, WavetableVoice,
    MAX_USER_FRAMES, TABLE_NAMES, WARP_NAMES,
};

/// device 未設定トラックに使う既定の楽器名。
pub const DEFAULT_INSTRUMENT: &str = "subtractive";
