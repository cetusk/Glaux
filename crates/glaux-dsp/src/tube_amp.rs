//! 実機級の多段真空管アンプ＆非線形スピーカーキャビネット `tube_amp`。
//!
//! 信号は次の順に通る(すべてオーディオスレッドでヒープ確保ゼロ):
//!
//! 1. **入力段＆タイトフィルタ**: 歪み前に低域を締めるハイパス(`tight`)と入力ゲイン
//! 2. **4 倍オーバーサンプリング多段 12AX7 真空管プリアンプ**(2〜4 段、`Halfband` 2 段カスケード):
//!    各段で WDF カップリングハイパス(定理 13.2)・グリッド電流による動的バイアスシフト(定理 13.1)・
//!    非対称三極管プレート飽和・段間ミラー容量ローパスを通す
//! 3. **パッシブ FMV 3 バンドトーンスタック**(`bass` / `mid` / `treble`、定理 13.3):
//!    アンプ種別ごとの中域スクープと相互干渉を TPT SVF ネットワークで再現
//! 4. **パワー管プッシュプル＆電源サグ**(`master` / `presence` / `sag`、定理 13.4):
//!    大音量リフで B+ 電圧が沈み込むコンプ感と、出力トランス低域飽和・負帰還(NFB)プレゼンス
//! 5. **非線形スピーカーキャビネット＆マイク位置**(`cab` / `mic_type` / `mic_pos`、定理 13.5):
//!    コーン変位飽和・箱共振・高域 4 次ロールオフ・センター〜エッジの位置変化・SM57/R121 マイク色付け
//! 6. **スタジオ部屋録り**(`room` / `room_mic`): 既存の [`StudioMicState`] を共有バッファ経由で直結
//!
//! 式の性質は `proofs/GlauxTheory/TubeAmp.lean` の定理 13.1〜13.5 に対応する。

use crate::effects::{SvfCoeffs, SvfState};
use crate::modfx::{choice, e, f, get};
use crate::oversample::Halfband;
use crate::studio_mic::{
    MicKind, Miking, Polar, RoomKind, StudioMicParams, StudioMicSetup, StudioMicState,
};
use glaux_core::{ParamMap, ParamSpec};
use std::f32::consts::TAU;

pub const AMP_MODEL_NAMES: [&str; 5] = [
    "clean_twin",
    "chime_ac",
    "brit_plexi",
    "modern_highgain",
    "bass_svt",
];

pub const CAB_NAMES: [&str; 7] = [
    "auto",
    "open_2x12",
    "alnico_2x12",
    "greenback_4x12",
    "v30_4x12",
    "bass_8x10",
    "bypass",
];

pub const MIC_NAMES: [&str; 4] = ["blend_57_121", "sm57", "r121", "u87"];

