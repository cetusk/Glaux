//! エレキギターとエレキベースの物理モデル `electric_string`(ストラト・レスポール・テレキャスター・セミホロウ・ジャズベース・プレシジョンベース)。
//!
//! 生のアコースティック弦(`acoustic_string`)と異なり、胴の空気放射やマイク録りではなく、
//! **アンプやペダルにそのまま繋ぐ DI 信号**として次の順で物理計算する:
//!
//! 1. **鋼弦の導波路**([`ElectricStringVoice`]): 縦・横 2 偏波の遅延線(`string_pool` から借用、ヒープ確保ゼロ)と
//!    分散オールパス・1 次減衰ローパス。`palm_mute` と奏法 `PalmMute` はブリッジ側の高域優先ダンピングを掛ける(定理 12.4)
//! 2. **弾き方**: ピック・指・レガート(ハンマリング)・ハーモニクス。硬さと弾く位置で立ち上がりと倍音構造が決まる
//! 3. **磁気ピックアップの空間サンプリング**: ポジション(`neck` / `neck_mid` / `middle` / `bridge_mid` / `bridge`)と
//!    種類(`single` / `humbucker` / `p90` / `split_bass`)に応じ、導波路上の複数タップを直列・並列合成する(定理 12.2)
//! 4. **磁束飽和と誘導**: ポールピース近接の有界非線形磁束応答と速度差分(定理 12.1)
//! 5. **RLC ピックアップ共振 + ボリューム / トーン RC 負荷**: 無条件受動の TPT 2 次 SVF(定理 12.3)
//! 6. **ボディ / ネックの微小共鳴**: ソリッドボディやセミホロウの木の鳴り(定理 12.5)
//!
//! 式の性質は `proofs/GlauxTheory/ElectricString.lean` の定理 12.1〜12.5 に対応する。

use crate::effects::{SvfCoeffs, SvfState};
use crate::expr::PitchExpr;
use crate::modfx::{choice, e, f, fs, get};
use crate::string_pool::STRING_LEN;
use crate::waveguide::{
    allpass, allpass_delay, decay_gain, lagrange, one_pole, one_pole_delay, Line, Span, LINE_MAX,
};
use glaux_core::{Articulation, ParamMap, ParamSpec};
use std::f32::consts::{PI, TAU};

/// 楽器モデルの名前(`model` つまみ)
pub const MODEL_NAMES: [&str; 6] = [
    "strat_single",
    "les_paul_humbucker",
    "tele_twang",
    "semi_hollow",
    "jazz_bass",
    "precision_bass",
];

pub static ELECTRIC_STRING_SPECS: &[ParamSpec] = &[
    e(
        "model",
        "楽器",
        &MODEL_NAMES,
        "strat_single",
        "エレキギター / エレキベースの種類。strat_single はキレと鈴鳴りのストラト系、les_paul_humbucker は太く粘るレスポール系、tele_twang は歯切れの良いテレキャス系、semi_hollow は温かい箱鳴りのセミアコ系、jazz_bass は輪郭の明瞭なジャズベース、precision_bass は太く前に出るプレシジョンベース。",
    ),
    e(
        "pickup",
        "ピックアップ位置",
        &["auto", "neck", "neck_mid", "middle", "bridge_mid", "bridge"],
        "auto",
        "ピックアップの切り替え位置。auto は楽器の既定。neck は甘く太い、neck_mid / bridge_mid は 2 基並列のハーフトーン(鈴鳴り)、middle は素直な中域、bridge は硬く鋭く歪みリフ向き。",
    ),
    e(
        "pickup_type",
        "ピックアップ種類",
        &["auto", "single", "humbucker", "p90", "split_bass"],
        "auto",
        "ピックアップのコイル構造。auto は楽器の既定。single は高域が抜ける、humbucker は出力が高く中域が太い(高域に空間コムの丸み)、p90 はその中間の粘り、split_bass は太いベース用スプリット。",
    ),
    f(
        "pick_pos",
        "弾く位置",
        None,
        0.0,
        0.5,
        0.0,
        "弦のどこを弾くか(端からの割合)。0 は楽器の既定。0.06〜0.12 はブリッジ寄りで硬く鋭い刻み、0.22〜0.30 はネック寄りで太く甘い音。",
    ),
    f(
        "pick_hardness",
        "ピックの硬さ",
        None,
        0.0,
        1.0,
        0.55,
        "ピックや指の硬さ。0.2 以下で柔らかい指弾き、0.55 が標準ピック、0.8 以上で硬いピックの鋭いアタック。",
    ),
    f(
        "palm_mute",
        "パームミュート",
        None,
        0.0,
        1.0,
        0.0,
        "ブリッジ付近を手刀で押さえる量。上げるほど高域が素早く消えて低音の芯が残るタイトな刻みになる。ノートの奏法 palm_mute でも自動で深く掛かる。",
    ),
    f(
        "tone",
        "トーン",
        None,
        0.0,
        1.0,
        0.85,
        "ギター本体のトーンつまみ(RC 負荷)。1.0 で全開(RLC 共振ピークが立つ)、絞るほど共振周波数と鋭さが下がり甘く丸い音になる。",
    ),
    f(
        "volume",
        "ボリューム",
        None,
        0.05,
        1.0,
        1.0,
        "ギター本体のボリュームつまみ。絞ると出力が下がるだけでなく高域がわずかに丸くなる(歪みアンプの手前で絞るとクリーンへ変化)。",
    ),
    fs(
        "sustain",
        "サステイン",
        Some("x"),
        0.2,
        3.0,
        1.0,
        0.5,
        "弦の伸びの長さ(倍率)。1.0 が標準。",
    ),
    f(
        "string_age",
        "弦の古さ",
        None,
        0.0,
        1.0,
        0.2,
        "弦の消耗度。0 で張りたてのきらびやかな高域、1 でこなれて丸いヴィンテージ弦。",
    ),
    f(
        "body_resonance",
        "ボディ共鳴",
        None,
        0.0,
        1.0,
        0.35,
        "ネックやボディ材のわずかな機械共鳴の量。semi_hollow では箱の鳴りが豊かに増す。",
    ),
    f(
        "noise_detail",
        "演奏の雑音",
        None,
        0.0,
        1.0,
        0.45,
        "ピックの擦れ音・弦に触れる音・離弦ノイズの量。0 で完全クリーン。",
    ),
    f(
        "gain_db",
        "出力音量",
        Some("dB"),
        -24.0,
        12.0,
        0.0,
        "DI 出力レベル。後段の歪みアンプを強くドライブしたいときは上げる。",
    ),
];

