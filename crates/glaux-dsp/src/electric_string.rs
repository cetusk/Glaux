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

/// ピック / 指の 2 段階物理励振(接触・巻線擦過フェーズ → ピック先端からのスナップ離脱フェーズ)
#[derive(Clone, Copy, Debug)]
enum Touch {
    Pick {
        t: f32,
        /// ピックが弦に接触して引き絞りながら擦る時間(サンプル)
        pull: f32,
        /// ピック先端から弦が弾け離れるスナップ時間(サンプル)
        release: f32,
        /// 引き絞り力の係数
        k: f32,
        /// 接触中のピックエッジ・巻線擦過強度(導波路へ直接注入)
        scrape: f32,
        /// 離脱瞬間の非対称スナップ強調(硬いピック・速いストロークほど鋭い)
        snap: f32,
        /// 接触中のピック先端による弦ダンピング係数
        grip_damp: f32,
    },
    Done,
}

impl Touch {
    /// `(弦導波路への注入変位/力, ピック接触中の弦ダンピング倍率)` を返す
    #[inline(always)]
    fn step(&mut self, rng: &mut u32) -> (f32, f32) {
        match self {
            Touch::Done => (0.0, 1.0),
            Touch::Pick {
                t,
                pull,
                release,
                k,
                scrape,
                snap,
                grip_damp,
            } => {
                *t += 1.0;
                if *t <= *pull {
                    // Phase 1: ピック接触・引き絞り・巻線擦過(弦を軽く抑えながら斜めに擦る)
                    *rng ^= *rng << 13;
                    *rng ^= *rng >> 17;
                    *rng ^= *rng << 5;
                    let grit = (*rng >> 8) as f32 / (1 << 23) as f32 - 1.0;
                    let env = (*t / *pull).sqrt();
                    let force = *k * *t * *t + *scrape * env * grit;
                    (force, *grip_damp)
                } else if *t < *pull + *release {
                    // Phase 2: ピック先端から弦が弾け離れるスナップ解放
                    let x = (*t - *pull) / *release;
                    let peak = *k * *pull * *pull;
                    let base = peak * (0.5 + 0.5 * (PI * x).cos());
                    let kick = -*snap * peak * (PI * x).sin();
                    (base + kick, 1.0)
                } else {
                    *self = Touch::Done;
                    (0.0, 1.0)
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
    in_gain: f32,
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
            in_gain: 1.0 - r,
            gain,
        }
    }

    #[inline(always)]
    fn step(&mut self, x: f32) -> f32 {
        let re = self.rc * self.re - self.rs * self.im + x * self.in_gain;
        let im = self.rs * self.re + self.rc * self.im;
        self.re = re;
        self.im = im;
        re * self.gain
    }

    #[inline]
    fn flush_denorm(&mut self) {
        if self.re.abs() < 1e-24 {
            self.re = 0.0;
        }
        if self.im.abs() < 1e-24 {
            self.im = 0.0;
        }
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
    /// 左手完全ミュート・ブラッシング(GhostNote)の超短デッド弦フラグ
    ghost: bool,
    /// ピック擦過用の専用 RNG(導波路へ直接注入する巻線スクレープ)
    pick_rng: u32,
    /// トリル中の左手押弦状態(ハンマリング／プリング再励起用)
    trill_hi: bool,
    /// 通常の左手ハンマリング励起テンプレート(トリル用)
    hammer_template: Touch,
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
    /// レガート(ハンマリング／プリング)・スライドの連続周期補間(定理 15.5)
    glide_from: f32,
    glide_pos: f32,
    glide_len: f32,
    /// スラップのフレット衝突非線形バズ強さ(定理 15.3)
    slap_buzz: f32,
    /// トレモロピッキング再励起(定理 15.4)
    trem_rate: f32,
    trem_phase: f32,
    trem_template: Touch,
    /// Fall 奏法の終端フェード
    fall_fade: bool,
    age_samples: f32,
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
        let pinch = articulation == Articulation::PinchHarmonic;
        // ナチュラルハーモニクスは 2 倍音(+1200c)、ピッキングハーモニクスは第 3 倍音(+1902c)で叫ぶ
        let play_freq = if pinch {
            (freq * 3.0).min(0.24 * sr)
        } else if harmonic {
            (freq * 2.0).min(0.22 * sr)
        } else {
            freq
        };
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
        let ghost = articulation == Articulation::GhostNote;
        let slap = articulation == Articulation::Slap;
        let tremolo = articulation == Articulation::Tremolo;
        // 左手ミュート・ブラッシング時は、左手の指腹が弦の途中に触れるため
        // 元の押弦音程は消え、ブリッジ〜左手間の短く乾いたデッド振動長になる
        let period = if ghost {
            (sr / play_freq * (0.54 + 0.07 * wander[1])).clamp(18.0, 260.0)
        } else {
            sr / play_freq
        };
        let oct = (play_freq / 261.6256).log2();
        let vel = vel.clamp(0.0, 1.0);
        let art_pm = match articulation {
            Articulation::PalmMute => 0.82,
            // 左手ミュート・ブラッシング: 極短減衰のパーカッシブ音
            Articulation::GhostNote => 0.98,
            _ => 0.0,
        };
        let (hard_bias, amp_mul, noise_mul) = match articulation {
            Articulation::Accent => (0.18, 1.25, 1.5),
            Articulation::Legato => (-0.35, 0.82, 0.12),
            Articulation::Harmonic => (-0.45, 0.92, 0.15),
            Articulation::PinchHarmonic => (0.32, 1.18, 2.0),
            Articulation::PalmMute => (0.12, 1.08, 1.3),
            // 左手ミュート・ブラッシング: ストロークと同速度でしっかり当たる乾いたデッド弦打撃
            Articulation::GhostNote => (0.34, 1.48, 2.8),
            Articulation::Slap => (0.38, 1.58, 2.4),
            Articulation::Tremolo => (0.16, 0.95, 1.5),
            Articulation::Staccato => (0.14, 1.04, 1.4),
            _ => (0.0, 1.0, 1.15),
        };
        let hardness = (p.pick_hardness + hard_bias + 0.025 * wander[0]).clamp(0.0, 1.0);

        // 減衰: 基音と高域の 2 点から 1 次ローパスを求める
        let w1 = TAU * play_freq / sr;
        let t1_mul = if ghost {
            0.0022
        } else if pinch {
            1.35
        } else if harmonic {
            1.25
        } else {
            1.0
        };
        let t1 = by_octave(s.t60, s.t_down, s.t_up, oct) * p.sustain * t1_mul;
        let f_ref: f32 = if s.bass { 1600.0 } else { 4000.0 };
        let f2 = f_ref.max(3.0 * play_freq).min(0.4 * sr);
        // string_age が上がるほど高域減衰が速くなる
        let age_bright = 10.0_f32.powf(-0.85 * p.string_age)
            * if harmonic {
                0.7
            } else if slap || pinch {
                1.45
            } else {
                1.0
            };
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

        let pos = if pinch {
            0.16
        } else if harmonic {
            0.33
        } else if slap {
            // ベース低域は親指サム(0.22)、高域は指プル(0.29)
            if s.bass && play_freq >= 82.0 {
                0.29
            } else {
                0.22
            }
        } else if p.pick_pos > 0.0 {
            p.pick_pos.max(0.03)
        } else {
            s.pick_pos
        } * (1.0 + 0.03 * wander[1]);
        let detune = s.cents * if harmonic || pinch { 0.35 } else { 1.0 };

        // ストロークの向き(ダウン / アップ): 奇数・偶数シードで自然にダウン／アップの偏波と接触角を変える
        let upstroke = (seed & 1) == 1 && !s.bass;
        let speed = (0.03 + vel.powf(1.55)) * if slap { 1.65 } else { 1.0 };
        let soft = 2.0_f32.powf(2.2 * (0.5 - hardness));
        // 速いストローク(高ベロシティ / カッティング)ほど接触時間は短く、ピック離脱が鋭い
        let stroke_speed_mul = (1.18 - 0.38 * vel) * if upstroke { 0.88 } else { 1.06 };
        let pull = (s.touch * soft * stroke_speed_mul * sr).max(3.0);
        let release = (s.release * sr * soft / (0.35 + vel)).max(1.0);
        // 巻線弦(ギター低域・ベース)はピックエッジの擦過ザラつきが強め
        let wound = if s.bass || play_freq < 245.0 {
            1.35
        } else {
            0.9
        };
        let scrape_base = if legato || harmonic {
            0.0
        } else {
            0.16 * speed
                * (0.35 + 0.65 * hardness)
                * (0.3 + 0.7 * p.noise_detail)
                * wound
                * if ghost { 2.4 } else { 1.0 }
                * if upstroke { 1.15 } else { 1.0 }
        };
        let snap_base = if legato || harmonic {
            0.0
        } else {
            (0.42 + 0.58 * hardness)
                * if ghost {
                    1.15
                } else if s.bass {
                    0.38
                } else {
                    1.0
                }
        };
        let grip_damp = if legato || harmonic {
            1.0
        } else if ghost {
            0.975
        } else {
            0.985
        };
        // 速いストロークで接触時間が短くなっても、ピックの運動エネルギー(面積)が落ちないよう補正
        let energy_comp = (1.0 / stroke_speed_mul).clamp(0.85, 1.35);
        let touch = Touch::Pick {
            t: 0.0,
            pull,
            release,
            k: 0.80 * speed * energy_comp / (pull * pull),
            scrape: scrape_base,
            snap: snap_base,
            grip_damp,
        };
        // トレモロ再励起用(定理 15.4: オルタネイトピッキングの連続接触・スナップ)
        let trem_pull = (pull * 0.82).max(3.0);
        let trem_template = Touch::Pick {
            t: 0.0,
            pull: trem_pull,
            release: (release * 0.82).max(1.0),
            k: 0.44 * speed / (trem_pull * trem_pull),
            scrape: scrape_base * 0.65,
            snap: snap_base * 0.65,
            grip_damp: 0.92,
        };
        // トリル用の左手ハンマリング／プリング指タップ励起
        let ham_pull = (0.0022 * sr).max(3.0);
        let hammer_template = Touch::Pick {
            t: 0.0,
            pull: ham_pull,
            release: (0.0007 * sr).max(1.0),
            k: 0.16 * speed / (ham_pull * ham_pull),
            scrape: 0.0,
            snap: 0.0,
            grip_damp: 0.94,
        };

        let hz = |f: f32| 1.0 - (-TAU * f / sr).exp();
        let base_noise = if s.bass { 0.08 } else { 0.09 };
        let noise_lvl = base_noise * p.noise_detail * noise_mul * speed * (0.4 + 0.8 * hardness);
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
            ghost,
            pick_rng: rng ^ 0xa5a5_5a5a | 1,
            trill_hi: false,
            hammer_template,
            damp: 0.0,
            damp_gain: decay_gain(
                period,
                s.t_off * if staccato { 0.18 } else { 1.0 } * 0.85_f32.powf(oct),
                sr,
            ),
            damp_k: 1.0 - (-1.0 / (if staccato { 0.0022 } else { 0.006 } * sr)).exp(),
            pos: (1, 0.0),
            touch,
            share: if legato {
                [0.75, 0.55]
            } else if upstroke {
                [0.86, 0.52]
            } else {
                [0.95, 0.30]
            },
            amp: s.level * amp_mul,
            noise: PickNoise {
                rng,
                level: noise_lvl,
                fall: (-1.0
                    / (if ghost {
                        0.0032
                    } else if s.bass {
                        0.0055
                    } else {
                        0.0022
                    } * sr))
                    .exp(),
                lp: [0.0; 2],
                coef: if ghost {
                    [hz(5400.0), hz(950.0)]
                } else if s.bass && slap {
                    [hz(5800.0), hz(1100.0)]
                } else if s.bass {
                    [hz(3600.0), hz(650.0)]
                } else {
                    [hz(6800.0), hz(1600.0)]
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
            glide_from: period,
            glide_pos: 1.0,
            glide_len: 1.0,
            slap_buzz: if slap {
                if s.bass {
                    1.35
                } else {
                    0.85
                }
            } else {
                0.0
            },
            trem_rate: if tremolo { 13.5 / sr } else { 0.0 },
            trem_phase: 0.0,
            trem_template,
            fall_fade: articulation == Articulation::Fall,
            age_samples: 0.0,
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

    /// 振動中の弦を止めずに音程だけ移す(ハンマリング・オン／プリング・オフ／スライド、定理 15.5)
    pub(crate) fn glide_to(&mut self, freq: f32, articulation: Articulation) {
        let sr = self.sample_rate;
        let clamped = if freq.is_finite() {
            freq.clamp(
                sr / (self.mask.saturating_sub(6) as f32).max(16.0),
                0.2 * sr,
            )
        } else {
            220.0
        };
        let target_period = (sr / clamped).clamp(4.0, (self.mask.saturating_sub(6)) as f32);
        let cur = if self.glide_pos < 1.0 {
            self.glide_from + (self.period - self.glide_from) * self.glide_pos
        } else {
            self.period
        };
        self.glide_from = cur;
        self.period = target_period;
        self.glide_pos = 0.0;
        // Legato(ハンマリング/プリング)は素早く 10ms、Portamento(スライド)は 85ms で滑らかに移動
        let dur_s = if articulation == Articulation::Portamento {
            0.085
        } else {
            0.010
        };
        self.glide_len = (dur_s * sr).max(1.0);
        self.bent = true;
        self.released = false;
        self.damp = 0.0;
        self.expr = PitchExpr::new(articulation, sr);
        // ハンマリングの柔らかい指タップ励起 or スライド時の微細なフレット擦過音
        let pull = (0.0022 * sr).max(3.0);
        let tap_speed = if articulation == Articulation::Portamento {
            0.08
        } else {
            0.22
        };
        self.touch = Touch::Pick {
            t: 0.0,
            pull,
            release: (0.0006 * sr).max(1.0),
            k: 0.55 * tap_speed / (pull * pull),
            scrape: 0.0,
            snap: 0.0,
            grip_damp: 0.95,
        };
        self.noise.level = self.noise.level.max(self.off_noise * 1.4);
    }

    /// 外部ピッチカーブを設定する(ポルタメントの曲線が付くときは内部グライドを即完了させ二重グライドを防ぐ)
    pub(crate) fn set_curve(&mut self, curve: &crate::expr::PitchCurve) {
        self.expr.set_curve(curve);
        if !curve.is_empty() {
            self.glide_pos = 1.0;
            self.glide_from = self.period;
        }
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

        // パームミュート / 左手ミュート(GhostNote)の減衰(定理 12.4)
        let pm = p.palm_mute.max(self.art_pm).clamp(0.0, 1.0);
        // 左手ミュート(GhostNote)は乾いたデッド減衰(12ms)にしつつ、ピックの輪郭が残る軽めの LP にする
        let pm_lp = if self.ghost { 0.16 } else { 0.22 * pm * pm };
        let pm_gain = if self.ghost {
            decay_gain(self.period, if spec.bass { 0.020 } else { 0.012 }, sr).min(0.91)
        } else if pm > 1e-4 {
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

        let slap_decay = (-1.0 / (0.055 * sr)).exp();
        self.rlc.settle(&rlc_coeffs);
        let r_half = self.ratio.sqrt();
        let inv_r_half = 1.0 / r_half;
        let max_period = mask.saturating_sub(6) as f32;
        for (i, sample) in out.iter_mut().enumerate() {
            if stop && self.finished() {
                return i;
            }
            let w = self.write;
            self.age_samples += 1.0;

            // トレモロピッキング再励起(定理 15.4: ノート継続中のみ 13.5 Hz で連弾)
            if self.trem_rate > 0.0 && !self.released {
                self.trem_phase += self.trem_rate;
                if self.trem_phase >= 1.0 {
                    self.trem_phase -= 1.0;
                    self.touch = self.trem_template;
                    self.noise.level = self.noise.level.max(self.off_noise * 1.8);
                }
            }
            // トリル: 左手指がフレットへハンマリング／プリングするたびに弦を再励起
            if let Some(hi) = self.expr.trill_state(sr) {
                if hi != self.trill_hi && !self.released {
                    self.trill_hi = hi;
                    self.touch = self.hammer_template;
                }
            }

            // レガート／スライド周期補間(定理 15.5: 常に厳密正値)
            let base_period = if self.glide_pos < 1.0 {
                self.glide_pos = (self.glide_pos + 1.0 / self.glide_len).min(1.0);
                let e = self.glide_pos * (2.0 - self.glide_pos);
                self.glide_from + (self.period - self.glide_from) * e
            } else {
                self.period
            };
            let cur_period = if self.bent {
                (base_period / self.expr.next_ratio(sr)).clamp(4.0, max_period)
            } else {
                base_period
            };

            // 1. 導波路ループ
            let mut x = if self.bent {
                let rest = std::mem::take(&mut self.frac_s);
                [
                    lagrange(&a, w, mask, cur_period * r_half - self.fixed) + rest[0],
                    lagrange(&b, w, mask, cur_period * inv_r_half - self.fixed) + rest[1],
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

            // スラップ奏法のフレット衝突非線形クリップ(定理 15.3: フレット高さを超えた変位のみ縮小受動クリップ)
            if self.slap_buzz > 1e-4 {
                let k = self.slap_buzz;
                let thresh = 0.022;
                for xk in &mut x {
                    let ax = xk.abs();
                    if ax > thresh {
                        let excess = ax - thresh;
                        *xk = xk.signum() * (thresh + excess / (1.0 + k * excess));
                    }
                }
                self.slap_buzz *= slap_decay;
            }

            // 離弦ダンパー + Fall 終端フェード
            let fall_damp = if self.fall_fade && self.age_samples > 0.30 * sr {
                0.96
            } else {
                1.0
            };
            if self.released {
                if self.damp < 0.4 {
                    self.noise.level = self.noise.level.max(self.off_noise);
                }
                self.damp += (1.0 - self.damp) * self.damp_k;
            }
            let damp = (1.0 - self.damp * (1.0 - self.damp_gain)) * fall_damp;

            // 基本減衰 + パームミュート(定理 12.4) + 非正規化数(subnormal)混入防止
            for ((xk, bg), (ls, pms)) in x
                .iter_mut()
                .zip(self.base_gain)
                .zip(self.loss_s.iter_mut().zip(&mut self.pm_s))
            {
                let g = bg * damp * pm_gain;
                *ls = g * (1.0 - self.base_loss) * *xk + self.base_loss * *ls;
                if ls.abs() < 1e-24 {
                    *ls = 0.0;
                }
                let mut y = *ls;
                if pm_lp > 1e-5 {
                    *pms = (1.0 - pm_lp) * y + pm_lp * *pms;
                    if pms.abs() < 1e-24 {
                        *pms = 0.0;
                    }
                    y = *pms;
                }
                *xk = y;
            }

            // ピック 2 段階励振(接触・巻線擦過 → スナップ離脱)を導波路へ直接注入
            let (pi, pf) = self.pos;
            let i0 = w.wrapping_sub(pi) & mask;
            let i1 = w.wrapping_sub(pi + 1) & mask;
            let (push, pick_damp) = self.touch.step(&mut self.pick_rng);
            let give = self.share.map(|s| s * push);
            for (k, line) in [&mut a, &mut b].into_iter().enumerate() {
                line.change(w, |_| x[k] * pick_damp + give[k]);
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

            // ピックエッジ微小空気音とボディ微小共鳴(定理 12.5: 主体のピック音は導波路内励振で生成)
            let hiss = self.noise.next();
            let raw = induced + if self.ghost { 0.35 } else { 0.55 } * hiss;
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
            let y = self.rlc.step_settled(hp) * total_gain;

            *sample = y;
            self.env = y.abs().max(self.env * 0.9995);
            if self.env < SILENT {
                self.released = true;
            }
        }
        // ブロック末尾でフィルタ状態を非正規化数から保護
        self.rlc.flush_denorm();
        for m in &mut self.body {
            m.flush_denorm();
        }
        if self.dc_x.abs() < 1e-24 {
            self.dc_x = 0.0;
        }
        if self.dc_y.abs() < 1e-24 {
            self.dc_y = 0.0;
        }
        if self.prev_flux.abs() < 1e-24 {
            self.prev_flux = 0.0;
        }
        for s in &mut self.frac_s {
            if s.abs() < 1e-24 {
                *s = 0.0;
            }
        }
        for st in &mut self.disp_s[..self.stages] {
            for s in st.iter_mut() {
                if s.abs() < 1e-24 {
                    *s = 0.0;
                }
            }
        }
        if self.env < 1e-24 {
            self.env = 0.0;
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

    #[test]
    fn new_articulations_and_legato_glide_physics() {
        let lp = make_params("les_paul_humbucker", &[("tone", ParamValue::Float(0.9))]);
        let jb = make_params("jazz_bass", &[("tone", ParamValue::Float(0.9))]);

        // 1. ブラッシング (GhostNote): 頭はパーカッシブで、後半はすぐ消える
        let open = render(&lp, 220.0, 0.85, Articulation::Normal, 0.5);
        let ghost = render(&lp, 220.0, 0.85, Articulation::GhostNote, 0.5);
        assert!(rms(&ghost[..2400]) > 0.005);
        assert!(rms(&ghost[12_000..22_000]) < rms(&open[12_000..22_000]) * 0.12);

        // 2. スラップ (Slap): ベースで強いアタックと金属的フレットバズが生まれ、発散しない
        let bass_norm = render(&jb, 82.41, 0.85, Articulation::Normal, 0.5);
        let bass_slap = render(&jb, 82.41, 0.85, Articulation::Slap, 0.5);
        assert!(bass_slap.iter().all(|v| v.is_finite() && v.abs() < 10.0));
        assert!(
            rms(&bass_slap[..4000]) > rms(&bass_norm[..4000]) * 1.05,
            "slap_rms={} norm_rms={}",
            rms(&bass_slap[..4000]),
            rms(&bass_norm[..4000])
        );
        let clank_slap = band_energy(&bass_slap[..6000], 1500.0, 5000.0);
        let clank_norm = band_energy(&bass_norm[..6000], 1500.0, 5000.0);
        assert!(
            clank_slap > clank_norm * 1.5,
            "clank_slap={clank_slap} clank_norm={clank_norm}"
        );

        // 3. ピッキングハーモニクス (PinchHarmonic): 第 3 倍音(660 Hz 付近)が主成分になる
        let pinch = render(&lp, 220.0, 0.9, Articulation::PinchHarmonic, 0.4);
        let e_fund = band_energy(&pinch[2048..14_000], 190.0, 260.0);
        let e_3rd = band_energy(&pinch[2048..14_000], 600.0, 720.0);
        assert!(e_3rd > e_fund * 4.0, "3rd={e_3rd} fund={e_fund}");

        // 4. トレモロピッキング (Tremolo): 長時間でも再励起が持続し有界(定理 15.4)
        let trem = render(&lp, 220.0, 0.85, Articulation::Tremolo, 1.2);
        assert!(trem.iter().all(|v| v.is_finite() && v.abs() < 10.0));
        assert!(rms(&trem[35_000..52_000]) > 0.015);

        // 5. Scoop / Fall / Trill: すべて有限で発散せず、Fall は終端が減衰する
        for art in [Articulation::Scoop, Articulation::Fall, Articulation::Trill] {
            let xs = render(&lp, 220.0, 0.85, art, 0.6);
            assert!(
                xs.iter().all(|v| v.is_finite() && v.abs() < 10.0),
                "{art:?}"
            );
            assert!(rms(&xs[..12_000]) > 0.01, "{art:?}");
        }

        // 6. 真のレガート(ハンマリング／スライド): 振動中の弦を止めずに音程遷移(定理 15.5)
        let mut v = ElectricStringVoice::start(&lp, 220.0, 0.85, Articulation::Normal, SR, 1);
        let mut buf = vec![0.0f32; 4800];
        v.render_block(&lp, &mut buf, false);
        v.glide_to(293.66, Articulation::Legato);
        let mut buf2 = vec![0.0f32; 9600];
        v.render_block(&lp, &mut buf2, false);
        assert!(buf2.iter().all(|x| x.is_finite() && x.abs() < 10.0));
        assert!(rms(&buf2[1000..8000]) > 0.01);
        v.glide_to(329.63, Articulation::Portamento);
        let mut buf3 = vec![0.0f32; 9600];
        v.render_block(&lp, &mut buf3, false);
        assert!(buf3.iter().all(|x| x.is_finite() && x.abs() < 10.0));
        assert!(rms(&buf3[1000..8000]) > 0.01);
    }

    #[test]
    #[ignore = "耳チェック用 Track P 奏法デモWAVリール生成"]
    fn render_track_p_articulation_reels() {
        use crate::acoustic_bow::{AcousticBowParams, AcousticBowVoice};
        use crate::acoustic_perc::{AcousticPercParams, AcousticPercVoice};
        use crate::acoustic_stage::{AcousticPatch, AcousticStage};
        use crate::acoustic_wind::{AcousticWindParams, AcousticWindVoice};
        use crate::analog_comp::{AnalogCompParams, AnalogCompState};
        use crate::pedal_drive::{PedalDriveParams, PedalDriveState};
        use crate::tube_amp::{TubeAmpParams, TubeAmpState};
        use std::io::Write;
        use std::path::PathBuf;

        crate::string_pool::init();
        let out_dir = PathBuf::from(
            std::env::var("GLAUX_SAMPLE_OUT").unwrap_or_else(|_| "target/track_p_samples".into()),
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
            f.write_all(&1u16.to_le_bytes()).unwrap();
            f.write_all(&2u16.to_le_bytes()).unwrap();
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
        let run_amp =
            |model: &str, ov: &[(&str, ParamValue)], di: &[f32]| -> (Vec<f32>, Vec<f32>) {
                let mut map = ParamMap::new();
                map.insert("model".into(), ParamValue::Enum(model.into()));
                for (k, v) in ov {
                    map.insert((*k).into(), v.clone());
                }
                let ap = TubeAmpParams::from_map(&map, SR);
                let mut st = TubeAmpState::default();
                let mut buf = vec![0.0f32; 131_072];
                let mut l = di.to_vec();
                let mut r = di.to_vec();
                for i in (0..di.len()).step_by(256) {
                    let end = (i + 256).min(di.len());
                    st.process_block(&ap, &mut buf, &mut l[i..end], &mut r[i..end]);
                }
                (l, r)
            };
        let render_di = |gp: &ElectricStringParams,
                         evs: &[(f32, f32, u8, f32, Articulation)],
                         total_sec: f32|
         -> Vec<f32> {
            let total = (total_sec * SR) as usize;
            let mut di = vec![0.0f32; total];
            for (idx, &(t0, dur, midi, vel, art)) in evs.iter().enumerate() {
                let start = (t0 * SR) as usize;
                let len = (dur * SR) as usize;
                let end = (start + len + (0.4 * SR) as usize).min(total);
                let note_end = (start + len).min(total);
                if start >= total {
                    continue;
                }
                let mut v =
                    ElectricStringVoice::start(gp, midi_hz(midi), vel, art, SR, idx as u32 + 1);
                let mut tmp = vec![0.0f32; end - start];
                let first = note_end - start;
                v.render_block(gp, &mut tmp[..first], false);
                v.note_off();
                if end > note_end {
                    v.render_block(gp, &mut tmp[first..], false);
                }
                for (i, s) in tmp.iter().enumerate() {
                    di[start + i] += *s;
                }
            }
            di
        };

        // 1. ストラト: 単音ピッキング + ゆったりコードストローク(0.0〜1.55s) → 左手ミュート主体の乾いた 108BPM ファンクカッティング(1.65〜5.6s)
        let strat = make_params(
            "strat_single",
            &[
                ("pickup", ParamValue::Enum("bridge_mid".into())),
                ("pick_hardness", ParamValue::Float(0.72)),
                ("noise_detail", ParamValue::Float(0.70)),
                ("tone", ParamValue::Float(0.88)),
            ],
        );
        let mut cut_evs = Vec::new();
        // 冒頭 0.0〜1.50s: 単音ピッキングとダウン／アップストローク(弦を弾く物理感の確認用)
        for &(t0, dur, m, vel, art) in &[
            (0.00, 0.24, 52u8, 0.88, Articulation::Normal),
            (0.26, 0.24, 59, 0.82, Articulation::Normal),
            (0.52, 0.28, 64, 0.90, Articulation::Accent),
        ] {
            cut_evs.push((t0, dur, m, vel, art));
        }
        // 0.85s ゆっくりダウンストローク(低→高、18ms レイク) / 1.25s アップストローク(高→低、12ms)
        let chord = [56u8, 62, 66, 68]; // E9 上4弦
        for (k, &m) in chord.iter().enumerate() {
            cut_evs.push((0.85 + k as f32 * 0.018, 0.30, m, 0.84, Articulation::Normal));
        }
        for k in 0..chord.len() {
            let idx = chord.len() - 1 - k;
            cut_evs.push((
                1.25 + k as f32 * 0.012,
                0.24,
                chord[idx],
                0.78,
                Articulation::Staccato,
            ));
        }
        // 1.65s〜: 108 BPM(16分 = 0.1389s) 乾いた左手ミュート主体ファンクカッティング
        let step = 60.0 / 108.0 / 4.0;
        let base_t = 1.65;
        for bar in 0..2 {
            let b = base_t + bar as f32 * step * 16.0;
            for (s, art, vel, dur) in [
                (0, Articulation::Staccato, 0.92, 0.052),
                (1, Articulation::GhostNote, 0.86, 0.040),
                (2, Articulation::GhostNote, 0.80, 0.040),
                (3, Articulation::Accent, 0.90, 0.048),
                (4, Articulation::GhostNote, 0.84, 0.040),
                (5, Articulation::GhostNote, 0.78, 0.040),
                (6, Articulation::Scoop, 0.88, 0.072),
                (7, Articulation::GhostNote, 0.80, 0.040),
                (8, Articulation::GhostNote, 0.84, 0.040),
                (9, Articulation::Staccato, 0.92, 0.050),
                (10, Articulation::GhostNote, 0.80, 0.040),
                (11, Articulation::GhostNote, 0.76, 0.040),
                (12, Articulation::Accent, 0.94, 0.054),
                (13, Articulation::GhostNote, 0.82, 0.040),
                (14, Articulation::Fall, 0.88, 0.22),
            ] {
                let t = b + s as f32 * step;
                let upstroke = s % 2 == 1;
                // カッティングはゴーストもアクセントも同じ手首の振り速度(ダウン 9.5ms / アップ 7.5ms)でしっかり弾き抜く
                let rake = if upstroke { 0.0075 } else { 0.0095 };
                for k in 0..chord.len() {
                    let idx = if upstroke { chord.len() - 1 - k } else { k };
                    let v = vel * if upstroke { 0.94 } else { 1.0 };
                    cut_evs.push((t + k as f32 * rake, dur, chord[idx], v, art));
                }
            }
        }
        let di1 = render_di(&strat, &cut_evs, 6.2);
        let (l1, r1) = run_amp(
            "clean_twin",
            &[
                ("gain", ParamValue::Float(0.24)),
                ("treble", ParamValue::Float(0.66)),
                ("mid", ParamValue::Float(0.58)),
                ("bass", ParamValue::Float(0.35)),
                ("cab", ParamValue::Enum("open_2x12".into())),
                ("room_mic", ParamValue::Float(0.03)),
                ("output_db", ParamValue::Float(-1.5)),
            ],
            &di1,
        );
        write_wav(
            &out_dir.join("01_guitar_cutting_brushing_scoop.wav"),
            &l1,
            &r1,
        );

        // 2. メタル・リード(パームミュート刻み + ピッキングハーモニクス + トレモロピッキング + 真のレガート/スライド + トリル)
        let lp = make_params(
            "les_paul_humbucker",
            &[
                ("pickup", ParamValue::Enum("bridge".into())),
                ("tone", ParamValue::Float(0.92)),
            ],
        );
        let mut metal_di = render_di(
            &lp,
            &[
                (0.00, 0.18, 40, 0.95, Articulation::PalmMute),
                (0.20, 0.18, 40, 0.92, Articulation::PalmMute),
                (0.40, 0.18, 40, 0.95, Articulation::PalmMute),
                (0.60, 0.75, 52, 0.98, Articulation::PinchHarmonic),
                (1.45, 0.95, 59, 0.92, Articulation::Tremolo),
                (3.90, 0.95, 64, 0.92, Articulation::Trill),
            ],
            5.4,
        );
        // 2.50〜3.80s: 同一ボイスでの真のハンマリング・スライド連弾(glide_to)
        {
            let mut v =
                ElectricStringVoice::start(&lp, midi_hz(55), 0.92, Articulation::Normal, SR, 99);
            let segs = [
                (0.22, None, Articulation::Normal),
                (0.20, Some(57u8), Articulation::Legato),
                (0.20, Some(59u8), Articulation::Legato),
                (0.24, Some(62u8), Articulation::Portamento),
                (0.35, Some(64u8), Articulation::Legato),
            ];
            let mut cur = (2.50 * SR) as usize;
            for (dur, next_m, art) in segs {
                if let Some(m) = next_m {
                    v.glide_to(midi_hz(m), art);
                }
                let n = (dur * SR) as usize;
                let mut tmp = vec![0.0f32; n];
                v.render_block(&lp, &mut tmp, false);
                for (i, s) in tmp.iter().enumerate() {
                    if cur + i < metal_di.len() {
                        metal_di[cur + i] += *s;
                    }
                }
                cur += n;
            }
            v.note_off();
            let mut tail = vec![0.0f32; (0.25 * SR) as usize];
            v.render_block(&lp, &mut tail, false);
            for (i, s) in tail.iter().enumerate() {
                if cur + i < metal_di.len() {
                    metal_di[cur + i] += *s;
                }
            }
        }
        // TS-Mid ブースター → Modern Highgain
        let mut ped_map = ParamMap::new();
        ped_map.insert("model".into(), ParamValue::Enum("ts_mid".into()));
        ped_map.insert("drive".into(), ParamValue::Float(0.28));
        ped_map.insert("level".into(), ParamValue::Float(0.75));
        let pp = PedalDriveParams::from_map(&ped_map, SR);
        let mut pst = PedalDriveState::default();
        let mut metal_boosted = metal_di.clone();
        for s in &mut metal_boosted {
            (*s, _) = pst.process(&pp, *s, *s);
        }
        let (l2, r2) = run_amp(
            "modern_highgain",
            &[
                ("gain", ParamValue::Float(0.72)),
                ("cab", ParamValue::Enum("v30_4x12".into())),
                ("output_db", ParamValue::Float(-3.0)),
            ],
            &metal_boosted,
        );
        write_wav(
            &out_dir.join("02_guitar_metal_pinch_tremolo_legato.wav"),
            &l2,
            &r2,
        );

        // 3. スラップベース(サム + プル + ゴースト + しゃくり) → 1176 FET → Bass SVT
        let jb = make_params(
            "jazz_bass",
            &[
                ("pickup", ParamValue::Enum("both".into())),
                ("tone", ParamValue::Float(0.95)),
            ],
        );
        let mut bass_evs = Vec::new();
        for bar in 0..2 {
            let b = bar as f32 * 2.0;
            for &(off, dur, midi, vel, art) in &[
                (0.00, 0.22, 28u8, 0.96, Articulation::Slap), // Low E thumb
                (0.25, 0.10, 28, 0.72, Articulation::GhostNote), // Dead slap
                (0.375, 0.20, 40, 0.95, Articulation::Slap),  // Octave E pop
                (0.625, 0.10, 28, 0.70, Articulation::GhostNote),
                (0.75, 0.22, 31, 0.92, Articulation::Slap), // G thumb
                (1.00, 0.20, 43, 0.96, Articulation::Slap), // G pop
                (1.25, 0.10, 28, 0.72, Articulation::GhostNote),
                (1.375, 0.24, 33, 0.92, Articulation::Scoop), // A scoop
                (1.625, 0.24, 45, 0.95, Articulation::Slap),  // A pop
            ] {
                bass_evs.push((b + off, dur, midi, vel, art));
            }
        }
        let mut bass_di = render_di(&jb, &bass_evs, 4.5);
        let mut comp_map = ParamMap::new();
        comp_map.insert("model".into(), ParamValue::Enum("fet_1176".into()));
        comp_map.insert("input_db".into(), ParamValue::Float(8.0));
        comp_map.insert("ratio".into(), ParamValue::Float(8.0));
        let cp = AnalogCompParams::from_map(&comp_map, SR);
        let mut cst = AnalogCompState::default();
        for s in &mut bass_di {
            (*s, _) = cst.process(&cp, *s, *s);
        }
        let (l3, r3) = run_amp(
            "bass_svt",
            &[
                ("gain", ParamValue::Float(0.38)),
                ("cab", ParamValue::Enum("bass_8x10".into())),
                ("output_db", ParamValue::Float(-2.0)),
            ],
            &bass_di,
        );
        write_wav(&out_dir.join("03_bass_slap_thumb_pop_ghost.wav"), &l3, &r3);

        // 4. アコースティック生楽器 3種(ヴァイオリン通常→左手指トレモロ/トリル→右手弓トレモロ→バルトークピチカート→人工フラジオ、サックス、スネア)
        let total4 = (9.0 * SR) as usize;
        let mut l4 = vec![0.0f32; total4];
        let mut r4 = vec![0.0f32; total4];
        let mut stage = AcousticStage::new(SR);

        // 4a. ヴァイオリン (0.0〜4.25s): 通常弓 → 左手指トレモロ/トリル(高速ハンマリング) → 右手弓トレモロ → バルトークピチカート → 人工フラジオレット
        {
            let mut m = ParamMap::new();
            m.insert("model".into(), ParamValue::Enum("violin".into()));
            let bp = AcousticBowParams::from_map(&m);
            let mut mid = vec![0.0f32; total4];
            let mut side = vec![0.0f32; total4];
            for &(t0, dur, midi, vel, art) in &[
                (0.00, 0.55, 69u8, 0.80, Articulation::Normal),
                (0.62, 1.15, 69, 0.82, Articulation::Trill),
                (1.88, 0.90, 69, 0.82, Articulation::Tremolo),
                (2.88, 0.45, 69, 0.92, Articulation::Slap),
                (3.42, 0.72, 69, 0.85, Articulation::PinchHarmonic),
            ] {
                let s0 = (t0 * SR) as usize;
                let n = (dur * SR) as usize;
                let e = (s0 + n + (0.3 * SR) as usize).min(total4);
                let mut v = AcousticBowVoice::start(&bp, midi_hz(midi), vel, art, SR, 5);
                let (mut a, mut b) = (vec![0.0f32; e - s0], vec![0.0f32; e - s0]);
                v.render_block(&bp, &mut a[..n], &mut b[..n], false);
                v.note_off();
                v.render_block(&bp, &mut a[n..], &mut b[n..], false);
                for i in 0..(e - s0) {
                    mid[s0 + i] += a[i];
                    side[s0 + i] += b[i];
                }
            }
            stage.follow(AcousticPatch::Bow(bp), 0.0, 0);
            stage.process_block(&mut mid, &mut side);
            for i in 0..total4 {
                l4[i] += mid[i] + side[i];
                r4[i] += mid[i] - side[i];
            }
            stage.reset();
        }
        // 4b. サックス (4.35〜6.65s)
        {
            let mut m = ParamMap::new();
            m.insert("model".into(), ParamValue::Enum("saxophone".into()));
            let wp = AcousticWindParams::from_map(&m);
            let mut mid = vec![0.0f32; total4];
            let mut side = vec![0.0f32; total4];
            for &(t0, dur, midi, vel, art) in &[
                (4.35, 0.65, 62u8, 0.85, Articulation::Scoop),
                (5.10, 0.75, 65, 0.88, Articulation::Tremolo),
                (5.95, 0.75, 67, 0.88, Articulation::Fall),
            ] {
                let s0 = (t0 * SR) as usize;
                let n = (dur * SR) as usize;
                let e = (s0 + n + (0.2 * SR) as usize).min(total4);
                let mut v = AcousticWindVoice::start(&wp, midi_hz(midi), vel, art, SR, 7);
                let (mut a, mut b) = (vec![0.0f32; e - s0], vec![0.0f32; e - s0]);
                v.render_block(&wp, &mut a[..n], &mut b[..n], false);
                v.note_off();
                v.render_block(&wp, &mut a[n..], &mut b[n..], false);
                for i in 0..(e - s0) {
                    mid[s0 + i] += a[i];
                    side[s0 + i] += b[i];
                }
            }
            stage.follow(AcousticPatch::Wind(wp), 0.0, 0);
            stage.process_block(&mut mid, &mut side);
            for i in 0..total4 {
                l4[i] += mid[i] + side[i];
                r4[i] += mid[i] - side[i];
            }
            stage.reset();
        }
        // 4c. スネア (6.85〜8.9s): ゴースト → リムショット → ロール
        {
            let mut m = ParamMap::new();
            m.insert("model".into(), ParamValue::Enum("snare_drum".into()));
            let pp = AcousticPercParams::from_map(&m);
            let mut mid = vec![0.0f32; total4];
            let mut side = vec![0.0f32; total4];
            for (idx, &(t0, dur, vel, art)) in [
                (6.85, 0.14, 0.85, Articulation::GhostNote),
                (7.01, 0.14, 0.85, Articulation::GhostNote),
                (7.17, 0.25, 0.92, Articulation::Slap),
                (7.50, 0.14, 0.85, Articulation::GhostNote),
                (7.67, 0.95, 0.88, Articulation::Tremolo),
            ]
            .iter()
            .enumerate()
            {
                let s0 = (t0 * SR) as usize;
                let n = (dur * SR) as usize;
                let e = (s0 + n + (0.3 * SR) as usize).min(total4);
                let mut v =
                    AcousticPercVoice::start(&pp, midi_hz(38), vel, art, SR, idx as u32 + 11);
                let (mut a, mut b) = (vec![0.0f32; e - s0], vec![0.0f32; e - s0]);
                v.render_block(&pp, &mut a[..n], &mut b[..n], false);
                v.note_off();
                v.render_block(&pp, &mut a[n..], &mut b[n..], false);
                for i in 0..(e - s0) {
                    mid[s0 + i] += a[i];
                    side[s0 + i] += b[i];
                }
            }
            stage.follow(AcousticPatch::Perc(pp), 0.0, 0);
            stage.process_block(&mut mid, &mut side);
            for i in 0..total4 {
                l4[i] += mid[i] + side[i];
                r4[i] += mid[i] - side[i];
            }
        }
        write_wav(
            &out_dir.join("04_acoustic_bow_wind_perc_techniques.wav"),
            &l4,
            &r4,
        );
        println!("Track P demo reels written to {}", out_dir.display());
    }
}