pub static TUBE_AMP_SPECS: &[ParamSpec] = &[
    e(
        "amp_model",
        "アンプ機種",
        &AMP_MODEL_NAMES,
        "brit_plexi",
        "真空管アンプの設計。clean_twin は透き通るアメリカン・クリーン(6L6)、chime_ac は華やかに煌めくクラス A(EL84)、brit_plexi は粘る中域のブリティッシュ・クランチ〜ロック(EL34)、modern_highgain は 4 段 12AX7 のタイトなハイゲイン・メタル(6L6)、bass_svt は図太く押し出すベースアンプ(6550)。",
    ),
    f(
        "gain",
        "ゲイン",
        None,
        0.0,
        1.0,
        0.55,
        "プリアンプ真空管の歪み量。0.1〜0.3 でクリーン〜エッジ、0.4〜0.65 でクランチ〜ハードロック、0.75 以上で飽和したハイゲインリード。",
    ),
    f(
        "tight",
        "タイト",
        None,
        0.0,
        1.0,
        0.25,
        "歪みの手前で余分な超低域を締める量。ハイゲインのパームミュート刻みがボワつくときに 0.4〜0.7 へ上げると輪郭が鋭く抜ける。",
    ),
    f(
        "bass",
        "低域",
        None,
        0.0,
        1.0,
        0.55,
        "パッシブ FMV トーンスタックの低域。0.5 が基準。",
    ),
    f(
        "mid",
        "中域",
        None,
        0.0,
        1.0,
        0.55,
        "パッシブ FMV トーンスタックの中域。下げるとドンシャリ(スクープ)、上げるとバンド内で前に抜ける押し出し。",
    ),
    f(
        "treble",
        "高域",
        None,
        0.0,
        1.0,
        0.6,
        "パッシブ FMV トーンスタックの高域。ピッキングの鋭さと倍音のきらめき。",
    ),
    f(
        "presence",
        "プレゼンス",
        None,
        0.0,
        1.0,
        0.5,
        "パワー段の負帰還(NFB)による超高域の押し出し。歪みのエッジと抜け感を決める。",
    ),
    f(
        "master",
        "マスター",
        None,
        0.05,
        1.0,
        0.55,
        "パワー管のドライブ量。上げるとパワー管と出力トランスが太く飽和し、粘りとコンプ感が増す(音量は自動で整える)。",
    ),
    f(
        "sag",
        "電源サグ",
        None,
        0.0,
        1.0,
        0.35,
        "大音量リフで電源電圧(B+)が一瞬沈み込んで戻る粘り。0 でタイトなダイオード整流、0.4〜0.8 で弾力のある真空管整流のブルース〜ロック感。",
    ),
    e(
        "cab",
        "キャビネット",
        &CAB_NAMES,
        "auto",
        "スピーカーキャビネット。auto はアンプに合った箱。open_2x12(開放感)、alnico_2x12(煌びやか)、greenback_4x12(中域の粘り)、v30_4x12(前に抜けるメタル定番)、bass_8x10(ベース冷蔵庫キャビ)、bypass(外部 IR 用にキャビ無し)。",
    ),
    e(
        "mic_type",
        "キャビマイク",
        &MIC_NAMES,
        "blend_57_121",
        "スピーカー前のマイク。blend_57_121 は定番の SM57 + R121 ブレンド、sm57 は中高域の鋭い抜け、r121 は太く甘いリボン、u87 は広いレンジのコンデンサー。",
    ),
    f(
        "mic_pos",
        "マイク位置",
        None,
        0.0,
        1.0,
        0.3,
        "スピーカー中央(キャップ)から外縁(エッジ)までの位置。0 に近いほど鋭く明るく、1 に近づくほど太く丸い音になる。",
    ),
    e(
        "room",
        "スタジオ部屋",
        &["dry_close", "dead_booth", "wood_room", "drum_room"],
        "dead_booth",
        "キャビネットを鳴らすスタジオの部屋。dry_close は完全ドライ、dead_booth は締まったギターブース、wood_room は自然な木の空気、drum_room は広いライブ感。",
    ),
    f(
        "room_mic",
        "部屋の響き",
        None,
        0.0,
        1.0,
        0.14,
        "キャビネットの空気感・ルームマイクの混ぜ量。0 で完全近接、0.1〜0.25 で自然な立体感。",
    ),
    f(
        "output_db",
        "出力音量",
        Some("dB"),
        -24.0,
        12.0,
        0.0,
        "最終出力レベル。",
    ),
    f(
        "mix",
        "ミックス",
        None,
        0.0,
        1.0,
        1.0,
        "原音とアンプ音の割合。通常は 1.0。",
    ),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "tube_amp",
        description: "実機級の多段真空管アンプ＆非線形スピーカーキャビネット(4 倍オーバーサンプリング + WDF 結合 + グリッドバイアスシフト + FMV トーンスタック + パワーサグ + SM57/R121 ＆スタジオ部屋録り)。\
            electric_string のエレキギター / ベース DI や録音ギターに挿して、クリーン・チャイム・ブリティッシュクランチ・タイトなハイゲインメタル・ベースアンプまで本格再現する。",
        params: TUBE_AMP_SPECS,
        articulations: &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TubeAmpModel {
    CleanTwin,
    ChimeAc,
    BritPlexi,
    ModernHighgain,
    BassSvt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeakerCab {
    Open2x12,
    Alnico2x12,
    Greenback4x12,
    V30_4x12,
    Bass8x10,
    Bypass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CabMic {
    Blend57121,
    Sm57,
    R121,
    U87,
}

impl TubeAmpModel {
    pub fn parse(s: &str) -> Self {
        match s {
            "clean_twin" => TubeAmpModel::CleanTwin,
            "chime_ac" => TubeAmpModel::ChimeAc,
            "modern_highgain" => TubeAmpModel::ModernHighgain,
            "bass_svt" => TubeAmpModel::BassSvt,
            _ => TubeAmpModel::BritPlexi,
        }
    }

    fn default_cab(self) -> SpeakerCab {
        match self {
            TubeAmpModel::CleanTwin => SpeakerCab::Open2x12,
            TubeAmpModel::ChimeAc => SpeakerCab::Alnico2x12,
            TubeAmpModel::BritPlexi => SpeakerCab::Greenback4x12,
            TubeAmpModel::ModernHighgain => SpeakerCab::V30_4x12,
            TubeAmpModel::BassSvt => SpeakerCab::Bass8x10,
        }
    }
}

impl SpeakerCab {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "open_2x12" => Some(SpeakerCab::Open2x12),
            "alnico_2x12" => Some(SpeakerCab::Alnico2x12),
            "greenback_4x12" => Some(SpeakerCab::Greenback4x12),
            "v30_4x12" => Some(SpeakerCab::V30_4x12),
            "bass_8x10" => Some(SpeakerCab::Bass8x10),
            "bypass" => Some(SpeakerCab::Bypass),
            _ => None,
        }
    }
}

impl CabMic {
    fn parse(s: &str) -> Self {
        match s {
            "sm57" => CabMic::Sm57,
            "r121" => CabMic::R121,
            "u87" => CabMic::U87,
            _ => CabMic::Blend57121,
        }
    }
}

fn parse_room(s: &str) -> RoomKind {
    match s {
        "dry_close" => RoomKind::DryClose,
        "wood_room" => RoomKind::WoodRoom,
        "drum_room" => RoomKind::DrumRoom,
        _ => RoomKind::DeadBooth,
    }
}

/// アンプ機種ごとの回路設計定数
struct AmpCircuit {
    /// プリ管の段数 (2..=4)
    stages: usize,
    /// 各段の基準ゲイン (最小〜最大)
    stage_gain_min: [f32; 4],
    stage_gain_max: [f32; 4],
    /// 各段の非対称飽和係数 (k_pos, k_neg) — 定理 13.1
    k_pos: [f32; 4],
    k_neg: [f32; 4],
    /// グリッドバイアスシフトの効き具合
    bias_shift: [f32; 4],
    /// 段間カップリング HPF (Hz)
    inter_hp: [f32; 4],
    /// 段間ミラー容量 LPF (Hz)
    inter_lp: [f32; 4],
    /// FMV トーンスタック中心周波数 (bass, mid, treble)
    tone_hz: [f32; 3],
    /// FMV 中域スクープ基準 (dB)
    mid_scoop_db: f32,
    /// パワー管の基準ドライブ・サグ係数・出力補正
    power_drive: f32,
    sag_kappa: f32,
    trim: f32,
}

static TWIN: AmpCircuit = AmpCircuit {
    stages: 2,
    stage_gain_min: [0.88, 0.85, 1.0, 1.0],
    stage_gain_max: [4.2, 3.2, 1.0, 1.0],
    k_pos: [0.55, 0.65, 0.5, 0.5],
    k_neg: [0.85, 0.95, 0.5, 0.5],
    bias_shift: [0.18, 0.22, 0.0, 0.0],
    inter_hp: [42.0, 55.0, 40.0, 40.0],
    inter_lp: [11_000.0, 9500.0, 10_000.0, 10_000.0],
    tone_hz: [105.0, 460.0, 2600.0],
    mid_scoop_db: -5.5,
    power_drive: 1.5,
    sag_kappa: 0.45,
    trim: 1.55,
};

static AC30: AmpCircuit = AmpCircuit {
    stages: 3,
    stage_gain_min: [0.75, 0.72, 0.72, 1.0],
    stage_gain_max: [5.5, 4.4, 2.8, 1.0],
    k_pos: [0.65, 0.72, 0.78, 0.5],
    k_neg: [1.05, 1.15, 1.22, 0.5],
    bias_shift: [0.22, 0.26, 0.20, 0.0],
    inter_hp: [68.0, 92.0, 80.0, 40.0],
    inter_lp: [10_000.0, 8500.0, 8000.0, 10_000.0],
    tone_hz: [120.0, 880.0, 3100.0],
    mid_scoop_db: -2.0,
    power_drive: 2.1,
    sag_kappa: 0.75,
    trim: 0.86,
};

static PLEXI: AmpCircuit = AmpCircuit {
    stages: 3,
    stage_gain_min: [0.85, 0.80, 0.78, 1.0],
    stage_gain_max: [7.8, 6.2, 4.2, 1.0],
    k_pos: [0.75, 0.85, 0.95, 0.5],
    k_neg: [1.25, 1.55, 1.35, 0.5],
    bias_shift: [0.26, 0.34, 0.28, 0.0],
    inter_hp: [85.0, 125.0, 95.0, 40.0],
    inter_lp: [8800.0, 7400.0, 6800.0, 10_000.0],
    tone_hz: [115.0, 640.0, 2400.0],
    mid_scoop_db: -1.5,
    power_drive: 2.4,
    sag_kappa: 0.85,
    trim: 0.80,
};

static HIGHGAIN: AmpCircuit = AmpCircuit {
    stages: 4,
    stage_gain_min: [1.15, 1.05, 1.0, 0.85],
    stage_gain_max: [11.0, 9.5, 7.8, 4.5],
    k_pos: [0.85, 0.95, 1.15, 0.95],
    k_neg: [1.35, 1.85, 2.25, 1.45],
    bias_shift: [0.28, 0.38, 0.42, 0.25],
    inter_hp: [120.0, 165.0, 145.0, 95.0],
    inter_lp: [7800.0, 6500.0, 5800.0, 6200.0],
    tone_hz: [110.0, 740.0, 2550.0],
    mid_scoop_db: -4.0,
    power_drive: 2.3,
    sag_kappa: 0.55,
    trim: 0.72,
};

static SVT: AmpCircuit = AmpCircuit {
    stages: 2,
    stage_gain_min: [0.75, 0.72, 1.0, 1.0],
    stage_gain_max: [5.4, 4.0, 1.0, 1.0],
    k_pos: [0.68, 0.76, 0.5, 0.5],
    k_neg: [0.92, 1.08, 0.5, 0.5],
    bias_shift: [0.20, 0.24, 0.0, 0.0],
    inter_hp: [28.0, 34.0, 30.0, 30.0],
    inter_lp: [6800.0, 5600.0, 6000.0, 6000.0],
    tone_hz: [78.0, 440.0, 1950.0],
    mid_scoop_db: -1.0,
    power_drive: 2.0,
    sag_kappa: 0.65,
    trim: 0.95,
};

impl TubeAmpModel {
    fn circuit(self) -> &'static AmpCircuit {
        match self {
            TubeAmpModel::CleanTwin => &TWIN,
            TubeAmpModel::ChimeAc => &AC30,
            TubeAmpModel::BritPlexi => &PLEXI,
            TubeAmpModel::ModernHighgain => &HIGHGAIN,
            TubeAmpModel::BassSvt => &SVT,
        }
    }
}