/// エレキ弦の楽器モデル
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElectricModel {
    StratSingle,
    LesPaulHumbucker,
    TeleTwang,
    SemiHollow,
    JazzBass,
    PrecisionBass,
}

/// ピックアップの切り替え位置
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickupPos {
    Neck,
    NeckMid,
    Middle,
    BridgeMid,
    Bridge,
}

/// ピックアップのコイル構造
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickupType {
    Single,
    Humbucker,
    P90,
    SplitBass,
}

/// ボディの微小共鳴モード (Hz, Q, gain)
type BodyMode = (f32, f32, f32);

/// モデルごとの物理定数
struct Spec {
    /// ベース楽器か(スケール長・低域チューニングが異なる)
    bass: bool,
    /// 既定のピックアップ位置と種類
    pickup: PickupPos,
    pickup_type: PickupType,
    /// 既定の弾く位置(弦長比)
    pick_pos: f32,
    /// 弦の硬さ B (MIDI 60 基準) とオクターブ伸縮
    b60: f32,
    b_down: f32,
    b_up: f32,
    /// 基音 T60 (秒) とオクターブ伸縮
    t60: f32,
    t_down: f32,
    t_up: f32,
    /// 横偏波の伸び倍率
    long: f32,
    /// 4kHz(ベースは 1.5kHz) の減衰秒
    t_hi: f32,
    t_hi_down: f32,
    /// 離弦ミュート時間(秒)
    t_off: f32,
    /// ピック接触時間(秒)・離れ時間(秒)
    touch: f32,
    release: f32,
    /// 縦横のデチューン(セント)
    cents: f32,
    /// ピックアップ RLC 共振オフセット倍率 (モデル固有のプレート・キャパシタンス差)
    res_scale: f32,
    /// 出力レベル基準
    level: f32,
    /// ボディ共鳴モード 3 個
    body: [BodyMode; 3],
}

static STRAT: Spec = Spec {
    bass: false,
    pickup: PickupPos::Bridge,
    pickup_type: PickupType::Single,
    pick_pos: 0.16,
    b60: 4.6e-5,
    b_down: 1.25,
    b_up: 1.05,
    t60: 6.2,
    t_down: 1.28,
    t_up: 0.68,
    long: 1.65,
    t_hi: 1.85,
    t_hi_down: 0.92,
    t_off: 0.055,
    touch: 0.0014,
    release: 0.000055,
    cents: 1.1,
    res_scale: 1.0,
    level: 0.44,
    body: [
        (190.0, 14.0, 0.045),
        (430.0, 16.0, 0.035),
        (1050.0, 12.0, 0.02),
    ],
};

static LES_PAUL: Spec = Spec {
    bass: false,
    pickup: PickupPos::Bridge,
    pickup_type: PickupType::Humbucker,
    pick_pos: 0.15,
    b60: 5.4e-5,
    b_down: 1.3,
    b_up: 1.02,
    t60: 8.2,
    t_down: 1.32,
    t_up: 0.72,
    long: 1.85,
    t_hi: 1.55,
    t_hi_down: 0.9,
    t_off: 0.06,
    touch: 0.0015,
    release: 0.00006,
    cents: 1.3,
    res_scale: 0.96,
    level: 0.42,
    body: [
        (148.0, 16.0, 0.06),
        (355.0, 18.0, 0.045),
        (820.0, 14.0, 0.025),
    ],
};

static TELE: Spec = Spec {
    bass: false,
    pickup: PickupPos::Bridge,
    pickup_type: PickupType::Single,
    pick_pos: 0.13,
    b60: 4.4e-5,
    b_down: 1.25,
    b_up: 1.05,
    t60: 6.5,
    t_down: 1.26,
    t_up: 0.68,
    long: 1.55,
    t_hi: 2.15,
    t_hi_down: 0.95,
    t_off: 0.05,
    touch: 0.0012,
    release: 0.000045,
    cents: 0.95,
    res_scale: 1.15,
    level: 0.44,
    body: [
        (215.0, 15.0, 0.045),
        (510.0, 16.0, 0.04),
        (1320.0, 12.0, 0.025),
    ],
};

static SEMI_HOLLOW: Spec = Spec {
    bass: false,
    pickup: PickupPos::Neck,
    pickup_type: PickupType::Humbucker,
    pick_pos: 0.21,
    b60: 5.0e-5,
    b_down: 1.28,
    b_up: 1.03,
    t60: 7.4,
    t_down: 1.3,
    t_up: 0.7,
    long: 1.9,
    t_hi: 1.4,
    t_hi_down: 0.88,
    t_off: 0.075,
    touch: 0.0017,
    release: 0.000075,
    cents: 1.4,
    res_scale: 0.92,
    level: 0.42,
    body: [
        (114.0, 14.0, 0.16),
        (238.0, 16.0, 0.13),
        (495.0, 14.0, 0.08),
    ],
};

static JAZZ_BASS: Spec = Spec {
    bass: true,
    pickup: PickupPos::NeckMid,
    pickup_type: PickupType::Single,
    pick_pos: 0.18,
    b60: 8.5e-5,
    b_down: 1.35,
    b_up: 1.0,
    t60: 5.8,
    t_down: 1.38,
    t_up: 0.65,
    long: 1.6,
    t_hi: 1.15,
    t_hi_down: 0.88,
    t_off: 0.08,
    touch: 0.0028,
    release: 0.00018,
    cents: 1.2,
    res_scale: 0.76,
    level: 1.05,
    body: [
        (92.0, 12.0, 0.055),
        (225.0, 14.0, 0.04),
        (560.0, 12.0, 0.02),
    ],
};

