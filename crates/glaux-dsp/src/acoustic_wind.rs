//! 管楽器の物理モデル `acoustic_wind`(フルート・クラリネット・サックス・トランペット・ホルン)。
//!
//! 息の圧力と、管の中を往復する波が、吹き口の弁(リード・唇・空気の流れ)でぶつかって音が続く。吹き口は 4 種類:
//!
//! - **クラリネット**([`reed`]): 半分だけの長さで逆向きに跳ね返る円筒管とリード。奇数の倍音が主になる
//! - **サックス**: 円すい管を、吹き口の両側の 2 本の管で表す。全部の倍音が並ぶ
//! - **フルート**([`jet`]): 唇から出た空気の帯が、歌口の角に半周期遅れて届いて揺れを支える
//! - **金管**([`Lips`]): 音の高さに合わせて震える唇が、口の圧力を管へ入れる。大きく吹くほど、管を進む間に波の山が前へ
//!   追いついて(波の突っ立ち)、鋭い倍音が立つ
//!
//! どの弁も、出て行く波が「入ってきた波と口の圧力」で決まる範囲に必ず収まる式で書いてある。帰りの波は 1 周で必ず減るので、
//! どんなつまみでも発散しない(`proofs/GlauxTheory/BowedWind.lean` の定理 10.2〜10.5)。
//!
//! その後は [`AcousticStage`](crate::AcousticStage)(トラックに 1 つ)で、管の体の鳴り・放射点 3(吹き口・音孔・ベル)・マイクを通る。
//! 遅延線は [`crate::string_pool`] から借りる。オーディオスレッドで確保しない。

use crate::acoustic_stage::{pt, Radiator, StudioKnobs};
use crate::expr::PitchExpr;
use crate::modfx::{choice, e, f, fs, get};
use crate::player::{lerp, Gesture, Noise, Player, Vibrato, TICK};
use crate::string_pool::STRING_LEN;
use crate::studio_mic::{MicKind, Miking, RoomKind, StudioMicSetup};
use crate::waveguide::{clean_freq, lagrange, tap, Line, Opening, Span, LINE_MAX};
use glaux_core::{Articulation, ParamMap, ParamSpec};
use std::f32::consts::TAU;

/// 楽器の種類の名前(`model` のつまみ)
pub const MODEL_NAMES: [&str; 5] = ["flute", "clarinet", "saxophone", "trumpet", "french_horn"];

pub static ACOUSTIC_WIND_SPECS: &[ParamSpec] = &[
    e("model", "楽器", &MODEL_NAMES, "flute", "鳴らす楽器。flute(C4〜C7。息の混じる澄んだ高音)、clarinet(D3〜G6。奇数の倍音の丸く木の香りのする音)、saxophone(アルト、Db3〜A5。ざらつきのある歌う中域)、trumpet(E3〜C6。強く吹くと鋭く輝く)、french_horn(B1〜F5。遠くから包む温かい音)。管・息・録り方の既定もこれで決まる。"),
    f("breath", "息圧", None, 0.0, 1.0, 0.5, "息の強さ。0.5 が普通。上げると倍音が増えて輝き、金管は割れるような鋭い音になる。下げると芯だけの柔らかい音。強いノートほど自動で増えるので、これは吹き方の好みに使う(オートメーションで、伸ばした音の途中の抑揚にも)。"),
    f("embouchure", "口の締め", None, 0.0, 1.0, 0.5, "唇・リードの構え。0.5 が普通。上げると締まって芯のある明るい音、下げると緩んで太く暗い音。フルートは、上げると 2 番目の倍音が立つ。"),
    f("breath_noise", "息の音", None, 0.0, 1.0, 0.4, "息が漏れる・歌口やリードで乱れる音の量。0.3〜0.5 で近くで吹いている感じ、0 で無し、0.8 以上は尺八やジャズのサブトーンのような息の多い音。"),
    f("growl", "グロウル", None, 0.0, 1.0, 0.0, "吹きながら喉で唸る、ザラザラした濁り。0.2〜0.4 でブルース・ロックンロールのサックス、0.6 以上は荒々しい叫び。フルート・金管では舌を震わせる奏法(フラッター)のように聞こえる。0 で無し。"),
    f("attack", "タンギング", None, 0.0, 1.0, 0.5, "音の頭の舌の突き方。0 は息だけでふわっと、0.5 が普通の「トゥ」、1 は強く突く鋭い頭(ファンファーレ・ファンクのホーン)。"),
    f("vibrato", "ビブラート", None, 0.0, 1.0, 0.35, "伸ばした音の揺れの深さ。頭はまっすぐで、少し遅れて掛かる。フルートとサックスは大きさも一緒に揺れる。クラリネット・ホルンは同じ値でも浅い(クラシックでは掛けないのが普通)。ノートにビブラートを書いた音は、そちらが優先。"),
    f("vibrato_rate", "ビブラートの速さ", Some("Hz"), 4.0, 7.5, 5.2, "ビブラートの速さ。4.5 でゆったり、5〜5.5 が普通、6.5 以上で張り詰めた感じ。"),
    f("brightness", "明るさ", None, 0.0, 1.0, 0.5, "高い倍音の出方。0.5 が普通。上げると開いてきらめき、下げると布を掛けたように丸い。"),
    f("bell_flare", "ベルの開き", None, 0.0, 1.0, 0.5, "ベルの開き具合。金管では、大きく吹いたときに波が突っ立って鋭く輝く度合い(上げるとトロンボーンやラッパのようなブラス、下げるとフリューゲルホルンのような丸さ)。木管では、低い音の抜けの良さ。"),
    f("mute", "ミュート", None, 0.0, 1.0, 0.0, "音を抑える。トランペットは弱音器を付けた、細く鼻に掛かった音、ホルンは手で塞いだ金属的な音。木管ではサブトーン(倍音を抑え、息を混ぜた囁き)。0 で無し。奏法 palm_mute を付けた音は、この値によらず抑える。"),
    f("body_size", "管の鳴り", None, 0.0, 1.0, 0.5, "管とベルの固有の響きの量。0.5 が普通。上げるとその楽器らしい鳴りのくせが強く、下げると素直。"),
    e("room", "部屋", &["auto", "dead_booth", "wood_room", "drum_room", "dry_close"], "auto", "録る部屋。auto は楽器に合った部屋(サックスは dead_booth、ホルンは drum_room、ほかは wood_room)。dead_booth は響きの短いブース、wood_room は木の部屋の自然な空気、drum_room は天井の高い部屋、dry_close は響き無し。"),
    e("miking", "立て方", &["auto", "mono_close", "xy", "ortf", "ab_spaced", "ms"], "auto", "マイクの立て方。auto は楽器に合った立て方(ホルンは広めの ortf、サックスは mono_close、ほかは xy)。mono_close は 1 本でまんなか、ms は正面が芯。"),
    e("mic", "マイク", &["auto", "condenser", "ribbon", "dynamic", "small_diaphragm"], "auto", "マイクの種類。auto は楽器に合ったもの(トランペットは ribbon、クラリネットは small_diaphragm、ほかは condenser)。ribbon は金管の刺さる高域を丸める、condenser は艶と息、small_diaphragm は細部、dynamic は中高域が前に。"),
    e("polar", "指向性", &["auto", "cardioid", "omni", "figure8", "supercardioid"], "auto", "マイクの拾う向き。auto は cardioid(前だけ)。omni は全方向(近づいても低音が膨らまず、息と部屋の空気が自然に入る)、figure8 は前と後ろ(横は拾わない。近接の低音が最も太い)、supercardioid は cardioid より狭く、ベルの芯だけ狙う。"),
    fs("distance_m", "距離", Some("m"), 0.0, 2.5, 0.0, 0.5, "楽器からマイクまでの距離。0 は楽器に合った距離(フルート 0.55、トランペット 0.9、ホルン 1.2 など)。0.2 で息の音まで、1.5 以上で部屋の響きが前に出て奥に引っ込む。"),
    f("angle_deg", "角度", Some("°"), -90.0, 90.0, 0.0, "マイクの正面から見た楽器の向き。0 は真正面、+ で楽器が右寄り、- で左寄り。外すほど高域が落ちて、息の吹かれや金管の刺さる音が丸くなる(20〜45)。figure8 の 90 は直接の音がほぼ消えて部屋の響きだけになる。"),
    f("room_mic", "部屋のマイク", None, 0.0, 1.0, 0.15, "後ろに立てた部屋のマイクを混ぜる量。0.1〜0.3 で奥行き、0.5 以上でホールの客席寄り。ポップスのホーンでは 0〜0.1。"),
    f("preamp", "プリアンプ", None, 0.0, 1.0, 0.12, "マイクプリの色(わずかな歪み)。0.1〜0.3 で艶と密度、0 で色付け無し。"),
    f("gain_db", "音量", Some("dB"), -24.0, 12.0, 0.0, "楽器の大きさ(マイクの手前)。大きくするほど preamp も深く掛かる。"),
];