/// 焼き込まれた真空管アンプのパラメータ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TubeAmpParams {
    pub model: TubeAmpModel,
    pub gain: f32,
    pub tight: f32,
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
    pub presence: f32,
    pub master: f32,
    pub sag: f32,
    pub cab: Option<SpeakerCab>,
    pub mic_type: CabMic,
    pub mic_pos: f32,
    pub room: RoomKind,
    pub room_mic: f32,
    pub output_gain: f32,
    pub mix: f32,
    pub sample_rate: f32,
    /// 事前計算したトーン・キャビ・マイクフィルタ係数
    pub input_hp: SvfCoeffs,
    pub tone_bass: SvfCoeffs,
    pub tone_mid: SvfCoeffs,
    pub tone_treble: SvfCoeffs,
    pub presence_shelf: SvfCoeffs,
    pub cab_hp: SvfCoeffs,
    pub cab_res: SvfCoeffs,
    pub cab_mid: SvfCoeffs,
    pub cab_bite: SvfCoeffs,
    pub cab_lp1: SvfCoeffs,
    pub cab_lp2: SvfCoeffs,
    pub mic_eq: SvfCoeffs,
    pub studio: StudioMicParams,
    /// 4 倍レート処理用の事前焼き込み係数(オーディオスレッドでの exp/powf をゼロにしつつサイズ最小化)
    stage_drive: [f32; 4],
    stage_hp_a: [f32; 4],
    stage_lp_a: [f32; 4],
    bias_atk: f32,
    bias_rel: f32,
    sag_atk: f32,
    sag_rel: f32,
    pwr_dc_r: f32,
    master_drive: f32,
    sag_kappa: f32,
    comp: f32,
    fmv_gate: f32,
    cone_c: f32,
}