static PRECISION_BASS: Spec = Spec {
    bass: true,
    pickup: PickupPos::Middle,
    pickup_type: PickupType::SplitBass,
    pick_pos: 0.19,
    b60: 9.2e-5,
    b_down: 1.38,
    b_up: 1.0,
    t60: 6.0,
    t_down: 1.4,
    t_up: 0.64,
    long: 1.7,
    t_hi: 0.92,
    t_hi_down: 0.85,
    t_off: 0.085,
    touch: 0.0031,
    release: 0.00022,
    cents: 1.3,
    res_scale: 0.72,
    level: 0.98,
    body: [
        (86.0, 12.0, 0.065),
        (205.0, 14.0, 0.045),
        (480.0, 12.0, 0.025),
    ],
};

impl ElectricModel {
    pub fn parse(name: &str) -> Self {
        match name {
            "les_paul_humbucker" => ElectricModel::LesPaulHumbucker,
            "tele_twang" => ElectricModel::TeleTwang,
            "semi_hollow" => ElectricModel::SemiHollow,
            "jazz_bass" => ElectricModel::JazzBass,
            "precision_bass" => ElectricModel::PrecisionBass,
            _ => ElectricModel::StratSingle,
        }
    }

    fn spec(self) -> &'static Spec {
        match self {
            ElectricModel::StratSingle => &STRAT,
            ElectricModel::LesPaulHumbucker => &LES_PAUL,
            ElectricModel::TeleTwang => &TELE,
            ElectricModel::SemiHollow => &SEMI_HOLLOW,
            ElectricModel::JazzBass => &JAZZ_BASS,
            ElectricModel::PrecisionBass => &PRECISION_BASS,
        }
    }
}

impl PickupPos {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "neck" => Some(PickupPos::Neck),
            "neck_mid" => Some(PickupPos::NeckMid),
            "middle" => Some(PickupPos::Middle),
            "bridge_mid" => Some(PickupPos::BridgeMid),
            "bridge" => Some(PickupPos::Bridge),
            _ => None,
        }
    }

    /// 1 つまたは 2 つのピックアップ中心位置(ブリッジからの弦長比)と混合重み
    fn taps(self, bass: bool) -> (f32, Option<f32>) {
        if bass {
            match self {
                PickupPos::Neck => (0.265, None),
                PickupPos::NeckMid => (0.265, Some(0.115)),
                PickupPos::Middle => (0.215, None),
                PickupPos::BridgeMid => (0.215, Some(0.115)),
                PickupPos::Bridge => (0.115, None),
            }
        } else {
            match self {
                PickupPos::Neck => (0.255, None),
                PickupPos::NeckMid => (0.255, Some(0.175)),
                PickupPos::Middle => (0.175, None),
                PickupPos::BridgeMid => (0.175, Some(0.095)),
                PickupPos::Bridge => (0.095, None),
            }
        }
    }
}

impl PickupType {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "single" => Some(PickupType::Single),
            "humbucker" => Some(PickupType::Humbucker),
            "p90" => Some(PickupType::P90),
            "split_bass" => Some(PickupType::SplitBass),
            _ => None,
        }
    }

    /// (コイル間隔比 d, 開放 RLC 共振 Hz, 開放 Q, 出力倍率, 磁束飽和強さ α)
    fn physics(self) -> (f32, f32, f32, f32, f32) {
        match self {
            PickupType::Single => (0.0, 3850.0, 2.55, 1.0, 0.14),
            PickupType::Humbucker => (0.032, 2350.0, 1.85, 1.55, 0.24),
            PickupType::P90 => (0.014, 2950.0, 2.15, 1.28, 0.20),
            PickupType::SplitBass => (0.026, 2100.0, 1.75, 1.42, 0.22),
        }
    }
}

/// 焼き込まれたエレキ弦のパラメータ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElectricStringParams {
    pub model: ElectricModel,
    pub pickup: Option<PickupPos>,
    pub pickup_type: Option<PickupType>,
    /// 0 = 楽器の既定
    pub pick_pos: f32,
    pub pick_hardness: f32,
    pub palm_mute: f32,
    pub tone: f32,
    pub volume: f32,
    pub sustain: f32,
    pub string_age: f32,
    pub body_resonance: f32,
    pub noise_detail: f32,
    /// 線形出力ゲイン
    pub gain: f32,
}

impl ElectricStringParams {
    pub fn from_map(map: &ParamMap) -> Self {
        let s = ELECTRIC_STRING_SPECS;
        let mut p = ElectricStringParams {
            model: ElectricModel::parse(choice(map, s, "model")),
            pickup: PickupPos::parse(choice(map, s, "pickup")),
            pickup_type: PickupType::parse(choice(map, s, "pickup_type")),
            pick_pos: 0.0,
            pick_hardness: 0.55,
            palm_mute: 0.0,
            tone: 0.85,
            volume: 1.0,
            sustain: 1.0,
            string_age: 0.2,
            body_resonance: 0.35,
            noise_detail: 0.45,
            gain: 1.0,
        };
        for name in [
            "pick_pos",
            "pick_hardness",
            "palm_mute",
            "tone",
            "volume",
            "sustain",
            "string_age",
            "body_resonance",
            "noise_detail",
            "gain_db",
        ] {
            p.set_continuous(name, get(map, s, name));
        }
        p
    }

    pub fn set_continuous(&mut self, name: &str, value: f32) -> bool {
        let v = if value.is_finite() { value } else { 0.0 };
        match name {
            "pick_pos" => self.pick_pos = v.clamp(0.0, 0.5),
            "pick_hardness" => self.pick_hardness = v.clamp(0.0, 1.0),
            "palm_mute" => self.palm_mute = v.clamp(0.0, 1.0),
            "tone" => self.tone = v.clamp(0.0, 1.0),
            "volume" => self.volume = v.clamp(0.05, 1.0),
            "sustain" => self.sustain = v.clamp(0.2, 3.0),
            "string_age" => self.string_age = v.clamp(0.0, 1.0),
            "body_resonance" => self.body_resonance = v.clamp(0.0, 1.0),
            "noise_detail" => self.noise_detail = v.clamp(0.0, 1.0),
            "gain_db" => self.gain = db_to_amp(v.clamp(-24.0, 12.0)),
            _ => return false,
        }
        true
    }