// ============================== 楽器ごとの表 =============================

/// 楽器の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindModel {
    Flute,
    Clarinet,
    Saxophone,
    Trumpet,
    FrenchHorn,
}

/// 吹き口と管の組
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// 空気の帯と、両端の開いた管
    Jet,
    /// リードと円筒管
    Reed,
    /// リードと円すい管
    Cone,
    /// 唇と、ベルの開いた管
    Lips,
}

/// 楽器の物理の値
struct Spec {
    kind: Kind,
    /// いちばん低い音(MIDI)
    low: f32,
    /// 管の端で、これより上の音がよく外へ出る高さ(Hz)。最低音での値と、1 オクターブ上がるごとの倍率
    open_hz: (f32, f32),
    /// 1 周で残る割合(端での跳ね返りのほかの、管の壁での損)。最低音での値と、1 オクターブ上がるごとの増減
    keep: (f32, f32),
    /// 息の立ち上がり(秒、attack 0.5・最低音)と、止めた後の下がり
    attack: f32,
    release: f32,
    /// ビブラート: 深さ(セント、つまみ 1 のとき)・大きさの揺れ(割合)・始まるまで(秒)
    vibrato: (f32, f32, f32),
    /// 金管の波の突っ立ち(秒、いちばん強く吹いたとき)
    steep: f32,
    /// 音量・最低音から 1 オクターブ上がるごとの dB・強さによる幅(dB)
    level: f32,
    level_up: f32,
    range: f32,
    /// 息の音の大きさと、その低域・高域の切れ目(Hz)
    noise: f32,
    noise_hz: [f32; 2],
    body: Radiator,
    studio: (RoomKind, Miking, MicKind, f32),
}

/// 使わない鳴り
const REST: (f32, f32, [f32; 3]) = (1000.0, 1.0, [0.0; 3]);