impl TubeAmpParams {
    pub fn from_map(map: &ParamMap, sample_rate: f32) -> Self {
        let s = TUBE_AMP_SPECS;
        let mut p = TubeAmpParams {
            model: TubeAmpModel::parse(choice(map, s, "amp_model")),
            gain: get(map, s, "gain").clamp(0.0, 1.0),
            tight: get(map, s, "tight").clamp(0.0, 1.0),
            bass: get(map, s, "bass").clamp(0.0, 1.0),
            mid: get(map, s, "mid").clamp(0.0, 1.0),
            treble: get(map, s, "treble").clamp(0.0, 1.0),
            presence: get(map, s, "presence").clamp(0.0, 1.0),
            master: get(map, s, "master").clamp(0.05, 1.0),
            sag: get(map, s, "sag").clamp(0.0, 1.0),
            cab: SpeakerCab::parse(choice(map, s, "cab")),
            mic_type: CabMic::parse(choice(map, s, "mic_type")),
            mic_pos: get(map, s, "mic_pos").clamp(0.0, 1.0),
            room: parse_room(choice(map, s, "room")),
            room_mic: get(map, s, "room_mic").clamp(0.0, 1.0),
            output_gain: 10.0_f32.powf(get(map, s, "output_db").clamp(-24.0, 12.0) / 20.0),
            mix: get(map, s, "mix").clamp(0.0, 1.0),
            sample_rate: sample_rate.max(8000.0),
            input_hp: SvfCoeffs::identity(),
            tone_bass: SvfCoeffs::identity(),
            tone_mid: SvfCoeffs::identity(),
            tone_treble: SvfCoeffs::identity(),
            presence_shelf: SvfCoeffs::identity(),
            cab_hp: SvfCoeffs::identity(),
            cab_res: SvfCoeffs::identity(),
            cab_mid: SvfCoeffs::identity(),
            cab_bite: SvfCoeffs::identity(),
            cab_lp1: SvfCoeffs::identity(),
            cab_lp2: SvfCoeffs::identity(),
            mic_eq: SvfCoeffs::identity(),
            studio: StudioMicParams::new(
                StudioMicSetup {
                    room: RoomKind::DeadBooth,
                    miking: Miking::MonoClose,
                    mic: MicKind::Dynamic,
                    polar: Polar::Cardioid,
                    distance_m: 0.22,
                    angle_deg: 0.0,
                    room_mic: 0.14,
                    width: 1.0,
                    preamp: 0.08,
                    mix: 1.0,
                },
                sample_rate,
            ),
            stage_drive: [1.0; 4],
            stage_hp_a: [0.99; 4],
            stage_lp_a: [0.5; 4],
            bias_atk: 0.01,
            bias_rel: 0.001,
            sag_atk: 0.0,
            sag_rel: 0.0,
            pwr_dc_r: 0.999,
            master_drive: 1.0,
            sag_kappa: 0.0,
            comp: 1.0,
            fmv_gate: 1.0,
            cone_c: 0.35,
        };
        p.refresh();
        p
    }

    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let v = if v.is_finite() { v } else { 0.0 };
        self.sample_rate = sample_rate.max(8000.0);
        match name {
            "gain" => self.gain = v.clamp(0.0, 1.0),
            "tight" => self.tight = v.clamp(0.0, 1.0),
            "bass" => self.bass = v.clamp(0.0, 1.0),
            "mid" => self.mid = v.clamp(0.0, 1.0),
            "treble" => self.treble = v.clamp(0.0, 1.0),
            "presence" => self.presence = v.clamp(0.0, 1.0),
            "master" => self.master = v.clamp(0.05, 1.0),
            "sag" => self.sag = v.clamp(0.0, 1.0),
            "mic_pos" => self.mic_pos = v.clamp(0.0, 1.0),
            "room_mic" => self.room_mic = v.clamp(0.0, 1.0),
            "output_db" => self.output_gain = 10.0_f32.powf(v.clamp(-24.0, 12.0) / 20.0),
            "mix" => self.mix = v.clamp(0.0, 1.0),
            _ => return false,
        }
        self.refresh();
        true
    }

    pub fn resolved_cab(&self) -> SpeakerCab {
        self.cab.unwrap_or_else(|| self.model.default_cab())
    }

    /// 共有遅延バッファに要る長さ(部屋録り用)
    pub fn buf_len(&self) -> usize {
        self.studio.buf_len()
    }

    fn refresh(&mut self) {
        let sr = self.sample_rate;
        let c = self.model.circuit();
        let is_bass = self.model == TubeAmpModel::BassSvt;

        // 1. 入力タイト HPF
        let hp_base = if is_bass { 28.0 } else { 52.0 };
        let hp_span = if is_bass { 65.0 } else { 220.0 };
        self.input_hp = SvfCoeffs::high_pass(sr, hp_base + hp_span * self.tight * self.tight);

        // 2. パッシブ FMV 3 バンドトーンスタック(相互干渉 + 減衰基準、定理 13.3)
        let bass_db = -10.0 + 18.0 * self.bass;
        let mid_db = c.mid_scoop_db - 6.0 + 13.0 * self.mid - 2.2 * (self.bass + self.treble - 1.0);
        let treble_db = -11.0 + 19.0 * self.treble;
        self.tone_bass = SvfCoeffs::low_shelf(sr, c.tone_hz[0], bass_db);
        self.tone_mid = SvfCoeffs::bell(sr, c.tone_hz[1], 0.95, mid_db);
        self.tone_treble = SvfCoeffs::high_shelf(sr, c.tone_hz[2], treble_db);
        self.presence_shelf = SvfCoeffs::high_shelf(
            sr,
            if is_bass { 2200.0 } else { 3300.0 },
            (self.presence - 0.5) * 10.0,
        );

        // 3. スピーカーキャビネット物理カーブ(定理 13.5)
        let cab = self.resolved_cab();
        let (hp_hz, res_hz, res_db, mid_hz, mid_db, bite_hz, bite_db, lp_hz) = match cab {
            SpeakerCab::Open2x12 => (76.0, 108.0, 2.8, 480.0, -2.5, 2900.0, 2.6, 5600.0),
            SpeakerCab::Alnico2x12 => (82.0, 118.0, 2.4, 560.0, -1.5, 3150.0, 4.2, 5800.0),
            SpeakerCab::Greenback4x12 => (72.0, 104.0, 4.2, 420.0, -2.0, 1950.0, 3.6, 4850.0),
            SpeakerCab::V30_4x12 => (68.0, 96.0, 4.6, 430.0, -3.8, 2550.0, 4.8, 5100.0),
            SpeakerCab::Bass8x10 => (42.0, 74.0, 4.5, 380.0, -1.8, 1450.0, 2.4, 3400.0),
            SpeakerCab::Bypass => (20.0, 100.0, 0.0, 500.0, 0.0, 2000.0, 0.0, 18_000.0),
        };
        // マイク位置: センター(0) = 明るく鋭い、エッジ(1) = 太く丸い
        let pos_lp = (lp_hz * (1.16 - 0.42 * self.mic_pos)).clamp(1600.0, 0.43 * sr);
        let pos_bite = bite_db * (1.15 - 0.55 * self.mic_pos);
        self.cab_hp = SvfCoeffs::high_pass(sr, hp_hz);
        self.cab_res = SvfCoeffs::bell(sr, res_hz, 2.2, res_db);
        self.cab_mid = SvfCoeffs::bell(sr, mid_hz, 1.3, mid_db);
        self.cab_bite = SvfCoeffs::bell(sr, bite_hz, 1.5, pos_bite);
        self.cab_lp1 = SvfCoeffs::low_pass_q(sr, pos_lp, 0.78);
        self.cab_lp2 = SvfCoeffs::low_pass_q(sr, (pos_lp * 1.12).min(0.44 * sr), 0.72);

        // 4. キャビネット前マイク(SM57 / R121 / ブレンド / U87)の色付け
        self.mic_eq = match self.mic_type {
            CabMic::Sm57 => SvfCoeffs::bell(sr, 3600.0, 1.4, 3.8),
            CabMic::R121 => SvfCoeffs::high_shelf(sr, 2400.0, -3.5),
            CabMic::Blend57121 => SvfCoeffs::bell(sr, 2800.0, 1.1, 1.6),
            CabMic::U87 => SvfCoeffs::high_shelf(sr, 4200.0, 1.8),
        };

        // 5. スタジオ部屋録り(StudioMicState 直結)
        let mic_kind = match self.mic_type {
            CabMic::Sm57 | CabMic::Blend57121 => MicKind::Dynamic,
            CabMic::R121 => MicKind::Ribbon,
            CabMic::U87 => MicKind::Condenser,
        };
        let angle_deg = self.mic_pos * 28.0;
        self.studio = StudioMicParams::new(
            StudioMicSetup {
                room: self.room,
                miking: if self.room == RoomKind::DryClose {
                    Miking::MonoClose
                } else {
                    Miking::Xy
                },
                mic: mic_kind,
                polar: Polar::Cardioid,
                distance_m: 0.16 + 0.18 * self.mic_pos,
                angle_deg,
                room_mic: if self.room == RoomKind::DryClose {
                    0.0
                } else {
                    self.room_mic
                },
                width: 1.0,
                preamp: 0.08,
                mix: 1.0,
            },
            sr,
        );

        // 5. 4 倍オーバーサンプリング各段の係数を事前焼き込み(ブロックごとの exp/powf を廃止)
        let os_sr = sr * 4.0;
        self.bias_atk = 1.0 - (-1.0 / (0.0025 * os_sr)).exp();
        self.bias_rel = 1.0 - (-1.0 / (0.045 * os_sr)).exp();
        let g_curve = self.gain.powf(1.25);
        for k in 0..4 {
            self.stage_drive[k] =
                c.stage_gain_min[k] + (c.stage_gain_max[k] - c.stage_gain_min[k]) * g_curve;
            self.stage_hp_a[k] = (-TAU * c.inter_hp[k] / os_sr).exp().clamp(0.5, 0.9999);
            self.stage_lp_a[k] = (1.0 - (-TAU * c.inter_lp[k] / os_sr).exp()).clamp(0.01, 1.0);
        }
        self.sag_atk = 1.0 - (-1.0 / (0.008 * os_sr)).exp();
        self.sag_rel = 1.0 - (-1.0 / (0.110 * os_sr)).exp();
        self.pwr_dc_r = (-TAU * 18.0 / os_sr).exp();
        self.master_drive = c.power_drive * (0.25 + 1.55 * self.master);
        self.sag_kappa = c.sag_kappa * self.sag * 1.4;
        self.comp = c.trim / (0.55 + 0.65 * g_curve + 0.55 * self.master);
        let fmv_floor = (0.35 * self.bass + 0.30 * self.mid + 0.35 * self.treble).clamp(0.0, 1.0);
        self.fmv_gate = if fmv_floor < 0.05 {
            fmv_floor / 0.05
        } else {
            1.0
        };
        self.cone_c = if is_bass { 0.22 } else { 0.35 };
    }
}

/// 三極管 1 段の状態(WDF 結合コンデンサ HPF・グリッドバイアスシフト・ミラー容量 LPF)
#[derive(Clone, Copy, Debug, Default)]
struct TriodeStage {
    /// WDF カップリングコンデンサ状態(定理 13.2 の 1 ポートリアクタンス)
    hp_x1: f32,
    hp_y1: f32,
    /// グリッド電流バイアスシフト包絡(定理 13.1)
    bias: f32,
    /// ミラー容量 1 次 LPF 状態
    lp_y: f32,
}

/// 1 チャンネル分の真空管アンプ状態(4 倍オーバーサンプリング = Halfband × 2 段)
#[derive(Clone, Copy, Debug, Default)]
struct AmpChan {
    in_hp: SvfState,
    os1: Halfband,
    os2: [Halfband; 2],
    stages: [TriodeStage; 4],
    /// トーンスタック + プレゼンス
    tb: SvfState,
    tm: SvfState,
    tt: SvfState,
    pres: SvfState,
    /// パワー管電源サグ包絡(定理 13.4) & トランス DC 除去
    sag_env: f32,
    pwr_dc_x: f32,
    pwr_dc_y: f32,
    /// キャビネット & マイクフィルタ群(定理 13.5)
    cab_hp: SvfState,
    cab_res: SvfState,
    cab_mid: SvfState,
    cab_bite: SvfState,
    cab_lp1: SvfState,
    cab_lp2: SvfState,
    mic_eq: SvfState,
}