    pub fn resolved_pickup(&self) -> PickupPos {
        self.pickup.unwrap_or(self.model.spec().pickup)
    }

    pub fn resolved_pickup_type(&self) -> PickupType {
        self.pickup_type.unwrap_or(self.model.spec().pickup_type)
    }

    fn stiffness(&self, freq: f32) -> f32 {
        let s = self.model.spec();
        let oct = (freq / 261.6256).log2();
        by_octave(s.b60, s.b_down, s.b_up, oct)
    }
}

fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn by_octave(at_c4: f32, down: f32, up: f32, oct: f32) -> f32 {
    if oct < 0.0 {
        at_c4 * down.powf(-oct)
    } else {
        at_c4 * up.powf(oct)
    }
}

/// 分散オールパスの段数上限(定理 9.2)
const DISPERSION: usize = 4;
const SILENT: f32 = 3.0e-5;

fn dispersion(period: f32, w1: f32, b: f32, loss: f32) -> (usize, f32) {
    if b < 1.0e-7 || period < 14.0 {
        return (0, 1.0);
    }
    let n = (4.0_f32).max(0.28 * period).min(14.0).round();
    let f = (n * (1.0 + b * n * n).sqrt()).min(0.42 * period);
    let w = (f / period * TAU).min(0.42 * TAU);
    let target =
        (n / f - 1.0) * period + (one_pole_delay(loss, w1) - one_pole_delay(loss, w)).max(0.0);
    if target < 0.02 {
        return (0, 1.0);
    }
    let stages = (1 + (target / 1.4) as usize).min(DISPERSION);
    let per = target / stages as f32;
    let (mut lo, mut hi) = (1.0f32, 30.0f32);
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if allpass_delay(mid, w1) - allpass_delay(mid, w) < per {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (stages, 0.5 * (lo + hi))
}

#[inline(always)]
fn turn((c, s): (f32, f32), [v, h]: [f32; 2]) -> [f32; 2] {
    [c * v - s * h, s * v + c * h]
}

/// ピック / 指の励振状態
#[derive(Clone, Copy, Debug)]
enum Touch {
    Pick {
        t: f32,
        pull: f32,
        release: f32,
        k: f32,
    },
    Done,
}

impl Touch {
    #[inline(always)]
    fn push(&mut self) -> f32 {
        match self {
            Touch::Done => 0.0,
            Touch::Pick {
                t,
                pull,
                release,
                k,
            } => {
                *t += 1.0;
                if *t <= *pull {
                    *k * *t * *t
                } else if *t < *pull + *release {
                    let x = (*t - *pull) / *release;
                    *k * *pull * *pull * (0.5 + 0.5 * (PI * x).cos())
                } else {
                    *self = Touch::Done;
                    0.0
                }
            }
        }
    }
}

/// ピックエッジ / フレット雑音
#[derive(Clone, Copy, Debug)]
struct PickNoise {
    rng: u32,
    level: f32,
    fall: f32,
    lp: [f32; 2],
    coef: [f32; 2],
}

impl PickNoise {
    #[inline(always)]
    fn next(&mut self) -> f32 {
        if self.level < 1.0e-6 {
            return 0.0;
        }
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        let x = (self.rng >> 8) as f32 / (1 << 23) as f32 - 1.0;
        self.lp[0] += self.coef[0] * (x - self.lp[0]);
        self.lp[1] += self.coef[1] * (self.lp[0] - self.lp[1]);
        self.level *= self.fall;
        (self.lp[0] - self.lp[1]) * self.level
    }
}

/// 2 次共鳴フィルタ 1 本(ボディ・ネックの微小機械結合、定理 12.5)
#[derive(Clone, Copy, Debug, Default)]
struct BodyResonator {
    re: f32,
    im: f32,
    rc: f32,
    rs: f32,
    gain: f32,
}

impl BodyResonator {
    fn new(hz: f32, q: f32, gain: f32, sr: f32) -> Self {
        let w = TAU * (hz / sr).clamp(1e-4, 0.42);
        let r = (-PI * hz / (q.max(1.0) * sr)).exp().clamp(0.0, 0.9995);
        let (s, c) = w.sin_cos();
        BodyResonator {
            re: 0.0,
            im: 0.0,
            rc: r * c,
            rs: r * s,
            gain,
        }
    }

    #[inline(always)]
    fn step(&mut self, x: f32) -> f32 {
        let re = self.rc * self.re - self.rs * self.im
            + x * (1.0 - (self.rc * self.rc + self.rs * self.rs).sqrt());
        let im = self.rs * self.re + self.rc * self.im;
        self.re = re;
        self.im = im;
        re * self.gain
    }
}

/// 磁気ピックアップの非線形磁束応答(定理 12.1)
#[inline(always)]
fn pickup_flux(alpha: f32, beta: f32, y: f32) -> f32 {
    let y2 = y * y;
    (y + beta * y2) / (1.0 + alpha * y2)
}

/// 導波路上の相対位置 `frac_pos` (0..0.5) での定在波変位を読む
#[inline(always)]
fn tap_wave(line: &Span, write: usize, mask: usize, tap_delay: f32) -> f32 {
    let d = tap_delay.clamp(1.0, (mask - 3) as f32);
    let i = d as usize;
    let f = d - i as f32;
    let w0 = line.get(write.wrapping_sub(i) & mask);
    let w1 = line.get(write.wrapping_sub(i + 1) & mask);
    let fwd = w0 * (1.0 - f) + w1 * f;
    // 端(ブリッジ)反射で反対向きに戻る波を引くことで節・腹の空間コムが正確に出る
    line.get(write) - fwd
}

/// 発音中の 1 音(DI モノラル出力)
#[derive(Debug)]
pub struct ElectricStringVoice {
    lines: Option<[Line; 2]>,
    mask: usize,
    write: usize,
    period: f32,
    ratio: f32,
    fixed: f32,
    delay: [usize; 2],
    frac: [f32; 2],
    frac_s: [f32; 2],
    disp: f32,
    stages: usize,
    disp_s: [[f32; 2]; DISPERSION],
    turn: (f32, f32),
    /// 基本ループ減衰(オープン弦)
    base_loss: f32,
    base_gain: [f32; 2],
    loss_s: [f32; 2],
    /// パームミュート追加ローパス状態(定理 12.4)
    pm_s: [f32; 2],
    /// 奏法による強制パームミュート最小値
    art_pm: f32,
    /// 離弦ダンパー
    damp: f32,
    damp_gain: f32,
    damp_k: f32,
    /// 弾く位置
    pos: (usize, f32),
    touch: Touch,
    share: [f32; 2],
    amp: f32,
    noise: PickNoise,
    off_noise: f32,
    /// ピックアップ誘導差分と DC 除去
    prev_flux: f32,
    dc_x: f32,
    dc_y: f32,
    /// RLC 共振 + トーン/ボリューム負荷 TPT SVF(定理 12.3)
    rlc: SvfState,
    /// ボディ / ネック微小共鳴(定理 12.5)
    body: [BodyResonator; 3],
    /// ピッチ表現
    pub(crate) expr: PitchExpr,
    bent: bool,
    released: bool,
    env: f32,
    sample_rate: f32,
}

impl ElectricStringVoice {
    pub fn start(
        p: &ElectricStringParams,
        freq: f32,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
        seed: u32,
    ) -> Self {
        let s = p.model.spec();
        let sr = sample_rate.max(8000.0);
        let freq = if freq.is_finite() {
            freq.clamp(sr / (LINE_MAX - 8) as f32, 0.2 * sr)
        } else {
            220.0
        };
        let harmonic = articulation == Articulation::Harmonic;
        // ハーモニクスは 1 オクターブ上(2 倍音)を澄んで鳴らす
        let play_freq = if harmonic {
            (freq * 2.0).min(0.22 * sr)
        } else {
            freq
        };
        let period = sr / play_freq;
        let oct = (play_freq / 261.6256).log2();
        let vel = vel.clamp(0.0, 1.0);

        let mut rng = (play_freq.to_bits() ^ seed.wrapping_mul(0x9e37_79b9)) | 1;
        let mut vary = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        vary();
        let wander = [vary(), vary()];

        let legato = articulation == Articulation::Legato;
        let staccato = articulation == Articulation::Staccato;
        let art_pm = if articulation == Articulation::PalmMute {
            0.82
        } else {
            0.0
        };
        let (hard_bias, amp_mul, noise_mul) = match articulation {
            Articulation::Accent => (0.14, 1.25, 1.2),
            Articulation::Legato => (-0.35, 0.82, 0.12),
            Articulation::Harmonic => (-0.45, 0.92, 0.15),
            Articulation::PalmMute => (0.08, 1.08, 1.1),
            Articulation::Staccato => (0.06, 1.0, 1.0),
            _ => (0.0, 1.0, 1.0),
        };
        let hardness = (p.pick_hardness + hard_bias + 0.025 * wander[0]).clamp(0.0, 1.0);

        // 減衰: 基音と高域の 2 点から 1 次ローパスを求める
        let w1 = TAU * play_freq / sr;
        let t1 =
            by_octave(s.t60, s.t_down, s.t_up, oct) * p.sustain * if harmonic { 1.25 } else { 1.0 };
        let f_ref: f32 = if s.bass { 1600.0 } else { 4000.0 };
        let f2 = f_ref.max(3.0 * play_freq).min(0.4 * sr);
        // string_age が上がるほど高域減衰が速くなる
        let age_bright = 10.0_f32.powf(-0.85 * p.string_age) * if harmonic { 0.7 } else { 1.0 };
        let t2 = (by_octave(s.t_hi, s.t_hi_down, 1.0, oct)
            * age_bright
            * p.sustain.sqrt()
            * (f_ref / f2))
            .min(0.82 * t1);
        let fall = decay_gain(period, t2, sr) / decay_gain(period, t1, sr);
        let base_loss = one_pole(w1, TAU * f2 / sr, fall * fall);
        let cw = w1.cos();
        let lp_mag =
            (1.0 - base_loss) / (1.0 + base_loss * base_loss - 2.0 * base_loss * cw).sqrt();
        let lp_delay = one_pole_delay(base_loss, w1);
        let unit = |t: f32| (decay_gain(period, t, sr) / lp_mag).min(0.999_99);

        let (stages, r) = dispersion(period, w1, p.stiffness(play_freq), base_loss);

        let pos = if harmonic {
            0.33
        } else if p.pick_pos > 0.0 {
            p.pick_pos.max(0.03)
        } else {
            s.pick_pos
        } * (1.0 + 0.03 * wander[1]);
        let detune = s.cents * if harmonic { 0.35 } else { 1.0 };

        let speed = 0.03 + vel.powf(1.55);
        let soft = 2.0_f32.powf(2.2 * (0.5 - hardness));
        let pull = (s.touch * soft * sr).max(3.0);
        let release = (s.release * sr * soft / (0.35 + vel)).max(1.0);
        let touch = Touch::Pick {
            t: 0.0,
            pull,
            release,
            k: 0.75 * speed / (pull * pull),
        };

        let hz = |f: f32| 1.0 - (-TAU * f / sr).exp();
        let noise_lvl = 0.08 * p.noise_detail * noise_mul * speed * (0.4 + 0.8 * hardness);
        let two = period * 1.02 + 8.0 > STRING_LEN as f32;
        let lines = Line::alloc(two).and_then(|a| Some([a, Line::alloc(two)?]));
        let silent = lines.is_none();

        let body = [
            BodyResonator::new(s.body[0].0, s.body[0].1, s.body[0].2, sr),
            BodyResonator::new(s.body[1].0, s.body[1].1, s.body[1].2, sr),
            BodyResonator::new(s.body[2].0, s.body[2].1, s.body[2].2, sr),
        ];

        let mut v = ElectricStringVoice {
            lines,
            mask: if two { LINE_MAX } else { STRING_LEN } - 1,
            write: 0,
            period,
            ratio: 2.0_f32.powf(-detune / 1200.0),
            fixed: stages as f32 * allpass_delay(r, w1) + lp_delay,
            delay: [1; 2],
            frac: [0.0; 2],
            frac_s: [0.0; 2],
            disp: (1.0 - r) / (1.0 + r),
            stages,
            disp_s: [[0.0; 2]; DISPERSION],
            turn: {
                let (sin, cos) = (0.28 * period / sr).min(0.04).sin_cos();
                (cos, sin)
            },
            base_loss,
            base_gain: [unit(t1), unit(t1 * s.long)],
            loss_s: [0.0; 2],
            pm_s: [0.0; 2],
            art_pm,
            damp: 0.0,
            damp_gain: decay_gain(
                period,
                s.t_off * if staccato { 0.45 } else { 1.0 } * 0.85_f32.powf(oct),
                sr,
            ),
            damp_k: 1.0 - (-1.0 / (0.006 * sr)).exp(),
            pos: (1, 0.0),
            touch,
            share: if legato { [0.75, 0.55] } else { [0.92, 0.36] },
            amp: s.level * amp_mul,
            noise: PickNoise {
                rng,
                level: noise_lvl,
                fall: (-1.0 / (if s.bass { 0.0055 } else { 0.0032 } * sr)).exp(),
                lp: [0.0; 2],
                coef: if s.bass {
                    [hz(3600.0), hz(650.0)]
                } else {
                    [hz(7800.0), hz(1300.0)]
                },
            },
            off_noise: 0.28 * noise_lvl,
            prev_flux: 0.0,
            dc_x: 0.0,
            dc_y: 0.0,
            rlc: SvfState::default(),
            body,
            expr: PitchExpr::new(articulation, sample_rate),
            bent: false,
            released: silent,
            env: if silent { 0.0 } else { 0.5 },
            sample_rate: sr,
        };

        for (k, per) in [period * v.ratio.sqrt(), period / v.ratio.sqrt()]
            .into_iter()
            .enumerate()
        {
            let d = (per - v.fixed).clamp(1.5, (v.mask - 4) as f32);
            let whole = (d - 0.5).floor();
            let r_frac = (0.5 * w1 * (d - whole)).tan() / (0.5 * w1).tan();
            v.delay[k] = whole as usize;
            v.frac[k] = (1.0 - r_frac) / (1.0 + r_frac);
        }
        let d = (pos * period).clamp(1.0, (v.delay[0] as f32 - 2.0).max(1.0));
        v.pos = (d as usize, d.fract());
        v
    }

    pub fn note_off(&mut self) {
        self.released = true;
    }

    pub fn finished(&self) -> bool {
        self.released && self.env < SILENT
    }

    pub fn next(&mut self, p: &ElectricStringParams) -> f32 {
        let mut out = [0.0f32; 1];
        self.render_block(p, &mut out, false);
        out[0]
    }

    pub fn render_block(&mut self, p: &ElectricStringParams, out: &mut [f32], stop: bool) -> usize {
        let Some(mut lines) = self.lines.take() else {
            if stop && self.finished() {
                return 0;
            }
            out.fill(0.0);
            return out.len();
        };
        let [a, b] = &mut lines;
        let done = self.run(p, [a.span(), b.span()], out, stop);
        self.lines = Some(lines);
        done
    }

    fn run(
        &mut self,
        p: &ElectricStringParams,
        [mut a, mut b]: [Span; 2],
        out: &mut [f32],
        stop: bool,
    ) -> usize {
        let mask = self.mask;
        let sr = self.sample_rate;
        let spec = p.model.spec();
        self.bent |= self.expr.is_active();

        // ピックアップ配置とコイル物理(定理 12.2)
        let ppos = p.resolved_pickup();
        let ptype = p.resolved_pickup_type();
        let (pos1, pos2) = ppos.taps(spec.bass);
        let (coil_sep, base_fr, base_q, pu_gain, alpha) = ptype.physics();

        // RLC 共振 + トーン / ボリューム RC 負荷(定理 12.3)
        // tone=1 で開放共振、絞ると共振周波数が 340 Hz 付近まで下がり Q も低下
        let tone_curve = p.tone * p.tone;
        let fr = (340.0 + (base_fr * spec.res_scale - 340.0) * tone_curve).clamp(240.0, 0.42 * sr);
        // ボリューム中点(0.5 付近)ではポット出力抵抗が最大になり共振ピークが少し丸くなる(実機 RC 負荷)
        let vol_load = 4.0 * p.volume * (1.0 - p.volume);
        let q =
            (0.72 + (base_q - 0.72) * p.tone.powf(1.3) * (1.0 - 0.35 * vol_load)).clamp(0.55, 4.0);
        let rlc_coeffs = SvfCoeffs::low_pass_q(sr, fr, q);

        // パームミュート: ブリッジ側集中減衰(定理 12.4)
        let pm = p.palm_mute.max(self.art_pm).clamp(0.0, 1.0);
        // ミュート量に応じて高域が先に落ち、低音の芯が残る
        let pm_lp = 0.22 * pm * pm;
        let pm_gain = if pm > 1e-4 {
            let t_pm = (0.16 + 0.65 * (1.0 - pm) * (1.0 - pm)) * if spec.bass { 1.4 } else { 1.0 };
            decay_gain(self.period, t_pm, sr).min(0.998)
        } else {
            1.0
        };

        // 誘導の速度差分で高域が +6 dB/oct 上がるため、サンプリングレートで正規化
        let vel_scale = (sr / 48_000.0).clamp(0.5, 4.0) * 0.42;
        let disp_mix = if spec.bass { 0.78 } else { 0.32 };
        let dc_r = 1.0 - (TAU * 22.0 / sr).min(0.05);
        let body_mix = p.body_resonance
            * if p.model == ElectricModel::SemiHollow {
                1.35
            } else {
                0.85
            };
        // ポットの音量カーブ(オーディオテーパー)
        let vol_amp = p.volume.powf(1.45);
        let total_gain = p.gain * self.amp * pu_gain * vol_amp;

        for (i, sample) in out.iter_mut().enumerate() {
            if stop && self.finished() {
                return i;
            }
            let w = self.write;
            let cur_period = if self.bent {
                self.period / self.expr.next_ratio(sr)
            } else {
                self.period
            };

            // 1. 導波路ループ
            let mut x = if self.bent {
                let rest = std::mem::take(&mut self.frac_s);
                let r_half = self.ratio.sqrt();
                [
                    lagrange(&a, w, mask, cur_period * r_half - self.fixed) + rest[0],
                    lagrange(&b, w, mask, cur_period / r_half - self.fixed) + rest[1],
                ]
            } else {
                let [d0, d1] = self.delay;
                let [s0, s1] = &mut self.frac_s;
                [
                    allpass(self.frac[0], s0, a.get(w.wrapping_sub(d0) & mask)),
                    allpass(self.frac[1], s1, b.get(w.wrapping_sub(d1) & mask)),
                ]
            };
            for s in &mut self.disp_s[..self.stages] {
                x = [
                    allpass(self.disp, &mut s[0], x[0]),
                    allpass(self.disp, &mut s[1], x[1]),
                ];
            }
            x = turn(self.turn, x);

            // 離弦ダンパー
            if self.released {
                if self.damp < 0.4 {
                    self.noise.level = self.noise.level.max(self.off_noise);
                }
                self.damp += (1.0 - self.damp) * self.damp_k;
            }
            let damp = 1.0 - self.damp * (1.0 - self.damp_gain);

            // 基本減衰 + パームミュート(定理 12.4)
            for ((xk, bg), (ls, pms)) in x
                .iter_mut()
                .zip(self.base_gain)
                .zip(self.loss_s.iter_mut().zip(&mut self.pm_s))
            {
                let g = bg * damp * pm_gain;
                *ls = g * (1.0 - self.base_loss) * *xk + self.base_loss * *ls;
                let mut y = *ls;
                if pm_lp > 1e-5 {
                    *pms = (1.0 - pm_lp) * y + pm_lp * *pms;
                    y = *pms;
                }
                *xk = y;
            }

            // ピック励振の注入
            let (pi, pf) = self.pos;
            let i0 = w.wrapping_sub(pi) & mask;
            let i1 = w.wrapping_sub(pi + 1) & mask;
            let push = self.touch.push();
            let give = self.share.map(|s| s * push);
            for (k, line) in [&mut a, &mut b].into_iter().enumerate() {
                line.change(w, |_| x[k] + give[k]);
                if push != 0.0 {
                    line.change(i0, |v| v - give[k] * (1.0 - pf));
                    line.change(i1, |v| v - give[k] * pf);
                }
            }

            // 2. 磁気ピックアップ空間サンプリング(定理 12.2)
            let sense_at = |pos: f32| -> f32 {
                let sense_line = |line: &Span, p_ratio: f32| -> f32 {
                    if coil_sep > 0.0 {
                        // デュアルコイル(ハムバッカー / P90 / スプリット): 2 コイル直列で空間コム零点が出る
                        let p_a = (p_ratio - 0.5 * coil_sep).max(0.02);
                        let p_b = (p_ratio + 0.5 * coil_sep).min(0.48);
                        0.5 * (tap_wave(line, w, mask, p_a * cur_period)
                            + tap_wave(line, w, mask, p_b * cur_period))
                    } else {
                        tap_wave(line, w, mask, p_ratio * cur_period)
                    }
                };
                // 磁気ピックアップは垂直偏波を強く、水平偏波をやや弱く拾う(自然な揺らぎ)
                0.85 * sense_line(&a, pos) + 0.35 * sense_line(&b, pos)
            };
            let picked = match pos2 {
                Some(p2) => 0.55 * (sense_at(pos1) + sense_at(p2)),
                None => sense_at(pos1),
            };

            self.write = (w + 1) & mask;

            // 3. ポールピース磁束飽和 & 速度比例誘導(定理 12.1)
            let flux = pickup_flux(alpha, 0.08, picked);
            let induced = (flux - self.prev_flux) * vel_scale + disp_mix * flux;
            self.prev_flux = flux;

            // ピックエッジ雑音とボディ微小共鳴(定理 12.5)
            let hiss = self.noise.next();
            let raw = induced + 0.65 * hiss;
            let body_sig = if body_mix > 1e-4 {
                let mut sum = 0.0;
                for m in &mut self.body {
                    sum += m.step(raw);
                }
                sum * body_mix
            } else {
                0.0
            };

            // 4. DC 除去 + RLC 共振 & トーン / ボリューム負荷(定理 12.3)
            let sig = raw + body_sig;
            let hp = sig - self.dc_x + dc_r * self.dc_y;
            self.dc_x = sig;
            self.dc_y = hp;
            let y = self.rlc.process(&rlc_coeffs, 1.0, hp) * total_gain;

            *sample = y;
            self.env = y.abs().max(self.env * 0.9995);
            if self.env < SILENT {
                self.released = true;
            }
        }
        out.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::VoiceState;
    use glaux_core::ParamValue;

    const SR: f32 = 48_000.0;

    fn make_params(model: &str, overrides: &[(&str, ParamValue)]) -> ElectricStringParams {
        let mut map = ParamMap::new();
        map.insert("model".into(), ParamValue::Enum(model.into()));
        for (k, v) in overrides {
            map.insert((*k).into(), v.clone());
        }
        ElectricStringParams::from_map(&map)
    }

    fn render(
        p: &ElectricStringParams,
        hz: f32,
        vel: f32,
        art: Articulation,
        secs: f32,
    ) -> Vec<f32> {
        let mut v = ElectricStringVoice::start(p, hz, vel, art, SR, 7);
        let n = (secs * SR) as usize;
        let mut buf = vec![0.0; n];
        v.render_block(p, &mut buf, false);
        buf
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn band_energy(x: &[f32], f_lo: f32, f_hi: f32) -> f32 {
        // 簡易 DFT 帯域エネルギー(テスト用)
        let n = x.len();
        let mut sum = 0.0f64;
        let step = 4;
        let mut f = f_lo;
        while f <= f_hi {
            let w = std::f64::consts::TAU * f as f64 / SR as f64;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &s) in x.iter().enumerate() {
                let a = w * i as f64;
                re += s as f64 * a.cos();
                im -= s as f64 * a.sin();
            }
            sum += (re * re + im * im) / (n as f64 * n as f64);
            f += step as f32 * (SR / n as f32);
        }
        sum as f32
    }

    #[test]
    fn voice_fits_without_growing_voice_state() {
        assert!(
            std::mem::size_of::<ElectricStringVoice>() <= std::mem::size_of::<VoiceState>(),
            "ElectricStringVoice={} VoiceState={}",
            std::mem::size_of::<ElectricStringVoice>(),
            std::mem::size_of::<VoiceState>()
        );
    }

    #[test]
    fn all_six_models_sound_clean_and_bounded() {
        for model in MODEL_NAMES {
            let p = make_params(model, &[]);
            let f0 = if p.model.spec().bass { 82.41 } else { 220.0 };
            let out = render(&p, f0, 0.85, Articulation::Normal, 0.8);
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(out.iter().all(|v| v.is_finite()), "{model}: 非有限値");
            assert!(peak > 0.05 && peak < 1.2, "{model}: peak={peak}");
        }
    }

    #[test]
    fn humbucker_is_hotter_and_warmer_than_single_coil() {
        let single = make_params(
            "strat_single",
            &[
                ("pickup", ParamValue::Enum("bridge".into())),
                ("pickup_type", ParamValue::Enum("single".into())),
                ("tone", ParamValue::Float(1.0)),
            ],
        );
        let hb = make_params(
            "strat_single",
            &[
                ("pickup", ParamValue::Enum("bridge".into())),
                ("pickup_type", ParamValue::Enum("humbucker".into())),
                ("tone", ParamValue::Float(1.0)),
            ],
        );
        let xs = render(&single, 196.0, 0.8, Articulation::Normal, 0.4);
        let xh = render(&hb, 196.0, 0.8, Articulation::Normal, 0.4);
        let seg_s = &xs[1024..9216];
        let seg_h = &xh[1024..9216];
        // ハムバッカーは出力が高く、高域/低域比がシングルより低い(太く丸い)
        assert!(
            rms(seg_h) > rms(seg_s) * 1.15,
            "hb={} single={}",
            rms(seg_h),
            rms(seg_s)
        );
        let ratio_s =
            band_energy(seg_s, 3200.0, 6000.0) / band_energy(seg_s, 150.0, 900.0).max(1e-12);
        let ratio_h =
            band_energy(seg_h, 3200.0, 6000.0) / band_energy(seg_h, 150.0, 900.0).max(1e-12);
        assert!(
            ratio_h < ratio_s * 0.7,
            "hb_ratio={ratio_h} single_ratio={ratio_s}"
        );
    }

    #[test]
    fn tone_knob_rolls_off_highs() {
        let bright = make_params("strat_single", &[("tone", ParamValue::Float(1.0))]);
        let dark = make_params("strat_single", &[("tone", ParamValue::Float(0.1))]);
        let xb = render(&bright, 220.0, 0.8, Articulation::Normal, 0.35);
        let xd = render(&dark, 220.0, 0.8, Articulation::Normal, 0.35);
        let hi_b = band_energy(&xb[512..8704], 2500.0, 6000.0);
        let hi_d = band_energy(&xd[512..8704], 2500.0, 6000.0);
        assert!(hi_d < hi_b * 0.12, "dark={hi_d} bright={hi_b}");
    }

    #[test]
    fn palm_mute_decays_much_faster_than_open() {
        let open = make_params("les_paul_humbucker", &[]);
        let muted = make_params(
            "les_paul_humbucker",
            &[("palm_mute", ParamValue::Float(0.85))],
        );
        let xo = render(&open, 110.0, 0.9, Articulation::Normal, 0.6);
        let xm = render(&muted, 110.0, 0.9, Articulation::Normal, 0.6);
        let late_o = rms(&xo[14_000..24_000]);
        let late_m = rms(&xm[14_000..24_000]);
        assert!(late_m < late_o * 0.25, "muted={late_m} open={late_o}");
        assert!(
            rms(&xm[..3000]) > 0.02,
            "アタックの芯が残るはず: {}",
            rms(&xm[..3000])
        );
    }

    #[test]
    fn pitch_accuracy_within_three_cents_across_models() {
        for model in MODEL_NAMES {
            let p = make_params(model, &[("tone", ParamValue::Float(0.75))]);
            let f0 = if p.model.spec().bass { 82.4069 } else { 220.0 };
            let out = render(&p, f0, 0.8, Articulation::Normal, 0.5);
            let seg = &out[4096..16384];
            let lag_ref = SR / f0;
            let lo = (lag_ref * 0.95).floor() as usize;
            let hi = (lag_ref * 1.05).ceil() as usize;
            let corr = |lag: usize| -> f64 {
                let mut c = 0.0f64;
                for i in 0..(seg.len() - lag) {
                    c += seg[i] as f64 * seg[i + lag] as f64;
                }
                c
            };
            let mut best_lag = lo;
            let mut best_corr = f64::NEG_INFINITY;
            for lag in lo..=hi {
                let c = corr(lag);
                if c > best_corr {
                    best_corr = c;
                    best_lag = lag;
                }
            }
            let c0 = corr(best_lag - 1);
            let c1 = best_corr;
            let c2 = corr(best_lag + 1);
            let delta = 0.5 * (c0 - c2) / (c0 - 2.0 * c1 + c2).abs().max(1e-12);
            let est_hz = SR as f64 / (best_lag as f64 + delta);
            let cents = (1200.0 * (est_hz / f0 as f64).log2()).abs();
            assert!(
                cents < 3.0,
                "{model}: est={est_hz:.3}Hz ref={f0:.3}Hz err={cents:.2}c"
            );
        }
    }

    #[test]
    fn extremes_stay_bounded_for_ten_seconds() {
        let p = make_params(
            "semi_hollow",
            &[
                ("pickup_type", ParamValue::Enum("humbucker".into())),
                ("sustain", ParamValue::Float(3.0)),
                ("body_resonance", ParamValue::Float(1.0)),
                ("tone", ParamValue::Float(1.0)),
                ("gain_db", ParamValue::Float(12.0)),
            ],
        );
        let out = render(&p, 82.41, 1.0, Articulation::Accent, 10.0);
        assert!(out.iter().all(|v| v.is_finite() && v.abs() < 20.0));
    }
}