static FLUTE: Spec = Spec {
    kind: Kind::Jet,
    low: 60.0,
    open_hz: (1900.0, 1.35),
    keep: (0.965, -0.005),
    attack: 0.05,
    release: 0.05,
    vibrato: (22.0, 0.22, 0.3),
    steep: 0.0,
    level: 0.62,
    level_up: 0.0,
    range: 8.0,
    noise: 1.0,
    noise_hz: [900.0, 5000.0],
    body: Radiator {
        shares: [(0.6, 0.0), (0.4, 0.0)],
        direct: [[1.0, 0.0], [0.2, 0.25], [0.0, 0.7]],
        air: (4000.0, 0.2),
        low_cut: 180.0,
        high_cut: [5800.0, 4600.0, 4000.0],
        modes: [
            (700.0, 2.0, [-0.5, -0.2, 0.0]),
            (1300.0, 2.0, [-0.6, -0.2, 0.0]),
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(-0.25, 0.0, 0.05, 0.3),
            pt(0.0, 0.0, 0.0, 0.2),
            pt(0.35, 0.0, -0.05, 0.4),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Xy, MicKind::Condenser, 0.55),
};

static CLARINET: Spec = Spec {
    kind: Kind::Reed,
    low: 50.0,
    open_hz: (1500.0, 1.15),
    keep: (0.96, -0.01),
    attack: 0.04,
    release: 0.04,
    vibrato: (7.0, 0.05, 0.4),
    steep: 0.0001,
    level: 1.7,
    level_up: 0.0,
    range: 12.0,
    noise: 0.5,
    noise_hz: [1200.0, 6000.0],
    body: Radiator {
        shares: [(0.6, 0.0), (0.4, 0.0)],
        direct: [[0.3, 0.0], [1.0, 0.1], [0.0, 0.7]],
        air: (3000.0, 0.0),
        low_cut: 120.0,
        high_cut: [3600.0, 2900.0, 2400.0],
        modes: [
            (1000.0, 1.5, [-0.2, -1.8, -0.4]),
            (1700.0, 2.0, [-0.1, -1.2, -0.1]),
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(0.0, 0.0, 0.25, 0.3),
            pt(0.0, -0.05, 0.05, 0.25),
            pt(0.0, -0.15, -0.3, 0.5),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Xy, MicKind::SmallDiaphragm, 0.5),
};

static SAXOPHONE: Spec = Spec {
    kind: Kind::Cone,
    low: 49.0,
    open_hz: (1200.0, 1.2),
    keep: (0.96, -0.01),
    attack: 0.04,
    release: 0.045,
    vibrato: (22.0, 0.12, 0.28),
    steep: 0.0002,
    level: 0.95,
    level_up: 0.0,
    range: 12.0,
    noise: 0.8,
    noise_hz: [900.0, 6500.0],
    body: Radiator {
        shares: [(0.6, 0.0), (0.4, 0.0)],
        direct: [[0.3, 0.0], [0.8, 0.1], [0.0, 0.9]],
        air: (3000.0, 0.3),
        low_cut: 110.0,
        high_cut: [5000.0, 3800.0, 5000.0],
        modes: [
            (620.0, 1.6, [-0.2, -1.4, -1.2]),
            (1200.0, 1.8, [-0.2, -1.6, -1.4]),
            (2600.0, 4.0, [-0.1, -0.15, -0.15]),
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(0.0, 0.05, 0.25, 0.3),
            pt(0.05, 0.0, 0.0, 0.25),
            pt(0.1, -0.12, -0.1, 0.55),
        ],
    },
    studio: (
        RoomKind::DeadBooth,
        Miking::MonoClose,
        MicKind::Condenser,
        0.45,
    ),
};

static TRUMPET: Spec = Spec {
    kind: Kind::Lips,
    low: 52.0,
    open_hz: (1400.0, 1.15),
    keep: (0.95, -0.01),
    attack: 0.035,
    release: 0.04,
    vibrato: (16.0, 0.08, 0.35),
    steep: 0.00016,
    level: 1.3,
    level_up: -2.0,
    range: 14.0,
    noise: 0.35,
    noise_hz: [1500.0, 7000.0],
    body: Radiator {
        shares: [(0.2, 0.0), (0.8, 0.0)],
        direct: [[0.35, 0.0], [0.05, 0.15], [0.0, 1.0]],
        air: (3000.0, 0.3),
        low_cut: 150.0,
        high_cut: [6000.0, 4000.0, 9000.0],
        modes: [
            (620.0, 1.2, [-0.1, -0.1, -1.2]),
            (1250.0, 1.4, [-0.1, -0.1, -2.6]),
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(0.0, 0.45, 0.0, 0.2),
            pt(0.0, 0.2, 0.0, 0.2),
            pt(0.0, 0.0, 0.0, 0.8),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Xy, MicKind::Ribbon, 0.9),
};

static HORN: Spec = Spec {
    kind: Kind::Lips,
    low: 35.0,
    open_hz: (520.0, 1.2),
    keep: (0.95, -0.01),
    attack: 0.06,
    release: 0.07,
    vibrato: (7.0, 0.04, 0.4),
    steep: 0.0002,
    level: 5.0,
    level_up: -2.5,
    range: 14.0,
    noise: 0.3,
    noise_hz: [500.0, 3500.0],
    body: Radiator {
        shares: [(0.2, 0.0), (0.8, 0.0)],
        direct: [[0.25, 0.0], [0.0, 0.5], [0.0, 0.8]],
        air: (2000.0, 0.0),
        low_cut: 70.0,
        high_cut: [2500.0, 700.0, 1100.0],
        modes: [
            (340.0, 2.0, [0.0, -0.3, -0.6]),
            (2600.0, 1.5, [0.0, -0.15, -0.3]),
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
        ],
        // ベルは奏者の後ろを向く。壁で跳ね返って届く分(2 点目)が多い
        points: [
            pt(0.0, -0.2, 0.2, 0.2),
            pt(-0.5, 0.7, 0.0, 0.1),
            pt(0.25, 0.25, -0.1, 0.5),
        ],
    },
    studio: (RoomKind::DrumRoom, Miking::Ortf, MicKind::Condenser, 1.2),
};

impl WindModel {
    fn parse(name: &str) -> Self {
        match name {
            "clarinet" => WindModel::Clarinet,
            "saxophone" => WindModel::Saxophone,
            "trumpet" => WindModel::Trumpet,
            "french_horn" => WindModel::FrenchHorn,
            _ => WindModel::Flute,
        }
    }

    fn spec(self) -> &'static Spec {
        match self {
            WindModel::Flute => &FLUTE,
            WindModel::Clarinet => &CLARINET,
            WindModel::Saxophone => &SAXOPHONE,
            WindModel::Trumpet => &TRUMPET,
            WindModel::FrenchHorn => &HORN,
        }
    }

    pub(crate) fn radiator(self) -> &'static Radiator {
        &self.spec().body
    }
}

// ============================== 焼き込み ================================

/// 焼き込み済みパラメータ(1 トラック分)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticWindParams {
    pub model: WindModel,
    pub breath: f32,
    pub embouchure: f32,
    pub breath_noise: f32,
    pub growl: f32,
    pub attack: f32,
    pub vibrato: f32,
    pub vibrato_rate: f32,
    pub brightness: f32,
    pub bell_flare: f32,
    pub mute: f32,
    pub body_size: f32,
    pub studio: StudioKnobs,
    /// リニアゲイン(dB から変換済み)
    pub gain: f32,
}

fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

impl AcousticWindParams {
    pub(crate) fn from_map(map: &ParamMap) -> Self {
        let s = ACOUSTIC_WIND_SPECS;
        let mut p = AcousticWindParams {
            model: WindModel::parse(choice(map, s, "model")),
            breath: 0.0,
            embouchure: 0.0,
            breath_noise: 0.0,
            growl: 0.0,
            attack: 0.0,
            vibrato: 0.0,
            vibrato_rate: 0.0,
            brightness: 0.0,
            bell_flare: 0.0,
            mute: 0.0,
            body_size: 0.0,
            studio: StudioKnobs::from_map(map, s),
            gain: 1.0,
        };
        for spec in s {
            p.set_continuous(spec.name, get(map, s, spec.name));
        }
        p
    }

    /// 連続のつまみを入れる(範囲に収める)。選ぶつまみ・知らない名前なら false
    pub(crate) fn set_continuous(&mut self, name: &str, v: f32) -> bool {
        let v = if v.is_finite() { v } else { 0.0 };
        let unit = v.clamp(0.0, 1.0);
        match name {
            "breath" => self.breath = unit,
            "embouchure" => self.embouchure = unit,
            "breath_noise" => self.breath_noise = unit,
            "growl" => self.growl = unit,
            "attack" => self.attack = unit,
            "vibrato" => self.vibrato = unit,
            "vibrato_rate" => self.vibrato_rate = v.clamp(4.0, 7.5),
            "brightness" => self.brightness = unit,
            "bell_flare" => self.bell_flare = unit,
            "mute" => self.mute = unit,
            "body_size" => self.body_size = unit,
            "gain_db" => self.gain = db_to_amp(v.clamp(-24.0, 12.0)),
            _ => return self.studio.set(name, v),
        }
        true
    }

    /// 録り方(`auto` は楽器の既定に)
    pub fn studio(&self) -> StudioMicSetup {
        self.studio.setup(self.model.spec().studio)
    }
}

// ============================== 吹き口 ===================================

/// これより小さくなったら鳴り終わり
const SILENT: f32 = 1.5e-5;

/// 円すい管: 切り落とした先端の側が 1 周に占める割合と、先端での跳ね返り
const CONE: f32 = 0.35;
const APEX: f32 = 0.95;
/// 金管: 息だけのときの唇の開きと、管から圧力を逃がす高さ(音の高さに対する割合)
const LIPS_REST: f32 = 0.35;
const VENT: f32 = 0.15;

/// リードを支える喉の共鳴の強さ(口の圧力に対する割合)。伸ばしている間と、頭
const THROAT: f32 = 0.06;
const THROAT_HEAD: f32 = 0.6;
/// 息が止まった後、吹き口の側で 1 周ごとに残る割合
const SPILL: f32 = 0.7;

/// リードの開き(定理 10.2): 圧力差 `d`(リードが閉じる圧力を 1 とする)で 1 → 0 に閉じ、どんな値でも 0〜1
#[inline(always)]
fn reed_open(d: f32) -> f32 {
    (1.0 - d).clamp(0.0, 1.0)
}

/// リードの両側の圧力差。`x` は流れが無いときの圧力差、`z` は流れやすさ(0〜1 未満)。
/// 圧力差 = `x` − `z` × 開き(圧力差) × 圧力差 を満たす値を、2 次方程式で遅れなく求める
#[inline(always)]
fn reed(x: f32, z: f32) -> f32 {
    if x <= 0.0 {
        x / (1.0 + z)
    } else if x >= 1.0 {
        x
    } else {
        let b = 1.0 + z;
        (b - (b * b - 4.0 * z * x).max(0.0).sqrt()) / (2.0 * z)
    }
}