/// `tube_amp` エフェクトの実行状態(ヒープ確保ゼロでブロック処理)
#[derive(Clone, Debug, Default)]
pub struct TubeAmpState {
    ch: [AmpChan; 2],
    studio: StudioMicState,
}

impl TubeAmpState {
    #[inline]
    fn process_chan_block<const STAGES: usize>(
        ch: &mut AmpChan,
        p: &TubeAmpParams,
        bypass_cab: bool,
        samples: &mut [f32],
    ) {
        ch.in_hp.settle(&p.input_hp);
        ch.tb.settle(&p.tone_bass);
        ch.tm.settle(&p.tone_mid);
        ch.tt.settle(&p.tone_treble);
        ch.pres.settle(&p.presence_shelf);
        if !bypass_cab {
            ch.cab_hp.settle(&p.cab_hp);
            ch.cab_res.settle(&p.cab_res);
            ch.cab_mid.settle(&p.cab_mid);
            ch.cab_bite.settle(&p.cab_bite);
            ch.cab_lp1.settle(&p.cab_lp1);
            ch.cab_lp2.settle(&p.cab_lp2);
            ch.mic_eq.settle(&p.mic_eq);
        }

        let circ = p.model.circuit();
        let stage_drive = p.stage_drive;
        let stage_hp_a = p.stage_hp_a;
        let stage_lp_a = p.stage_lp_a;
        let k_pos = circ.k_pos;
        let k_neg = circ.k_neg;
        let bias_shift = circ.bias_shift;
        let bias_atk = p.bias_atk;
        let bias_rel = p.bias_rel;
        let sag_atk = p.sag_atk;
        let sag_rel = p.sag_rel;
        let pwr_dc_r = p.pwr_dc_r;
        let master_drive = p.master_drive;
        let sag_kappa = p.sag_kappa;
        let fmv_gate = p.fmv_gate;
        let cone_c = p.cone_c;
        let out_scale = p.comp * p.output_gain;

        // 64 サンプル単位のスタックバッファ(ヒープ確保ゼロ)で 4 倍レート処理を段別パイプライン化:
        // 各三極管段の状態 4 変数をレジスタに載せたまま連続処理し、レジスタ退避と除算ストールを激減させる
        const CHUNK: usize = 64;
        let mut buf4 = [0.0f32; CHUNK * 4];
        for chunk in samples.chunks_mut(CHUNK) {
            let len = chunk.len();
            let len4 = len * 4;

            // Pass 1: 入力 HPF + 4 倍アップサンプリング
            for (i, &x_in) in chunk.iter().enumerate() {
                let x = if x_in.is_finite() {
                    x_in.clamp(-16.0, 16.0)
                } else {
                    0.0
                };
                let pre = ch.in_hp.step_settled(x);
                let (u0, u1) = ch.os1.up(pre);
                let (a0, a1) = ch.os2[0].up(u0);
                let (b0, b1) = ch.os2[1].up(u1);
                let o = i * 4;
                buf4[o] = a0;
                buf4[o + 1] = a1;
                buf4[o + 2] = b0;
                buf4[o + 3] = b1;
            }

            // Pass 2: 三極管各段を段ごとに連続処理(1 段ずつレジスタ常駐、出力は 1 サンプル単位と完全同一)
            for k in 0..STAGES {
                let mut hp_x1 = ch.stages[k].hp_x1;
                let mut hp_y1 = ch.stages[k].hp_y1;
                let mut bias = ch.stages[k].bias;
                let mut lp_y = ch.stages[k].lp_y;
                let drive = stage_drive[k];
                let kp = k_pos[k];
                let kn = k_neg[k];
                let b_amt = bias_shift[k];
                let hp_a = stage_hp_a[k];
                let lp_a = stage_lp_a[k];
                for s in &mut buf4[..len4] {
                    let x = *s;
                    let hp = hp_a * (hp_y1 + x - hp_x1);
                    hp_x1 = x;
                    hp_y1 = hp;
                    let driven = hp * drive;
                    let grid_in = (driven - 0.35).max(0.0);
                    let coef = if grid_in > bias { bias_atk } else { bias_rel };
                    bias += coef * (grid_in - bias);
                    let shifted = driven - b_amt * bias;
                    let kk = if shifted >= 0.0 { kp } else { kn };
                    let plate = shifted / (1.0 + kk * shifted.abs());
                    lp_y += lp_a * (plate - lp_y);
                    *s = lp_y;
                }
                ch.stages[k].hp_x1 = hp_x1;
                ch.stages[k].hp_y1 = hp_y1;
                ch.stages[k].bias = bias;
                ch.stages[k].lp_y = lp_y;
            }

            // Pass 3: パワー管プッシュプル飽和 + 電源サグ(定理 13.4) + トランス DC 除去
            {
                let mut sag_env = ch.sag_env;
                let mut pwr_dc_x = ch.pwr_dc_x;
                let mut pwr_dc_y = ch.pwr_dc_y;
                for s in &mut buf4[..len4] {
                    let pwr_in = *s * master_drive;
                    let draw = pwr_in.abs();
                    let sc = if draw > sag_env { sag_atk } else { sag_rel };
                    sag_env += sc * (draw - sag_env);
                    let denom = 1.0 + sag_kappa * sag_env;
                    let scaled = pwr_in * denom.min(4.0);
                    let pwr = scaled / (denom * (1.0 + 0.85 * scaled.abs()));
                    let out = pwr_dc_r * (pwr_dc_y + pwr - pwr_dc_x);
                    pwr_dc_x = pwr;
                    pwr_dc_y = out;
                    *s = out;
                }
                ch.sag_env = sag_env;
                ch.pwr_dc_x = pwr_dc_x;
                ch.pwr_dc_y = pwr_dc_y;
            }

            // Pass 4: 4 倍ダウンサンプリング + FMV トーンスタック + キャビネット/マイクフィルタ
            for (i, slot) in chunk.iter_mut().enumerate() {
                let o = i * 4;
                let y0 = ch.os2[0].down(buf4[o], buf4[o + 1]);
                let y1 = ch.os2[1].down(buf4[o + 2], buf4[o + 3]);
                let mut y = ch.os1.down(y0, y1);

                y = ch.tb.step_settled(y);
                y = ch.tm.step_settled(y);
                y = ch.tt.step_settled(y);
                y = ch.pres.step_settled(y) * fmv_gate;

                if !bypass_cab {
                    y /= 1.0 + cone_c * y.abs();
                    y = ch.cab_hp.step_settled(y);
                    y = ch.cab_res.step_settled(y);
                    y = ch.cab_mid.step_settled(y);
                    y = ch.cab_bite.step_settled(y);
                    y = ch.cab_lp1.step_settled(y);
                    y = ch.cab_lp2.step_settled(y);
                    y = ch.mic_eq.step_settled(y);
                }
                *slot = y * out_scale;
            }
        }

        // ブロック末尾でデノーマルをゼロ化(無音減衰時の CPU スパイク防止)
        ch.in_hp.flush_denorm();
        ch.tb.flush_denorm();
        ch.tm.flush_denorm();
        ch.tt.flush_denorm();
        ch.pres.flush_denorm();
        if !bypass_cab {
            ch.cab_hp.flush_denorm();
            ch.cab_res.flush_denorm();
            ch.cab_mid.flush_denorm();
            ch.cab_bite.flush_denorm();
            ch.cab_lp1.flush_denorm();
            ch.cab_lp2.flush_denorm();
            ch.mic_eq.flush_denorm();
        }
        if ch.sag_env < 1e-24 {
            ch.sag_env = 0.0;
        }
        if ch.pwr_dc_y.abs() < 1e-24 {
            ch.pwr_dc_y = 0.0;
        }
        for st in &mut ch.stages[..STAGES] {
            if st.hp_y1.abs() < 1e-24 {
                st.hp_y1 = 0.0;
            }
            if st.bias < 1e-24 {
                st.bias = 0.0;
            }
            if st.lp_y.abs() < 1e-24 {
                st.lp_y = 0.0;
            }
        }
    }

    pub fn process_block(
        &mut self,
        p: &TubeAmpParams,
        buf: &mut [f32],
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let stages = p.model.circuit().stages;
        let bypass_cab = p.resolved_cab() == SpeakerCab::Bypass;
        let n = l.len().min(r.len());
        let is_stereo = l[..n]
            .iter()
            .zip(&r[..n])
            .any(|(&a, &b)| (a - b).abs() > 1e-6);

        let run_ch = |ch: &mut AmpChan, slice: &mut [f32]| match stages {
            2 => Self::process_chan_block::<2>(ch, p, bypass_cab, slice),
            3 => Self::process_chan_block::<3>(ch, p, bypass_cab, slice),
            _ => Self::process_chan_block::<4>(ch, p, bypass_cab, slice),
        };

        if is_stereo {
            run_ch(&mut self.ch[0], &mut l[..n]);
            run_ch(&mut self.ch[1], &mut r[..n]);
        } else {
            run_ch(&mut self.ch[0], &mut l[..n]);
            r[..n].copy_from_slice(&l[..n]);
        }

        // キャビネットのスタジオ部屋録り(dry_close かつ room_mic=0 ならスキップして超軽量)
        if !bypass_cab && p.room != RoomKind::DryClose && buf.len() >= p.buf_len() {
            self.studio
                .process_block(&p.studio, buf, &mut l[..n], &mut r[..n]);
        }
    }

    pub fn process_block_with_mix(
        &mut self,
        p: &TubeAmpParams,
        buf: &mut [f32],
        l: &mut [f32],
        r: &mut [f32],
    ) {
        if p.mix >= 0.999 {
            self.process_block(p, buf, l, r);
            return;
        }
        // スタック上の小チャンクで原音を退避(ヒープ確保ゼロ!)
        let mut dry_l = [0.0f32; 64];
        let mut dry_r = [0.0f32; 64];
        let n = l.len().min(r.len());
        let m = p.mix;
        let inv = 1.0 - m;
        let mut off = 0;
        while off < n {
            let len = (n - off).min(64);
            dry_l[..len].copy_from_slice(&l[off..off + len]);
            dry_r[..len].copy_from_slice(&r[off..off + len]);
            self.process_block(p, buf, &mut l[off..off + len], &mut r[off..off + len]);
            for k in 0..len {
                l[off + k] = inv * dry_l[k] + m * l[off + k];
                r[off + k] = inv * dry_r[k] + m * r[off + k];
            }
            off += len;
        }
    }