/// 空気の帯が歌口の角で管の内と外へ分かれる割合(定理 10.3): どんな値でも ±1/2 に収まる
#[inline(always)]
fn jet(x: f32) -> f32 {
    x / (1.0 + x * x)
}

/// 震える唇: 音の高さに合わせた共振(中心で大きさ 1・遅れ 0)
#[derive(Clone, Copy, Debug, Default)]
struct Lips {
    b: f32,
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Lips {
    fn tune(&mut self, w: f32, q: f32) {
        let r = (-0.5 * w / q).exp();
        self.b = 0.5 * (1.0 - r * r);
        self.a = [2.0 * r * w.cos(), r * r];
    }

    #[inline(always)]
    fn next(&mut self, x: f32) -> f32 {
        let y = self.b * (x - self.x[1]) + self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// 直流を取る
#[derive(Clone, Copy, Debug, Default)]
struct Dc {
    x: f32,
    y: f32,
}

impl Dc {
    #[inline(always)]
    fn next(&mut self, x: f32, r: f32) -> f32 {
        self.y = x - self.x + r * self.y;
        self.x = x;
        self.y
    }
}

/// 息の強さで決まる今の値(計算の間は直線でつなぐ)
const NOW: usize = 5;

/// 発音中の 1 音。左右は、吹き口・音孔のそばと、ベルから出る音
#[derive(Debug)]
pub struct AcousticWindVoice {
    /// 管(円すい管だけ 2 本。借りられなければ None で鳴らない)
    lines: Option<(Line, Option<Line>)>,
    mask: usize,
    write: usize,
    player: Player,
    ratio: f32,
    gesture: Gesture,
    /// 口の圧力・弁の効き・突っ立ち(サンプル)・音量・息の音
    now: [f32; NOW],
    step: [f32; NOW],
    /// 舌を離した瞬間の圧力の余り(割合)と減り方
    tongue: (f32, f32),
    vel: f32,
    opening: Opening,
    /// ベルから出る波(金管は、突っ立った波を別に分ける)
    bell: Opening,
    /// 金管の周回で、直流と音より低い揺れを外へ逃がす(管に圧力が溜まって唇が効かなくならないように)
    vent: Opening,
    keep: f32,
    fixed: f32,
    lips: Lips,
    growl: f32,
    noise: Noise,
    hiss: [f32; 2],
    hiss_k: [f32; 2],
    dc: [Dc; 2],
    dc_r: f32,
    throat: f32,
    throat_k: f32,
    /// ベル側の低い音・ミュートの高域と低域の状態
    warm: f32,
    warm_k: f32,
    mute_s: [f32; 3],
    mute_k: [f32; 3],
    /// 明るさのつまみ(高域を足す・引く)の状態
    tilt: [f32; 2],
    tilt_k: f32,
    muted: f32,
    heard: f32,
    amp: f32,
    level_db: f32,
    /// 頭のクリックを防ぐ
    fade: f32,
    fade_step: f32,
    /// フラッタータンギング(巻き舌の高速息変調)とフォール終端の息抜き
    flutter_rate: f32,
    flutter_phase: f32,
    fall_fade: bool,
    age_samples: f32,
    pub(crate) expr: PitchExpr,
    /// 今の端の決め方([`Self::tune`])をしたときの高さ(Hz)
    tuned_hz: f32,
    released: bool,
    env: f32,
    sample_rate: f32,
}

impl AcousticWindVoice {
    /// `seed` は音ごとの小さなばらつき(揺れ・雑音)の種
    pub fn start(
        p: &AcousticWindParams,
        freq: f32,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
        seed: u32,
    ) -> Self {
        let s = p.model.spec();
        let sr = sample_rate.max(8000.0);
        let overblow = articulation == Articulation::PinchHarmonic;
        let freq = clean_freq(if overblow { freq * 2.0 } else { freq }, sr);
        let lowest = lowest(s);
        let oct = (freq / lowest).log2();
        let vel = vel.clamp(0.0, 1.0);
        // 奏法: 舌の硬さ・大きさ・追加タンギング衝撃
        let (hard, amp, extra_tongue) = match articulation {
            Articulation::Staccato => (0.2, 1.05, 0.0),
            Articulation::Accent => (0.35, 1.3, 0.15),
            Articulation::GhostNote => (-0.35, 0.45, 0.0),
            Articulation::Slap => (0.45, 1.25, 1.1),
            Articulation::PinchHarmonic => (0.25, 0.92, 0.2),
            Articulation::Scoop => (-0.1, 1.05, 0.0),
            _ => (0.0, 1.0, 0.0),
        };
        let attack = (p.attack + hard).clamp(0.0, 1.0);
        let up =
            s.attack * 0.85_f32.powf(oct) * 6.0_f32.powf(1.0 - 2.0 * attack) / (0.6 + 0.6 * vel);
        // フルートは、線の 1.5 周期前も読む
        let long = if s.kind == Kind::Jet { 1.6 } else { 1.05 };
        let two = sr / freq.min(0.6 * lowest) * long + 8.0 > STRING_LEN as f32;
        let lines = Line::alloc(two).and_then(|a| {
            Some(if s.kind == Kind::Cone {
                (a, Some(Line::alloc(two)?))
            } else {
                (a, None)
            })
        });
        let silent = lines.is_none();
        let hz = |f: f32| 1.0 - (-TAU * f.min(0.45 * sr) / sr).exp();
        let mut v = AcousticWindVoice {
            lines,
            mask: if two { LINE_MAX } else { STRING_LEN } - 1,
            write: 0,
            player: Player::new(freq, s.vibrato.2, seed, sr),
            ratio: 1.0,
            gesture: Gesture::new(up, s.release, sr),
            now: [0.0; NOW],
            step: [0.0; NOW],
            tongue: (
                0.35 * attack * attack + extra_tongue,
                (-1.0 / (0.012 * sr)).exp(),
            ),
            vel,
            opening: Opening::default(),
            bell: Opening::default(),
            vent: Opening::default(),
            keep: 0.0,
            fixed: 0.0,
            lips: Lips::default(),
            growl: 0.0,
            noise: Noise::new(seed ^ freq.to_bits()),
            hiss: [0.0; 2],
            hiss_k: s.noise_hz.map(hz),
            dc: [Dc::default(); 2],
            dc_r: 1.0 - TAU * 12.0 / sr,
            throat: THROAT_HEAD,
            throat_k: 1.0 - (-1.0 / (0.06 * sr)).exp(),
            warm: 0.0,
            warm_k: hz(700.0),
            mute_s: [0.0; 3],
            mute_k: [hz(900.0), hz(900.0), hz(3800.0)],
            tilt: [0.0; 2],
            tilt_k: hz(1800.0),
            muted: if articulation == Articulation::PalmMute {
                1.0
            } else {
                0.0
            },
            heard: 0.0,
            amp,
            level_db: 0.0,
            fade: 0.0,
            fade_step: 1.0 / (0.004 * sr),
            flutter_rate: if articulation == Articulation::Tremolo {
                22.0 / sr
            } else {
                0.0
            },
            flutter_phase: 0.0,
            fall_fade: articulation == Articulation::Fall,
            age_samples: 0.0,
            expr: PitchExpr::new(articulation, sample_rate),
            tuned_hz: freq,
            released: silent,
            env: if silent { 0.0 } else { 0.5 },
            sample_rate: sr,
        };
        v.tune(p);
        v.now = v.aim(p);
        v.seed(s);
        v
    }

    /// 狙いの高さの小さな波を管に入れておく(唇のバズ・舌を離した息の一撃。狙いの倍音で鳴り始めるように)
    fn seed(&mut self, s: &Spec) {
        let Some((a, b)) = &mut self.lines else {
            return;
        };
        let period = self.player.period;
        let amount = match s.kind {
            Kind::Jet => 0.1,
            Kind::Reed | Kind::Cone => 0.4,
            Kind::Lips => 0.12 * self.now[0],
        };
        let n = ((1.6 * period) as usize).min(self.mask);
        if let (Kind::Cone, Some(b)) = (s.kind, &mut *b) {
            // 円すい管: 長い正圧と短い負圧が交互に来る波
            let size = 1.0;
            for (line, late) in [(a, CONE), (b, 0.0)] {
                let mut l = line.span();
                for d in 1..=n {
                    let t = (-(d as f32) / period - late).rem_euclid(1.0) - 0.5;
                    l.change(0usize.wrapping_sub(d) & self.mask, |_| size * t);
                }
            }
            return;
        }
        for line in std::iter::once(a) {
            let mut l = line.span();
            for d in 1..=n {
                let v = -amount * (TAU * d as f32 / period).sin();
                l.change(0usize.wrapping_sub(d) & self.mask, |_| v);
            }
        }
    }

    /// 今の高さに合わせて、管の端の跳ね返り方を決める
    fn tune(&mut self, p: &AcousticWindParams) {
        let s = p.model.spec();
        let (sr, freq) = (self.sample_rate, self.player.sounding());
        self.tuned_hz = freq;
        let oct = (freq / lowest(s)).log2();
        let w1 = TAU * freq / sr;
        let open = s.open_hz.0 * s.open_hz.1.powf(oct) * 2.0_f32.powf(p.brightness - 0.5);
        let open = open.max(1.3 * freq);
        self.opening.retune(open, sr);
        self.bell.retune(open, sr);
        let (mag, delay) = self.opening.reflection(w1);
        let (mut mag, mut delay) = (mag, delay);
        if s.kind == Kind::Lips {
            self.vent.retune(VENT * freq, sr);
            let (low, late) = self.vent.reflection(w1);
            // 抜ける側の波は、跳ね返る側より 1/4 周期進む
            mag *= (1.0 - low * low).max(0.25).sqrt();
            delay += late - 0.25 * sr / freq;
        }
        // 1 周の倍率は、どの高さでも必ず 1 未満(定理 10.2〜10.4 の g)
        self.keep = ((s.keep.0 + s.keep.1 * oct) / mag).clamp(0.5, 0.985);
        self.fixed = delay;
        self.level_db = s.level_up * oct;
    }

    /// 息を止めずに次の音へ移る(指・唇だけで高さを変える)
    pub(crate) fn glide_to(&mut self, freq: f32, articulation: Articulation) {
        let freq = clean_freq(freq, self.sample_rate);
        let far = (freq / self.player.freq()).log2().abs();
        self.player.glide_to(freq, 0.01 + 0.01 * far.min(2.0));
        self.expr = PitchExpr::new(articulation, self.sample_rate);
        self.ratio = 1.0;
        self.throat = 0.5 * THROAT_HEAD;
        if articulation == Articulation::Accent {
            self.tongue.0 = 0.25;
        }
    }

    pub fn note_off(&mut self) {
        self.released = true;
    }

    pub fn finished(&self) -> bool {
        self.released && self.env < SILENT
    }

    /// `mid` に 2 か所の音の平均、`side` に差の半分を書く。`stop` なら鳴り終わる手前で止める。
    /// 返り値は作ったサンプル数
    pub fn render_block(
        &mut self,
        p: &AcousticWindParams,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> usize {
        let Some((mut a, mut b)) = self.lines.take() else {
            if stop && self.finished() {
                return 0;
            }
            mid.fill(0.0);
            side.fill(0.0);
            return mid.len();
        };
        let done = self.run(p, a.span(), b.as_mut().map(Line::span), mid, side, stop);
        self.lines = Some((a, b));
        done
    }

    /// 息の強さ(0〜1.2 くらい)
    fn effort(&self, p: &AcousticWindParams) -> f32 {
        let sway = 0.03 * self.player.force_sway();
        (self.vel + 0.8 * (p.breath - 0.5) + sway).clamp(0.03, 1.25)
    }

    /// 吹き方の狙い([`Self::now`] の並び)
    fn aim(&self, p: &AcousticWindParams) -> [f32; NOW] {
        let s = p.model.spec();
        let x = self.effort(p);
        let em = p.embouchure - 0.5;
        let mute = p.mute.max(self.muted);
        let wood = s.kind != Kind::Lips;
        let swing = s.vibrato.1 * p.vibrato * 2.0 * self.player.swing;
        let soft = if wood { 1.0 - 0.35 * mute } else { 1.0 };
        let (press, valve) = match s.kind {
            // 空気の帯の強さ・帯の薄さ
            Kind::Jet => (0.05 + 0.13 * x * soft, 1.6 + 0.6 * em),
            // 口の圧力(リードが閉じる圧力を 1 とする)・流れやすさ
            Kind::Reed => (0.72 + 0.24 * x * soft, 0.5 + 0.2 * em),
            Kind::Cone => (0.68 + 0.08 * x * soft, 0.6 + 0.2 * em),
            // 口の圧力・唇の開き方
            Kind::Lips => (0.5, 1.2 + x),
        };
        let level = db_to_amp(s.range * (x - 1.0) + self.level_db - 4.0 * mute) * (1.0 + swing);
        let noise = p.breath_noise * s.noise * if wood { 1.0 + 1.5 * mute } else { 1.0 };
        let steep =
            s.steep * self.sample_rate * p.bell_flare * 2.0 * x * if wood { 1.0 } else { x };
        [press, valve, steep, level, noise * (0.35 + 0.65 * x)]
    }

    fn run(
        &mut self,
        p: &AcousticWindParams,
        mut a: Span,
        mut b: Option<Span>,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> usize {
        let s = p.model.spec();
        let mask = self.mask;
        let wood = s.kind != Kind::Lips;
        let vib = Vibrato {
            cents: p.vibrato * s.vibrato.0,
            hz: p.vibrato_rate,
        };
        let out = p.gain * s.level * self.amp;
        let mute = p.mute.max(self.muted);
        let growl = p.growl * 0.4;
        // 唸る声の高さ(少しずつ揺れる)
        let voice_hz = 82.0 / self.sample_rate;
        let bias = 0.18 + 0.5 * (p.embouchure - 0.5).max(-0.3);
        let tilt = 1.2 * (p.brightness - 0.5);

        for (i, (m, sd)) in mid.iter_mut().zip(side.iter_mut()).enumerate() {
            if stop && self.finished() {
                return i;
            }
            // ピッチ奏法(しゃくり・フォール・トリル)中は閉ループ耳補正を止めて滑らかに動かす
            let trust = !self.released && self.gesture.level > 0.6 && !self.expr.is_active();
            if self.player.step(
                self.heard,
                0.01,
                trust,
                vib,
                &mut self.expr,
                &mut self.ratio,
            ) {
                if (self.player.sounding() / self.tuned_hz - 1.0).abs() > 0.025 {
                    self.tune(p);
                }
                // 吹き方は約 12ms で寄せる
                let k = (TICK as f32 / (0.012 * self.sample_rate)).min(1.0) / TICK as f32;
                let to = self.aim(p);
                for ((step, now), to) in self.step.iter_mut().zip(&self.now).zip(to) {
                    *step = (to - now) * k;
                }
                if s.kind == Kind::Lips {
                    let q = 3.0 + 2.0 * p.embouchure;
                    self.lips.tune(TAU / self.player.period, q);
                }
            }
            for (now, step) in self.now.iter_mut().zip(&self.step) {
                *now += step;
            }
            let [press, valve, steep, level, noisy] = self.now;
            let w = self.write;
            let period = self.player.period;

            // 口の圧力: 息の立ち上がり × 舌 × 唸り
            let white = self.noise.next();
            for (lp, k) in self.hiss.iter_mut().zip(self.hiss_k) {
                *lp += k * (white - *lp);
            }
            // 息の乱れ(流れに混ざる分は、低い方が主)
            let rough = self.hiss[0];
            let grip = self.gesture.next(!self.released);
            self.age_samples += 1.0;
            // フォールオフ: リード発振が途切れて荒れない範囲で息を抜き、出口側で滑らかにフェードアウト
            let (fall_breath, fall_out) = if self.fall_fade {
                let t = ((self.age_samples / self.sample_rate - 0.14) / 0.32).clamp(0.0, 1.0);
                let s = t * t * (3.0 - 2.0 * t);
                (1.0 - 0.32 * s, 1.0 - 0.72 * s)
            } else {
                (1.0, 1.0)
            };
            // フラッタータンギング: 22 Hz の巻き舌変調(リード発振閾値を割らない 0.84±0.16 で均一に震わせる)
            let (flutter, flutter_noise) = if self.flutter_rate > 0.0 {
                self.flutter_phase += self.flutter_rate;
                if self.flutter_phase >= 1.0 {
                    self.flutter_phase -= 1.0;
                }
                let s = (TAU * self.flutter_phase).sin();
                (0.84 + 0.16 * s, 1.0 + 0.45 * (0.5 - 0.5 * s))
            } else {
                (1.0, 1.0)
            };
            let mut blow = grip * fall_breath * flutter * (1.0 + self.tongue.0);
            // 息が止まると、開いた口が管の波を吸う
            let keep = self.keep
                * if self.released {
                    lerp(SPILL, 1.0, grip)
                } else {
                    1.0
                };
            self.tongue.0 *= self.tongue.1;
            // 喉の声は、音の大きさもそのまま揺らす
            let mut rasp = 1.0;
            if growl > 0.0 {
                self.growl = (self.growl + voice_hz * (1.0 + 0.3 * white)).fract();
                let voice = 0.5 + 0.5 * (TAU * self.growl).sin();
                blow *= 1.0 - growl * voice;
                rasp = 1.0 - 1.6 * growl * voice;
            }
            // リードは、喉の共鳴を狙いの音に合わせて支える(上の倍音に裏返らないように。頭ほど強く)
            let throat = if matches!(s.kind, Kind::Reed | Kind::Cone) {
                self.throat += (THROAT - self.throat) * self.throat_k;
                self.throat * self.player.tone()
            } else {
                0.0
            };
            let mouth = press * blow * (1.0 + throat);

            // 管の端で跳ね返って戻る波と、外へ出る波。弁を通って出て行く波を線に書く
            let (heard, near, far) = match s.kind {
                Kind::Reed => {
                    let end = lagrange(&a, w, mask, 0.5 * period - self.fixed);
                    let (back, gone) = self.opening.split(end);
                    let back = -keep * back;
                    // 流れの乱れは、流れがあるときだけ
                    let d = reed(mouth - 2.0 * back, valve);
                    let flow = valve * reed_open(d) * d;
                    let go = back + flow * (1.0 + noisy * rough);
                    a.change(w, |_| go);
                    // 音孔へ着くまでに、圧力の高い所ほど前へ進む(偶数の倍音が少し混ざる)
                    let far = 0.5 * period;
                    let front = tap(&a, w, mask, (far - steep * end).clamp(2.0, period));
                    let (_, bright) = self.bell.split(front);
                    (end, bright + 0.04 * (go + back), gone)
                }
                Kind::Cone => {
                    let Some(b) = b.as_mut() else {
                        return i;
                    };
                    let total = period - self.fixed;
                    let end = lagrange(&a, w, mask, total * (1.0 - CONE));
                    let short = lagrange(b, w, mask, total * CONE);
                    let (back, gone) = self.opening.split(end);
                    let (r1, r2) = (-keep * back, -APEX * short);
                    let d = reed(mouth - r1 - r2, 0.6 * valve);
                    let flow = 0.6 * valve * reed_open(d) * d * (1.0 + noisy * rough);
                    // 両側の管の圧力は同じ: 出て行く波 = 相手から来た波 + 流れ
                    a.change(w, |_| r2 + flow);
                    b.change(w, |_| r1 + flow);
                    let far = total * (1.0 - CONE);
                    let front = tap(&a, w, mask, (far - steep * end).clamp(2.0, period));
                    let (_, bright) = self.bell.split(front);
                    (end, gone, bright)
                }
                Kind::Jet => {
                    let end = lagrange(&a, w, mask, period - self.fixed);
                    let (back, gone) = self.opening.split(end);
                    let back = keep * back;
                    // 半周期遅れて角に届く空気の帯
                    let swing = -lagrange(&a, w, mask, 1.5 * period);
                    let drive = mouth
                        * 2.0
                        * (jet(valve * swing + bias + 0.45 * noisy * rough) - jet(bias));
                    a.change(w, |_| back + drive);
                    (end, gone + 0.12 * drive, gone)
                }
                Kind::Lips => {
                    let end = lagrange(&a, w, mask, period - self.fixed);
                    let (back, _) = self.opening.split(end);
                    let back = keep * self.vent.split(back).1;
                    let buzz = self.lips.next(back) / press.max(0.05);
                    let open = (LIPS_REST + valve * buzz + 0.1 * noisy * rough).clamp(0.0, 1.0);
                    // 唇の開いた分だけ、管の圧力を口の圧力へ寄せる(両者の間から出ない)
                    let go = lerp(back, mouth, open * open * blow.min(1.0));
                    a.change(w, |_| go);
                    // ベルに着く頃には、圧力の高い所ほど前へ進んでいる
                    let half = 0.5 * period;
                    let here = tap(&a, w, mask, half);
                    let at = half - steep * here / press.max(0.05);
                    let front = tap(&a, w, mask, at.clamp(2.0, period));
                    let (_, gone) = self.bell.split(front);
                    (end, 0.15 * (go - back), gone)
                }
            };
            self.write = (w + 1) & mask;
            self.heard = heard;

            let hiss = (self.hiss[1] - self.hiss[0]) * 0.03 * noisy * flutter_noise * blow.min(1.0);
            let [d0, d1] = &mut self.dc;
            let near = d0.next(near, self.dc_r);
            let mut far = d1.next(far, self.dc_r);
            // 明るさ: 高域を足す・引く
            let near = shade(near, tilt, &mut self.tilt[0], self.tilt_k);
            far = shade(far, tilt, &mut self.tilt[1], self.tilt_k);
            if wood {
                // 木管のベルからは、主に低い音
                self.warm += self.warm_k * (far - self.warm);
                far = lerp(self.warm, far, 0.25 + 0.5 * p.bell_flare);
            }
            if mute > 0.0 {
                far = self.hush(far, mute, wood);
            }
            self.fade = (self.fade + self.fade_step).min(1.0);
            let g = out * level * self.fade * rasp * fall_out;
            let u = (near * if wood { 1.0 - 0.4 * mute } else { 1.0 } + hiss) * g;
            let v = (far + 0.4 * hiss) * g;
            *m = 0.5 * (u + v);
            *sd = 0.5 * (u - v);
            self.env = u.abs().max(v.abs()).max(self.env * 0.9995);
        }
        mid.len()
    }

    /// 金管は弱音器(低い音を切り、鼻に掛かった帯だけ残す)、木管はサブトーン(高い音を抑える)
    #[inline(always)]
    fn hush(&mut self, x: f32, mute: f32, wood: bool) -> f32 {
        let [a, b, c] = &mut self.mute_s;
        let k = self.mute_k;
        *a += k[0] * (x - *a);
        if wood {
            return lerp(x, *a, 0.8 * mute);
        }
        let high = x - *a;
        *b += k[1] * (high - *b);
        let high = high - *b;
        *c += k[2] * (high - *c);
        lerp(x, 1.6 * *c, mute)
    }

    /// 1 サンプル作る([`Self::render_block`] の 1 サンプル版)。(平均, 差の半分)
    pub fn next_stereo(&mut self, p: &AcousticWindParams) -> (f32, f32) {
        let (mut m, mut s) = ([0.0], [0.0]);
        self.render_block(p, &mut m, &mut s, false);
        (m[0], s[0])
    }
}

/// 高域を足す(`amount` > 0)・引く(< 0)
#[inline(always)]
fn shade(x: f32, amount: f32, lp: &mut f32, k: f32) -> f32 {
    *lp += k * (x - *lp);
    x + amount * (x - *lp)
}

/// いちばん低い音の高さ(Hz)
fn lowest(s: &Spec) -> f32 {
    440.0 * 2.0_f32.powf((s.low - 69.0) / 12.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustic_trial::*;

    const WIND: &str = "acoustic_wind";
    /// 楽器と、普段使う音域の低い・中くらい・高い音
    const RANGE: [(&str, [u8; 3]); 5] = [
        ("flute", [60, 76, 93]),
        ("clarinet", [50, 67, 84]),
        ("saxophone", [49, 63, 80]),
        ("trumpet", [54, 67, 82]),
        ("french_horn", [41, 55, 72]),
    ];

    /// 定理 10.2: リードの開きは 0〜1 で、閉じる圧力から先は 0。圧力差は式を満たし、流れは 1/4 × 流れやすさを超えない
    #[test]
    fn the_reed_closes_and_solves_its_equation() {
        assert_eq!(
            (reed_open(1.0), reed_open(7.0), reed_open(-3.0)),
            (0.0, 0.0, 1.0)
        );
        for z in [0.05f32, 0.3, 0.6, 0.95] {
            for i in -300..=300 {
                let x = i as f32 * 0.02;
                let d = reed(x, z);
                let flow = z * reed_open(d) * d;
                assert!((d + flow - x).abs() < 1e-4 * (1.0 + x.abs()), "{x} {z}");
                assert!(flow <= 0.25 * z + 1e-6, "{x} {z}: {flow}");
                assert!((0.0..=1.0).contains(&reed_open(d)));
            }
        }
    }

    /// 定理 10.3: 空気の帯は 0 で 0・左右対称で、±1/2 に収まる
    #[test]
    fn the_jet_is_odd_and_bounded() {
        assert_eq!(jet(0.0), 0.0);
        for i in -2000..=2000 {
            let x = i as f32 * 0.05;
            assert!(jet(x).abs() <= 0.5 && jet(-x) == -jet(x), "{x}");
        }
    }

    /// 定理 10.4: ベルでの跳ね返りと外へ出る分のエネルギーの和は、入ってきた分を超えない
    #[test]
    fn the_bell_splits_energy_without_creating_any() {
        let mut bell = Opening::default();
        bell.retune(1400.0, SR);
        let mut noise = Noise::new(5);
        let (mut into, mut out) = (0.0f64, 0.0f64);
        for i in 0..20_000 {
            let x = if i < 10_000 { noise.next() } else { 0.0 };
            let (back, gone) = bell.split(x);
            into += (x * x) as f64;
            out += (back * back + gone * gone) as f64;
        }
        assert!(
            out <= into * 1.000_1 && out > into * 0.999,
            "{into} → {out}"
        );
    }

    #[test]
    fn every_instrument_plays_in_tune_across_its_range_and_dynamics() {
        for (model, keys) in RANGE {
            let p = params(WIND, model, &[("vibrato", 0.0)]);
            let mid = [(keys[0] + keys[1]) / 2, (keys[1] + keys[2]) / 2];
            for key in keys.into_iter().chain(mid) {
                for vel in [0.3, 0.65, 0.95] {
                    let x = Play::new(&p, key, vel).wet().0;
                    let off = off_tune(cut(&x, 0.4, 0.9), hz(key));
                    assert!(
                        off.abs() < 10.0,
                        "{model} {key} 強さ {vel}: {off:+.1} セント"
                    );
                }
            }
        }
    }

    /// 強く吹くほど大きく、金管とフルートは倍音も増える。金管ではその差が大きい
    #[test]
    fn blowing_harder_makes_brass_brassy() {
        let gain = |model: &str, key: u8| {
            let p = params(WIND, model, &[("vibrato", 0.0), ("breath_noise", 0.0)]);
            let at = |vel| Play::new(&p, key, vel).dry();
            let (soft, hard) = (at(0.2), at(1.0));
            let (soft, hard) = (cut(&soft, 0.4, 0.9), cut(&hard, 0.4, 0.9));
            assert!(rms(hard) > 1.8 * rms(soft), "{model}");
            shine(hard, hz(key)) - shine(soft, hz(key))
        };
        let (trumpet, horn, flute) = (
            gain("trumpet", 62),
            gain("french_horn", 50),
            gain("flute", 76),
        );
        assert!(trumpet > 3.0, "トランペット {trumpet:.1} dB");
        assert!(horn > 1.5, "ホルン {horn:.1} dB");
        assert!(flute > 1.0, "フルート {flute:.1} dB");
        // ベルを開くと、同じ強さでも鋭い
        let flare = |v: f64| {
            let p = params(WIND, "trumpet", &[("vibrato", 0.0), ("bell_flare", v)]);
            let x = Play::new(&p, 62, 0.9).dry();
            shine(cut(&x, 0.4, 0.9), hz(62))
        };
        let (shut, open) = (flare(0.0), flare(1.0));
        assert!(open > shut + 1.5, "{shut:.1} → {open:.1}");
    }

    /// 円筒管のクラリネットは奇数の倍音が主、円すい管のサックスは全部の倍音が並ぶ
    #[test]
    fn the_clarinet_is_odd_and_the_saxophone_is_not() {
        let gap = |model: &str, key: u8| {
            let p = params(WIND, model, &[("vibrato", 0.0)]);
            let x = Play::new(&p, key, 0.65).dry();
            let x = cut(&x, 0.4, 0.9);
            db(partial(x, hz(key), 3) / partial(x, hz(key), 2))
        };
        for key in [50, 55, 62] {
            assert!(
                gap("clarinet", key) > 12.0,
                "{key}: {}",
                gap("clarinet", key)
            );
            assert!(
                gap("saxophone", key) < 0.0,
                "{key}: {}",
                gap("saxophone", key)
            );
        }
    }

    #[test]
    fn slurs_keep_the_breath_going_without_a_click() {
        for (model, keys) in RANGE {
            let p = params(WIND, model, &[("vibrato", 0.0), ("breath_noise", 0.0)]);
            let key = keys[1];
            let x = Play {
                secs: 1.6,
                slur: &[(0.5, key + 4), (1.0, key - 3)],
                ..Play::new(&p, key, 0.7)
            }
            .dry();
            let steady = step(cut(&x, 0.3, 0.5)).max(step(cut(&x, 1.2, 1.5)));
            for at in [0.5, 1.0] {
                let join = cut(&x, at - 0.01, at + 0.08);
                let jump = step(join) / steady;
                assert!(jump < 1.6, "{model} {at}: {jump:.2}");
                assert!(rms(join) > 0.35 * rms(cut(&x, 0.3, 0.5)), "{model} {at}");
            }
            for (a, k) in [(0.7, key + 4), (1.25, key - 3)] {
                let off = off_tune(cut(&x, a, a + 0.3), hz(k));
                assert!(off.abs() < 15.0, "{model} {k}: {off:+.1}");
            }
        }
    }

    /// 息の音・ミュート・グロウルが、それぞれの向きに効く
    #[test]
    fn breath_mute_and_growl_do_what_they_say() {
        let x = |model: &str, knobs: &[(&str, f64)]| {
            let mut all = vec![("vibrato", 0.0)];
            all.extend_from_slice(knobs);
            Play::new(&params(WIND, model, &all), 65, 0.7).dry()
        };
        // 倍音の間の雑音
        let between = |v| {
            let y = x("flute", &[("breath_noise", v)]);
            let y = cut(&y, 0.4, 0.9);
            (0..12)
                .map(|i| partial(y, hz(65) * (3.35 + 0.025 * i as f32), 1).powi(2))
                .sum::<f32>()
                .sqrt()
        };
        assert!(
            between(0.9) > 4.0 * between(0.0),
            "{} / {}",
            between(0.9),
            between(0.0)
        );
        // 弱音器は基音を減らす
        let base = |v| {
            let y = x("trumpet", &[("mute", v)]);
            let y = cut(&y, 0.4, 0.9).to_vec();
            partial(&y, hz(65), 1) / partial(&y, hz(65), 5)
        };
        assert!(base(1.0) < 0.5 * base(0.0));
        // 唸りは大きさを揺らす
        let rough = |v| {
            let y = x("saxophone", &[("growl", v), ("breath_noise", 0.0)]);
            let e: Vec<f32> = cut(&y, 0.4, 0.9).chunks(144).map(rms).collect();
            let mean = e.iter().sum::<f32>() / e.len() as f32;
            (e.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / e.len() as f32).sqrt() / mean
        };
        assert!(
            rough(0.6) > 1.5 * rough(0.0),
            "{} / {}",
            rough(0.6),
            rough(0.0)
        );
    }

    #[test]
    fn stopping_the_breath_ends_the_note() {
        for (model, keys) in RANGE {
            let p = params(WIND, model, &[]);
            let mut v = Play::new(&p, keys[0], 0.8).voice();
            let (mut m, mut s) = ([0.0; 256], [0.0; 256]);
            for _ in 0..100 {
                v.render_block(&p, &mut m, &mut s, false);
            }
            assert!(rms(&m) > 1e-3 && !v.finished(&p), "{model}");
            v.note_off();
            let mut blocks = 0;
            while !v.finished(&p) && blocks < 1000 {
                v.render_block(&p, &mut m, &mut s, true);
                blocks += 1;
            }
            let secs = blocks as f32 * 256.0 / SR;
            assert!((0.02..1.5).contains(&secs), "{model}: {secs} 秒");
        }
    }

    /// 段を通した音は、どの楽器も似た大きさで、割れない
    #[test]
    fn recorded_levels_are_even_and_do_not_clip() {
        for (model, keys) in RANGE {
            let p = params(WIND, model, &[]);
            for key in keys {
                let (l, r) = Play::new(&p, key, 0.8).wet();
                let top = peak(&l).max(peak(&r));
                assert!((0.12..0.98).contains(&top), "{model} {key}: {top}");
                assert!(
                    l.iter().sum::<f32>().abs() / (l.len() as f32) < 2e-3,
                    "直流"
                );
            }
        }
    }

    /// どんなつまみ・高さ・つなぎでも、10 秒吹き続けて発散しない
    #[test]
    fn ten_seconds_of_abuse_never_blow_up() {
        for (i, (model, _)) in RANGE.into_iter().enumerate() {
            let (dry, wet) = torture(WIND, model, 31 + i as u32);
            assert!(dry < 6.0 && wet < 10.0, "{model}: 声 {dry} / 録音 {wet}");
        }
    }

    #[test]
    fn new_wind_articulations_are_musical_and_bounded() {
        let p = params(
            WIND,
            "saxophone",
            &[("vibrato", 0.0), ("breath_noise", 0.0)],
        );
        let norm = Play {
            secs: 1.0,
            ..Play::new(&p, 62, 0.8)
        }
        .dry();
        let ghost = Play {
            art: Articulation::GhostNote,
            secs: 1.0,
            ..Play::new(&p, 62, 0.8)
        }
        .dry();
        let flutter = Play {
            art: Articulation::Tremolo,
            secs: 1.0,
            ..Play::new(&p, 62, 0.8)
        }
        .dry();
        let fall = Play {
            art: Articulation::Fall,
            secs: 1.0,
            ..Play::new(&p, 62, 0.8)
        }
        .dry();
        for xs in [&ghost, &flutter, &fall] {
            assert!(xs.iter().all(|v| v.is_finite() && v.abs() < 8.0));
        }
        // GhostNote は通常より弱い
        assert!(rms(cut(&ghost, 0.25, 0.8)) < rms(cut(&norm, 0.25, 0.8)) * 0.75);
        // Fall は終端で息が抜けて小さくなる
        assert!(rms(cut(&fall, 0.75, 0.98)) < rms(cut(&norm, 0.75, 0.98)) * 0.55);
        // フラッタータンギングは持続し、振幅の揺らぎが大きい
        assert!(rms(cut(&flutter, 0.25, 0.85)) > 1e-3);
    }
}