    pub fn process(&mut self, p: &TubeAmpParams, buf: &mut [f32], l: f32, r: f32) -> (f32, f32) {
        let mut lb = [l];
        let mut rb = [r];
        self.process_block_with_mix(p, buf, &mut lb, &mut rb);
        (lb[0], rb[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::electric_string::{ElectricStringParams, ElectricStringVoice};
    use glaux_core::{Articulation, ParamValue};

    const SR: f32 = 48_000.0;

    fn amp_params(model: &str, overrides: &[(&str, ParamValue)]) -> TubeAmpParams {
        let mut map = ParamMap::new();
        map.insert("amp_model".into(), ParamValue::Enum(model.into()));
        for (k, v) in overrides {
            map.insert((*k).into(), v.clone());
        }
        TubeAmpParams::from_map(&map, SR)
    }

    fn run_amp(p: &TubeAmpParams, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut st = TubeAmpState::default();
        let mut buf = vec![0.0f32; p.buf_len()];
        let mut l = input.to_vec();
        let mut r = input.to_vec();
        st.process_block_with_mix(p, &mut buf, &mut l, &mut r);
        (l, r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn all_five_amp_models_stay_bounded_and_audible() {
        let input: Vec<f32> = (0..12_000)
            .map(|i| 0.35 * (TAU * 110.0 * i as f32 / SR).sin())
            .collect();
        for model in AMP_MODEL_NAMES {
            let p = amp_params(model, &[]);
            let (l, r) = run_amp(&p, &input);
            assert!(
                l.iter().all(|v| v.is_finite()) && r.iter().all(|v| v.is_finite()),
                "{model}"
            );
            let level = rms(&l[2000..]);
            assert!(level > 0.04 && level < 1.2, "{model}: rms={level}");
        }
    }

    #[test]
    fn higher_gain_adds_rich_harmonics_without_blowing_up() {
        let input: Vec<f32> = (0..16_384)
            .map(|i| 0.28 * (TAU * 220.0 * i as f32 / SR).sin())
            .collect();
        let clean = amp_params(
            "brit_plexi",
            &[
                ("gain", ParamValue::Float(0.08)),
                ("cab", ParamValue::Enum("bypass".into())),
                ("room", ParamValue::Enum("dry_close".into())),
            ],
        );
        let dirty = amp_params(
            "brit_plexi",
            &[
                ("gain", ParamValue::Float(0.88)),
                ("cab", ParamValue::Enum("bypass".into())),
                ("room", ParamValue::Enum("dry_close".into())),
            ],
        );
        let (lc, _) = run_amp(&clean, &input);
        let (ld, _) = run_amp(&dirty, &input);
        // 2 倍音(440Hz)・3 倍音(660Hz)の基音に対する比を比べる
        let harm_ratio = |x: &[f32]| -> f32 {
            let seg = &x[4096..12288];
            let amp_at = |hz: f32| -> f32 {
                let w = TAU * hz / SR;
                let (mut re, mut im) = (0.0f32, 0.0f32);
                for (i, &s) in seg.iter().enumerate() {
                    let a = w * i as f32;
                    re += s * a.cos();
                    im -= s * a.sin();
                }
                (re * re + im * im).sqrt()
            };
            let f1 = amp_at(220.0).max(1e-9);
            (amp_at(440.0) + amp_at(660.0)) / f1
        };
        let rc = harm_ratio(&lc);
        let rd = harm_ratio(&ld);
        assert!(rd > rc * 2.5 && rd > 0.25, "dirty={rd} clean={rc}");
    }

    #[test]
    fn fmv_tonestack_zero_silences_output() {
        let input: Vec<f32> = (0..4096)
            .map(|i| 0.3 * (TAU * 220.0 * i as f32 / SR).sin())
            .collect();
        let p = amp_params(
            "clean_twin",
            &[
                ("bass", ParamValue::Float(0.0)),
                ("mid", ParamValue::Float(0.0)),
                ("treble", ParamValue::Float(0.0)),
                ("room", ParamValue::Enum("dry_close".into())),
            ],
        );
        let (l, _) = run_amp(&p, &input);
        assert!(
            rms(&l[1024..]) < 1e-4,
            "FMV 全閉で無音になるはず: {}",
            rms(&l[1024..])
        );
    }

    #[test]
    fn speaker_cab_tames_harsh_fizz_above_6khz() {
        let input: Vec<f32> = (0..8192)
            .map(|i| 0.25 * (TAU * 7500.0 * i as f32 / SR).sin())
            .collect();
        let with_cab = amp_params(
            "modern_highgain",
            &[
                ("gain", ParamValue::Float(0.75)),
                ("room", ParamValue::Enum("dry_close".into())),
            ],
        );
        let no_cab = amp_params(
            "modern_highgain",
            &[
                ("gain", ParamValue::Float(0.75)),
                ("cab", ParamValue::Enum("bypass".into())),
                ("room", ParamValue::Enum("dry_close".into())),
            ],
        );
        let (lc, _) = run_amp(&with_cab, &input);
        let (ln, _) = run_amp(&no_cab, &input);
        assert!(
            rms(&lc[2048..]) < rms(&ln[2048..]) * 0.25,
            "cab={} nocab={}",
            rms(&lc[2048..]),
            rms(&ln[2048..])
        );
    }

    #[test]
    fn electric_guitar_into_highgain_amp_sounds_clean_and_bounded() {
        let mut gmap = ParamMap::new();
        gmap.insert(
            "model".into(),
            ParamValue::Enum("les_paul_humbucker".into()),
        );
        let gp = ElectricStringParams::from_map(&gmap);
        let mut v = ElectricStringVoice::start(&gp, 110.0, 0.95, Articulation::PalmMute, SR, 1);
        let mut di = vec![0.0f32; 24_000];
        v.render_block(&gp, &mut di, false);
        let ap = amp_params(
            "modern_highgain",
            &[
                ("gain", ParamValue::Float(0.85)),
                ("tight", ParamValue::Float(0.55)),
                ("sag", ParamValue::Float(0.45)),
            ],
        );
        let (l, r) = run_amp(&ap, &di);
        assert!(l.iter().all(|v| v.is_finite()) && r.iter().all(|v| v.is_finite()));
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.1 && peak < 1.5, "peak={peak}");
    }

    #[test]
    #[ignore = "耳チェック用エレキギター/ベース + tube_amp 試聴WAVリール生成"]
    fn render_guitar_amp_demo_reels() {
        use std::io::Write;
        use std::path::PathBuf;

        let out_dir = PathBuf::from(
            std::env::var("GLAUX_DEMO_DIR").unwrap_or_else(|_| "target/track_o_demos".to_owned()),
        );
        std::fs::create_dir_all(&out_dir).unwrap();

        let write_wav = |path: &std::path::Path, l: &[f32], r: &[f32]| {
            let n = l.len().min(r.len());
            let data_bytes = (n * 4) as u32;
            let mut f = std::fs::File::create(path).unwrap();
            f.write_all(b"RIFF").unwrap();
            f.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
            f.write_all(b"WAVEfmt ").unwrap();
            f.write_all(&16u32.to_le_bytes()).unwrap();
            f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
            f.write_all(&2u16.to_le_bytes()).unwrap(); // stereo
            f.write_all(&(SR as u32).to_le_bytes()).unwrap();
            f.write_all(&(SR as u32 * 4).to_le_bytes()).unwrap();
            f.write_all(&4u16.to_le_bytes()).unwrap();
            f.write_all(&16u16.to_le_bytes()).unwrap();
            f.write_all(b"data").unwrap();
            f.write_all(&data_bytes.to_le_bytes()).unwrap();
            for i in 0..n {
                let sl = (l[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                let sr = (r[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                f.write_all(&sl.to_le_bytes()).unwrap();
                f.write_all(&sr.to_le_bytes()).unwrap();
            }
        };

        let midi_hz = |m: u8| 440.0 * 2.0f32.powf((m as f32 - 69.0) / 12.0);
        // (start_sec, dur_sec, midi, vel, art)
        type Ev = (f32, f32, u8, f32, Articulation);

        let render_reel = |filename: &str,
                           guitar_model: &str,
                           g_ov: &[(&str, ParamValue)],
                           amp_model: &str,
                           a_ov: &[(&str, ParamValue)],
                           events: &[Ev],
                           total_sec: f32| {
            let mut gmap = ParamMap::new();
            gmap.insert("model".into(), ParamValue::Enum(guitar_model.into()));
            for (k, v) in g_ov {
                gmap.insert((*k).into(), v.clone());
            }
            let gp = ElectricStringParams::from_map(&gmap);
            let total = (total_sec * SR) as usize;
            let mut di = vec![0.0f32; total];
            for (idx, &(t0, dur, midi, vel, art)) in events.iter().enumerate() {
                let start = (t0 * SR) as usize;
                let len = (dur * SR) as usize;
                if start >= total {
                    continue;
                }
                let mut v =
                    ElectricStringVoice::start(&gp, midi_hz(midi), vel, art, SR, idx as u32 + 1);
                let tail = (0.45 * SR) as usize;
                let end = (start + len + tail).min(total);
                let note_end = (start + len).min(total);
                let mut tmp = vec![0.0f32; end - start];
                let first = note_end - start;
                v.render_block(&gp, &mut tmp[..first], false);
                v.note_off();
                if end > note_end {
                    v.render_block(&gp, &mut tmp[first..], false);
                }
                for (i, s) in tmp.iter().enumerate() {
                    di[start + i] += *s;
                }
            }
            let ap = amp_params(amp_model, a_ov);
            let (l, r) = run_amp(&ap, &di);
            let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
            let level = rms(&l);
            // 簡易 6kHz 以上エネルギー比(1次 HPF)
            let mut hp_y = 0.0f32;
            let mut hp_x = 0.0f32;
            let a = (-TAU * 6000.0 / SR).exp();
            let mut hf_sq = 0.0f32;
            for &s in &l {
                hp_y = a * (hp_y + s - hp_x);
                hp_x = s;
                hf_sq += hp_y * hp_y;
            }
            let hf_ratio = (hf_sq / l.len() as f32).sqrt() / level.max(1e-6);
            let path = out_dir.join(filename);
            write_wav(&path, &l, &r);
            println!(
                "{filename}: peak={:.1} dBFS, rms={:.1} dBFS, >6kHz/rms={:.3}",
                20.0 * peak.max(1e-6).log10(),
                20.0 * level.max(1e-6).log10(),
                hf_ratio
            );
        };

        // 1. Strat Clean Twin: Eadd9 アルペジオ + 温かいコードストローク
        let strat_ev: Vec<Ev> = vec![
            (0.00, 1.4, 40, 0.72, Articulation::Normal),
            (0.25, 1.2, 47, 0.68, Articulation::Normal),
            (0.50, 1.1, 52, 0.75, Articulation::Normal),
            (0.75, 1.0, 56, 0.72, Articulation::Normal),
            (1.00, 1.0, 61, 0.78, Articulation::Normal),
            (1.25, 1.2, 66, 0.74, Articulation::Normal),
            (1.75, 0.9, 59, 0.70, Articulation::Normal),
            (2.00, 1.4, 56, 0.76, Articulation::Normal),
            // ストローク (Aadd9)
            (2.60, 1.8, 45, 0.80, Articulation::Normal),
            (2.62, 1.8, 52, 0.76, Articulation::Normal),
            (2.64, 1.8, 57, 0.78, Articulation::Normal),
            (2.66, 1.8, 61, 0.76, Articulation::Normal),
            (2.68, 1.8, 64, 0.74, Articulation::Normal),
            // ハーモニクス締め
            (4.50, 1.5, 64, 0.82, Articulation::Harmonic),
        ];
        render_reel(
            "01_strat_clean_twin.wav",
            "strat_single",
            &[("tone", ParamValue::Float(0.88))],
            "clean_twin",
            &[
                ("gain", ParamValue::Float(0.24)),
                ("bass", ParamValue::Float(0.55)),
                ("mid", ParamValue::Float(0.45)),
                ("treble", ParamValue::Float(0.65)),
                ("master", ParamValue::Float(0.48)),
                ("room", ParamValue::Enum("wood_room".into())),
                ("room_mic", ParamValue::Float(0.18)),
            ],
            &strat_ev,
            6.3,
        );

        // 2. Telecaster Chime AC30: 歯切れ良いファンキー・カッティング
        let mut tele_ev: Vec<Ev> = Vec::new();
        let chord = [52u8, 57, 61, 64]; // E6/9 風ボイシング
        for step in 0..16 {
            let t = step as f32 * 0.22;
            let accent = matches!(step % 4, 0 | 2);
            let mute = matches!(step % 4, 1 | 3);
            let vel = if accent { 0.88 } else { 0.58 };
            let art = if mute {
                Articulation::PalmMute
            } else {
                Articulation::Accent
            };
            let dur = if mute { 0.10 } else { 0.18 };
            for (j, &m) in chord.iter().enumerate() {
                tele_ev.push((t + j as f32 * 0.008, dur, m, vel, art));
            }
        }
        render_reel(
            "02_tele_chime_ac.wav",
            "tele_twang",
            &[("pick_hardness", ParamValue::Float(0.75))],
            "chime_ac",
            &[
                ("gain", ParamValue::Float(0.38)),
                ("bass", ParamValue::Float(0.48)),
                ("mid", ParamValue::Float(0.58)),
                ("treble", ParamValue::Float(0.68)),
                ("master", ParamValue::Float(0.52)),
                ("room", ParamValue::Enum("dead_booth".into())),
                ("room_mic", ParamValue::Float(0.14)),
            ],
            &tele_ev,
            4.2,
        );

        // 3. Les Paul + Brit Plexi: クラシックロック・クランチリフ & リード
        let plexi_ev: Vec<Ev> = vec![
            // パワーコードリフ (A5 - G5 - D5 - A5)
            (0.00, 0.42, 45, 0.90, Articulation::Accent),
            (0.01, 0.42, 52, 0.86, Articulation::Accent),
            (0.48, 0.20, 45, 0.82, Articulation::PalmMute),
            (0.72, 0.20, 45, 0.82, Articulation::PalmMute),
            (0.96, 0.42, 43, 0.88, Articulation::Accent),
            (0.97, 0.42, 50, 0.84, Articulation::Accent),
            (1.44, 0.44, 50, 0.88, Articulation::Accent),
            (1.45, 0.44, 57, 0.84, Articulation::Accent),
            (1.96, 0.72, 45, 0.92, Articulation::Accent),
            (1.97, 0.72, 52, 0.88, Articulation::Accent),
            // ペンタトニック・リード
            (2.85, 0.30, 57, 0.84, Articulation::Normal),
            (3.15, 0.30, 60, 0.88, Articulation::Normal),
            (3.45, 0.32, 62, 0.90, Articulation::Normal),
            (3.78, 0.42, 64, 0.92, Articulation::Normal),
            (4.22, 1.30, 69, 0.94, Articulation::Vibrato),
        ];
        render_reel(
            "03_lespaul_brit_plexi.wav",
            "les_paul_humbucker",
            &[("tone", ParamValue::Float(0.84))],
            "brit_plexi",
            &[
                ("gain", ParamValue::Float(0.64)),
                ("tight", ParamValue::Float(0.38)),
                ("bass", ParamValue::Float(0.52)),
                ("mid", ParamValue::Float(0.64)),
                ("treble", ParamValue::Float(0.62)),
                ("master", ParamValue::Float(0.58)),
                ("sag", ParamValue::Float(0.42)),
                ("room", ParamValue::Enum("dead_booth".into())),
                ("room_mic", ParamValue::Float(0.14)),
            ],
            &plexi_ev,
            5.9,
        );

        // 4. Modern Highgain Metal: ズクズクした PalmMute 刻み + 開放パワーコード + ハーモニクス
        let metal_ev: Vec<Ev> = vec![
            (0.00, 0.16, 40, 0.96, Articulation::PalmMute),
            (0.17, 0.16, 40, 0.92, Articulation::PalmMute),
            (0.34, 0.16, 40, 0.94, Articulation::PalmMute),
            (0.52, 0.42, 40, 0.98, Articulation::Accent),
            (0.52, 0.42, 47, 0.94, Articulation::Accent),
            (1.00, 0.16, 40, 0.94, Articulation::PalmMute),
            (1.17, 0.16, 40, 0.92, Articulation::PalmMute),
            (1.34, 0.36, 43, 0.96, Articulation::Accent),
            (1.34, 0.36, 50, 0.92, Articulation::Accent),
            (1.76, 0.16, 40, 0.94, Articulation::PalmMute),
            (1.93, 0.16, 40, 0.92, Articulation::PalmMute),
            (2.10, 0.42, 41, 0.98, Articulation::Accent),
            (2.10, 0.42, 48, 0.94, Articulation::Accent),
            (2.60, 0.95, 40, 0.98, Articulation::Accent),
            (2.60, 0.95, 47, 0.94, Articulation::Accent),
            (3.65, 1.00, 52, 0.95, Articulation::Harmonic),
        ];
        render_reel(
            "04_metal_modern_highgain.wav",
            "les_paul_humbucker",
            &[
                ("pick_hardness", ParamValue::Float(0.80)),
                ("tone", ParamValue::Float(0.92)),
            ],
            "modern_highgain",
            &[
                ("gain", ParamValue::Float(0.84)),
                ("tight", ParamValue::Float(0.65)),
                ("bass", ParamValue::Float(0.54)),
                ("mid", ParamValue::Float(0.48)),
                ("treble", ParamValue::Float(0.66)),
                ("presence", ParamValue::Float(0.62)),
                ("master", ParamValue::Float(0.52)),
                ("sag", ParamValue::Float(0.24)),
                ("room", ParamValue::Enum("dead_booth".into())),
                ("room_mic", ParamValue::Float(0.10)),
            ],
            &metal_ev,
            5.0,
        );

        // 5. Electric Bass (Jazz Bass -> SVT): 太く輪郭の立ったグルーヴ
        let bass_ev: Vec<Ev> = vec![
            (0.00, 0.42, 28, 0.90, Articulation::Normal),
            (0.45, 0.20, 28, 0.72, Articulation::PalmMute),
            (0.70, 0.30, 31, 0.85, Articulation::Normal),
            (1.05, 0.30, 33, 0.88, Articulation::Normal),
            (1.40, 0.45, 35, 0.90, Articulation::Normal),
            (1.90, 0.22, 40, 0.92, Articulation::Accent),
            (2.20, 0.30, 38, 0.84, Articulation::Normal),
            (2.55, 0.30, 35, 0.86, Articulation::Normal),
            (2.90, 0.42, 33, 0.88, Articulation::Normal),
            (3.40, 0.95, 28, 0.92, Articulation::Normal),
        ];
        render_reel(
            "05_bass_svt_groove.wav",
            "jazz_bass",
            &[("pick_hardness", ParamValue::Float(0.38))],
            "bass_svt",
            &[
                ("gain", ParamValue::Float(0.40)),
                ("bass", ParamValue::Float(0.60)),
                ("mid", ParamValue::Float(0.56)),
                ("treble", ParamValue::Float(0.56)),
                ("master", ParamValue::Float(0.54)),
                ("room", ParamValue::Enum("dry_close".into())),
            ],
            &bass_ev,
            4.8,
        );
    }
}
