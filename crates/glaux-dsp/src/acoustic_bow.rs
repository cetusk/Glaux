//! 擦弦楽器の物理モデル `acoustic_bow`(ヴァイオリン・ヴィオラ・チェロ・コントラバス)。
//!
//! 音は次の順に通る:
//!
//! 1. **弓**: 弓の速さと弦の速さの差から、くっついている(静止摩擦)か滑っている(速いほど摩擦が弱い)かを毎サンプル
//!    決める。摩擦の曲線を有理式にしてあるので、弦の波との釣り合いは 2 次方程式の解で**遅れなく厳密に**求まる([`Bow::rub`])。
//!    弦が弓に引かれては滑り戻る鋸の歯のような動き(ヘルムホルツ運動)は、ここから自然に起きる
//! 2. **弦**: 弓の位置で 2 本の遅延線(指板側・駒側)に分かれ、駒でもう 1 つの向きの振れ(3 本目)と少し混ざる
//!    (定理 9.1・10.1)。弓の位置を駒に寄せると、2 本の長さの比が変わって高い倍音が立つ
//! 3. **胴と録音**([`AcousticStage`](crate::AcousticStage)、トラックに 1 つ): 開放弦の共鳴・胴の鳴り 16・
//!    放射点 3(駒と表板・f 字孔・弓の接点)・マイク
//!
//! 弓を止めずに次の音へ移れる(レガート。[`AcousticBowVoice::glide_to`])。奏法 `palm_mute` はピチカートとして鳴らす。
//! 式の性質は `proofs/GlauxTheory/BowedWind.lean` の定理 10.1・10.5 に対応する。
//! 遅延線は [`crate::string_pool`] から借りる。オーディオスレッドで確保しない。

use crate::acoustic_stage::{pt, Radiator, StudioKnobs};
use crate::expr::PitchExpr;
use crate::modfx::{choice, e, f, fs, get};
use crate::player::{lerp, Gesture, Noise, Player, Vibrato, TICK};
use crate::string_pool::STRING_LEN;
use crate::studio_mic::{MicKind, Miking, RoomKind, StudioMicSetup};
use crate::waveguide::{
    clean_freq, decay_gain, lagrange, one_pole, one_pole_delay, Line, Span, LINE_MAX,
};
use glaux_core::{Articulation, ParamMap, ParamSpec};
use std::f32::consts::{PI, TAU};

/// 楽器の種類の名前(`model` のつまみ)
pub const MODEL_NAMES: [&str; 4] = ["violin", "viola", "cello", "contrabass"];

pub static ACOUSTIC_BOW_SPECS: &[ParamSpec] = &[
    e("model", "楽器", &MODEL_NAMES, "violin", "鳴らす楽器。violin(G3〜E7。旋律・独奏)、viola(C3〜E6。くすんだ中域、内声)、cello(C2〜C6。歌う低中域、独奏と土台)、contrabass(E1〜G4。弓で弾く低音)。胴・弦・ビブラート・録り方の既定もこれで決まる。"),
    f("bow_pressure", "弓圧", None, 0.0, 1.0, 0.5, "弓を弦に押し付ける強さ。0.5 が普通。上げると倍音が詰まって濃く、きしむ手前の強い音。下げると息の混じったような軽い音(フラウタンド)。強いノートほど自動で少し増える。"),
    f("bow_speed", "弓の速さ", None, 0.0, 1.0, 0.5, "弓を動かす速さ。上げると大きく、開いた明るい音。下げると小さく詰まった音。音の大きさはまずノートの強さで決め、これは弾き方の好みに使う。"),
    f("bow_position", "弓の位置", None, 0.0, 1.0, 0.5, "弦のどこを弾くか。0 は指板の上(スル・タスト。フルートのような柔らかく倍音の少ない音)、0.5 が普通、1 は駒のすぐそば(スル・ポンティチェロ。基音が引っ込み、ガラスのような高い倍音がざわつく不気味な音)。"),
    f("attack", "弾き始め", None, 0.0, 1.0, 0.5, "弓を弦に掛ける速さ。0 はふわっと入る(ゆっくりしたパッド・長い旋律)、0.5 が普通、1 は弦を噛んで鋭く始める(マルテレ・刻み)。"),
    f("vibrato", "ビブラート", None, 0.0, 1.0, 0.4, "左手のビブラートの深さ。音の頭はまっすぐで、少し遅れて掛かる。0.3〜0.5 が自然、0.8 以上は濃いロマン派・映画音楽、0 は古楽・現代音楽のまっすぐな音。ノートにビブラートを書いた音は、そちらが優先。"),
    f("vibrato_rate", "ビブラートの速さ", Some("Hz"), 4.0, 7.5, 5.6, "ビブラートの速さ。5〜6 が普通、4.5 で落ち着いた、6.5 以上で張り詰めた感じ。低い楽器ほど、自動で少し遅くなる。"),
    f("rosin_noise", "松脂の擦れ", None, 0.0, 1.0, 0.4, "弓の毛と松脂が弦を擦る、サーッという音の量。0.3〜0.5 で近くで弾いている感じ、0 で無し、0.8 以上はざらついた弱音・現代音楽。"),
    f("brightness", "明るさ", None, 0.0, 1.0, 0.5, "弦の高い倍音がどれだけ残るか。0.5 が普通。上げると新しい鋼の弦の張り、下げると古いガット弦・弱音器を付けたような丸い音。"),
    f("body_size", "胴の響き", None, 0.0, 1.0, 0.5, "胴の鳴りの量。0.5 が普通。上げると箱の鳴りと厚み、下げると弦の芯が前に出て細い。"),
    f("sympathetic", "開放弦の共鳴", None, 0.0, 1.0, 0.35, "弾いていない開放弦がつられて鳴る量。上げると、音を止めた後に澄んだ余韻が残る。0 で無し。"),
    e("room", "部屋", &["auto", "dead_booth", "wood_room", "drum_room", "dry_close"], "auto", "録る部屋。auto は wood_room(木の部屋の自然な空気)。dead_booth は響きの短いブース、drum_room は天井の高い部屋、dry_close は響き無し。"),
    e("miking", "立て方", &["auto", "mono_close", "xy", "ortf", "ab_spaced", "ms"], "auto", "マイクの立て方。auto は楽器に合った立て方(ヴァイオリン・ヴィオラ・チェロは xy、コントラバスは mono_close)。ortf・ab_spaced は広く、ms は正面が芯、mono_close は 1 本でまんなか。"),
    e("mic", "マイク", &["auto", "condenser", "ribbon", "dynamic", "small_diaphragm"], "auto", "マイクの種類。auto は楽器に合ったもの(ヴァイオリンとヴィオラは ribbon、チェロとコントラバスは condenser)。ribbon は高域が丸く耳に刺さらない、condenser は艶と空気、small_diaphragm は細部、dynamic は中高域が前に。"),
    e("polar", "指向性", &["auto", "cardioid", "omni", "figure8", "supercardioid"], "auto", "マイクの拾う向き。auto は cardioid(前だけ)。omni は全方向(近づいても低音が増えず、部屋の空気が入って弦が自然に伸びる)、figure8 は前と後ろ(横は拾わない。リボンマイクらしい濃さ)、supercardioid は cardioid より狭く、独奏の芯だけ狙う。"),
    fs("distance_m", "距離", Some("m"), 0.0, 2.5, 0.0, 0.5, "楽器からマイクまでの距離。0 は楽器に合った距離(0.6〜0.8)。0.3 で弓の擦れまで聞こえる独奏、1.5 以上で部屋の響きが前に出て、合奏の奥の席のような音。"),
    f("angle_deg", "角度", Some("°"), -90.0, 90.0, 0.0, "マイクの正面から見た楽器の向き。0 は真正面、+ で楽器が右寄り、- で左寄り。外すほど高域が落ちて、弓の擦れや刺さる音が丸くなる(20〜45)。figure8 の 90 は直接の音がほぼ消えて部屋の響きだけになる。"),
    f("room_mic", "部屋のマイク", None, 0.0, 1.0, 0.2, "後ろに立てた部屋のマイクを混ぜる量。0.15〜0.3 で奥行き、0.5 以上でホールの客席寄り。"),
    f("preamp", "プリアンプ", None, 0.0, 1.0, 0.12, "マイクプリの色(わずかな歪み)。0.1〜0.3 で艶と密度、0 で色付け無し。"),
    f("gain_db", "音量", Some("dB"), -24.0, 12.0, 0.0, "楽器の大きさ(マイクの手前)。大きくするほど preamp も深く掛かる。"),
];

// ============================== 楽器ごとの表 =============================

/// 楽器の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BowModel {
    Violin,
    Viola,
    Cello,
    Contrabass,
}

/// 楽器の物理の値
struct Spec {
    /// 開放弦(MIDI、低い方から)
    open: [f32; 4],
    /// 弓の位置(駒からの割合)の普通の値
    beta: f32,
    /// 押し付ける力(鳴る力の上限に対する割合。弓圧 0.5)
    force: f32,
    /// 弾いている弦の、基音と 4kHz の倍音の減衰(60dB 減るまでの秒)。最低の開放弦での値と、1 オクターブ上がるごとの倍率
    t60: (f32, f32),
    t_4k: (f32, f32),
    /// 弓が離れた後の長さ・ピチカートの長さ(秒)と、1 オクターブ上がるごとの倍率
    t_off: (f32, f32),
    t_pizz: (f32, f32),
    /// 弓の立ち上がり(秒、attack 0.5・最低の開放弦)
    attack: f32,
    /// ビブラートの深さ(セント、つまみ 1 のとき)・速さの倍率・始まるまで(秒)
    vibrato: (f32, f32, f32),
    /// 音量と、最低の開放弦から 1 オクターブ上がるごとの dB
    level: f32,
    level_up: f32,
    /// 擦れの音の大きさと、その低域・高域の切れ目(Hz)
    noise: f32,
    noise_hz: [f32; 2],
    body: Radiator,
    studio: (RoomKind, Miking, MicKind, f32),
}

static VIOLIN: Spec = Spec {
    open: [55.0, 62.0, 69.0, 76.0],
    beta: 0.115,
    force: 0.3,
    t60: (2.2, 0.7),
    t_4k: (0.11, 1.0),
    t_off: (0.28, 0.8),
    t_pizz: (0.55, 0.6),
    attack: 0.055,
    vibrato: (42.0, 1.0, 0.22),
    level: 0.12,
    level_up: 0.0,
    noise: 1.0,
    noise_hz: [1800.0, 9000.0],
    body: Radiator {
        shares: [(1.0, 0.0), (0.3, 0.3)],
        direct: [[0.45, 0.1], [0.12, 0.05], [0.08, 0.5]],
        air: (2200.0, 1.2),
        low_cut: 340.0,
        high_cut: [9000.0, 5000.0, 12_000.0],
        modes: [
            (275.0, 14.0, [0.3, 1.1, 0.0]),
            (402.0, 20.0, [0.5, 0.3, 0.1]),
            (462.0, 28.0, [1.1, 0.5, 0.1]),
            (548.0, 28.0, [1.2, -0.4, 0.1]),
            (690.0, 22.0, [-0.3, 0.4, 0.1]),
            (850.0, 22.0, [0.35, 0.3, 0.1]),
            (1010.0, 20.0, [0.4, -0.3, 0.1]),
            (1220.0, 18.0, [-0.6, 0.2, 0.1]),
            (1480.0, 16.0, [0.5, 0.2, 0.1]),
            (1790.0, 14.0, [0.6, -0.2, 0.1]),
            (2100.0, 10.0, [0.9, 0.2, 0.2]),
            (2450.0, 7.0, [1.2, 0.2, 0.2]),
            (2850.0, 7.0, [1.0, -0.2, 0.2]),
            (3400.0, 7.0, [0.7, 0.1, 0.2]),
            (4300.0, 6.0, [0.4, 0.1, 0.1]),
            (5600.0, 5.0, [0.2, 0.0, 0.1]),
        ],
        points: [
            pt(0.0, 0.0, 0.0, 0.45),
            pt(0.06, 0.02, -0.05, 0.2),
            pt(-0.08, 0.0, 0.06, 0.5),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Xy, MicKind::Ribbon, 0.7),
};

static VIOLA: Spec = Spec {
    open: [48.0, 55.0, 62.0, 69.0],
    beta: 0.115,
    force: 0.29,
    t60: (2.6, 0.7),
    t_4k: (0.09, 1.0),
    t_off: (0.32, 0.8),
    t_pizz: (0.7, 0.6),
    attack: 0.065,
    vibrato: (36.0, 0.95, 0.25),
    level: 0.135,
    level_up: 0.0,
    noise: 0.9,
    noise_hz: [1500.0, 7500.0],
    body: Radiator {
        shares: [(1.0, 0.0), (0.3, 0.3)],
        direct: [[0.4, 0.1], [0.12, 0.05], [0.08, 0.45]],
        air: (1900.0, 0.9),
        low_cut: 270.0,
        high_cut: [7500.0, 4200.0, 11_000.0],
        modes: [
            (222.0, 13.0, [0.3, 1.1, 0.0]),
            (328.0, 20.0, [0.5, 0.3, 0.1]),
            (368.0, 26.0, [0.8, 0.5, 0.1]),
            (442.0, 26.0, [0.8, -0.4, 0.1]),
            (560.0, 22.0, [-0.6, 0.4, 0.1]),
            (700.0, 22.0, [0.7, 0.3, 0.1]),
            (850.0, 20.0, [0.6, -0.3, 0.1]),
            (1020.0, 18.0, [-0.6, 0.2, 0.1]),
            (1250.0, 16.0, [0.6, 0.2, 0.1]),
            (1530.0, 14.0, [0.6, -0.2, 0.1]),
            (1820.0, 10.0, [0.8, 0.2, 0.2]),
            (2150.0, 8.0, [0.9, 0.2, 0.2]),
            (2600.0, 7.0, [0.9, -0.2, 0.2]),
            (3200.0, 7.0, [0.5, 0.1, 0.2]),
            (4100.0, 6.0, [0.3, 0.1, 0.1]),
            (5400.0, 5.0, [0.15, 0.0, 0.1]),
        ],
        points: [
            pt(0.0, 0.0, 0.0, 0.4),
            pt(0.07, 0.02, -0.06, 0.2),
            pt(-0.09, 0.0, 0.07, 0.5),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Xy, MicKind::Ribbon, 0.7),
};

static CELLO: Spec = Spec {
    open: [36.0, 43.0, 50.0, 57.0],
    beta: 0.11,
    force: 0.42,
    t60: (4.0, 0.7),
    t_4k: (0.13, 0.85),
    t_off: (0.42, 0.8),
    t_pizz: (1.3, 0.6),
    attack: 0.08,
    vibrato: (30.0, 0.92, 0.28),
    level: 0.135,
    level_up: 0.0,
    noise: 0.8,
    noise_hz: [1000.0, 5500.0],
    body: Radiator {
        shares: [(1.0, 0.0), (0.3, 0.3)],
        direct: [[0.4, 0.1], [0.12, 0.05], [0.08, 0.4]],
        air: (1500.0, 0.7),
        low_cut: 110.0,
        high_cut: [4000.0, 2400.0, 6000.0],
        modes: [
            (98.0, 12.0, [0.4, 1.2, 0.0]),
            (145.0, 16.0, [0.5, 0.4, 0.1]),
            (177.0, 22.0, [1.2, 0.5, 0.1]),
            (203.0, 24.0, [1.1, -0.4, 0.1]),
            (262.0, 20.0, [-0.6, 0.4, 0.1]),
            (325.0, 20.0, [0.7, 0.3, 0.1]),
            (405.0, 18.0, [0.35, -0.3, 0.1]),
            (505.0, 18.0, [-0.35, 0.2, 0.1]),
            (640.0, 16.0, [0.6, 0.2, 0.1]),
            (820.0, 14.0, [0.6, -0.2, 0.1]),
            (1050.0, 12.0, [0.7, 0.2, 0.2]),
            (1350.0, 10.0, [0.7, 0.2, 0.2]),
            (1700.0, 8.0, [0.6, -0.2, 0.2]),
            (2200.0, 8.0, [0.5, 0.1, 0.2]),
            (2900.0, 7.0, [0.3, 0.1, 0.1]),
            (3900.0, 6.0, [0.15, 0.0, 0.1]),
        ],
        points: [
            pt(0.0, 0.0, 0.0, 0.35),
            pt(0.12, 0.03, -0.1, 0.15),
            pt(-0.1, -0.05, 0.12, 0.45),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Xy, MicKind::Condenser, 0.8),
};

static CONTRABASS: Spec = Spec {
    open: [28.0, 33.0, 38.0, 43.0],
    beta: 0.1,
    force: 0.38,
    t60: (5.5, 0.7),
    t_4k: (0.13, 0.8),
    t_off: (0.5, 0.8),
    t_pizz: (1.9, 0.6),
    attack: 0.1,
    vibrato: (22.0, 0.88, 0.32),
    level: 0.14,
    level_up: 0.0,
    noise: 0.8,
    noise_hz: [700.0, 4000.0],
    body: Radiator {
        shares: [(1.0, 0.0), (0.3, 0.3)],
        direct: [[0.4, 0.1], [0.12, 0.05], [0.08, 0.35]],
        air: (1000.0, 0.5),
        low_cut: 55.0,
        high_cut: [3800.0, 1800.0, 6000.0],
        modes: [
            (61.0, 10.0, [0.4, 1.2, 0.0]),
            (98.0, 14.0, [1.2, 0.5, 0.1]),
            (114.0, 18.0, [1.1, -0.4, 0.1]),
            (148.0, 18.0, [0.6, 0.4, 0.1]),
            (190.0, 18.0, [-0.6, 0.4, 0.1]),
            (236.0, 18.0, [0.7, 0.3, 0.1]),
            (295.0, 16.0, [0.6, -0.3, 0.1]),
            (370.0, 16.0, [-0.6, 0.2, 0.1]),
            (465.0, 14.0, [0.6, 0.2, 0.1]),
            (590.0, 12.0, [0.6, -0.2, 0.1]),
            (760.0, 12.0, [0.6, 0.2, 0.2]),
            (980.0, 10.0, [0.5, 0.2, 0.2]),
            (1280.0, 8.0, [0.2, -0.2, 0.2]),
            (1700.0, 8.0, [0.15, 0.1, 0.2]),
            (2300.0, 7.0, [0.2, 0.1, 0.1]),
            (3200.0, 6.0, [0.1, 0.0, 0.1]),
        ],
        points: [
            pt(0.0, 0.0, 0.0, 0.3),
            pt(0.15, 0.05, -0.15, 0.1),
            pt(-0.1, -0.05, 0.18, 0.4),
        ],
    },
    studio: (
        RoomKind::WoodRoom,
        Miking::MonoClose,
        MicKind::Condenser,
        0.6,
    ),
};

impl BowModel {
    fn parse(name: &str) -> Self {
        match name {
            "viola" => BowModel::Viola,
            "cello" => BowModel::Cello,
            "contrabass" => BowModel::Contrabass,
            _ => BowModel::Violin,
        }
    }

    fn spec(self) -> &'static Spec {
        match self {
            BowModel::Violin => &VIOLIN,
            BowModel::Viola => &VIOLA,
            BowModel::Cello => &CELLO,
            BowModel::Contrabass => &CONTRABASS,
        }
    }

    pub(crate) fn radiator(self) -> &'static Radiator {
        &self.spec().body
    }

    /// `i` 番目の共鳴弦の高さ(MIDI)と長さ: 開放弦 4 本の、16 番目までの倍音
    pub(crate) fn sympathetic_string(self, i: usize) -> (f32, f32) {
        let open = &self.spec().open;
        let n = (i / open.len() + 1) as f32;
        (open[i % open.len()] + 12.0 * n.log2(), 1.6 / n.sqrt())
    }
}

// ============================== 焼き込み ================================

/// 焼き込み済みパラメータ(1 トラック分)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticBowParams {
    pub model: BowModel,
    pub bow_pressure: f32,
    pub bow_speed: f32,
    pub bow_position: f32,
    pub attack: f32,
    pub vibrato: f32,
    pub vibrato_rate: f32,
    pub rosin_noise: f32,
    pub brightness: f32,
    pub body_size: f32,
    pub sympathetic: f32,
    pub studio: StudioKnobs,
    /// リニアゲイン(dB から変換済み)
    pub gain: f32,
}

fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

impl AcousticBowParams {
    pub(crate) fn from_map(map: &ParamMap) -> Self {
        let s = ACOUSTIC_BOW_SPECS;
        let mut p = AcousticBowParams {
            model: BowModel::parse(choice(map, s, "model")),
            bow_pressure: 0.0,
            bow_speed: 0.0,
            bow_position: 0.0,
            attack: 0.0,
            vibrato: 0.0,
            vibrato_rate: 0.0,
            rosin_noise: 0.0,
            brightness: 0.0,
            body_size: 0.0,
            sympathetic: 0.0,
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
            "bow_pressure" => self.bow_pressure = unit,
            "bow_speed" => self.bow_speed = unit,
            "bow_position" => self.bow_position = unit,
            "attack" => self.attack = unit,
            "vibrato" => self.vibrato = unit,
            "vibrato_rate" => self.vibrato_rate = v.clamp(4.0, 7.5),
            "rosin_noise" => self.rosin_noise = unit,
            "brightness" => self.brightness = unit,
            "body_size" => self.body_size = unit,
            "sympathetic" => self.sympathetic = unit,
            "gain_db" => self.gain = db_to_amp(v.clamp(-24.0, 12.0)),
            _ => return self.studio.set(name, v),
        }
        true
    }

    /// 録り方(`auto` は楽器の既定に)
    pub fn studio(&self) -> StudioMicSetup {
        self.studio.setup(self.model.spec().studio)
    }

    /// 弓の位置(駒からの割合)
    fn beta(&self) -> f32 {
        let x = 2.0 * (0.5 - self.bow_position);
        self.model.spec().beta * if x > 0.0 { 1.7f32 } else { 2.5 }.powf(x)
    }
}

// ============================== 弓 ======================================

/// 静止摩擦と、速く滑っているときの摩擦の係数
const STICK: f32 = 0.8;
const SLIDE: f32 = 0.3;
/// 摩擦が静止と滑りのまんなかまで下がる速さ(弓の速さに対する割合。こうすると、弱い音でも強い音でも
/// 弦の動きの形が同じになり、音量で音程や鳴り方が崩れない)
const KNEE: f32 = 0.35;
/// 押し付ける力の上限(きしみ始める力に対する割合)
const MAX_SHARE: f32 = 0.55;
/// これより小さくなったら鳴り終わり
const SILENT: f32 = 1.5e-5;

/// 弓と弦の接点。値はどれも「弦の波の速さ」の単位(力は 弓の力 / (2 × 弦のインピーダンス))
#[derive(Clone, Copy, Debug, Default)]
struct Bow {
    slipping: bool,
}

/// 滑る速さ `u`(0 以上)での摩擦の係数。`knee` は正。[`SLIDE`] 〜 [`STICK`] に収まる(定理 10.1 の M)
#[inline(always)]
fn friction(u: f32, knee: f32) -> f32 {
    SLIDE + (STICK - SLIDE) * knee / (knee + u)
}

impl Bow {
    /// `d` = 弓の速さ − 弓が無いときの弦の速さ、`force` = 押し付ける力。弦に加わる速さを返す。
    /// 弦の速さ = もとの速さ + 摩擦、摩擦 = 力 × 係数(滑る速さ)を同時に満たす解を、2 次方程式で求める。
    /// 大きさは `STICK × force` を超えない
    #[inline(always)]
    fn rub(&mut self, d: f32, force: f32, knee: f32) -> f32 {
        let a = d.abs();
        let hold = STICK * force;
        // 滑っている間は、滑り続ける解があるかぎり滑る(くっつくのは速さの差がもっと小さくなってから)
        if self.slipping || a > hold {
            let b = knee + SLIDE * force - a;
            let disc = b * b - 4.0 * knee * (hold - a);
            if disc >= 0.0 {
                let u = 0.5 * (disc.sqrt() - b);
                if u > 0.0 {
                    self.slipping = true;
                    return (force * friction(u, knee)).copysign(d);
                }
            }
        }
        self.slipping = false;
        d.clamp(-hold, hold)
    }
}

/// 発音中の 1 音。左右は胴の 2 か所に伝わる振動(駒の力と、弓の接点)
#[derive(Debug)]
pub struct AcousticBowVoice {
    /// 弓から指板側・駒側の弦と、横の振れ(借りられなければ None で鳴らない)
    lines: Option<[Line; 3]>,
    mask: usize,
    write: usize,
    player: Player,
    ratio: f32,
    /// 弾き方の今の値(弓の位置・力・速さ)と、計算の間の 1 サンプルの動き
    now: [f32; 3],
    step: [f32; 3],
    bow: Bow,
    gesture: Gesture,
    /// ピチカート: 指が引く長さ・経過(サンプル)。長さ 0 なら弓
    pluck: (f32, f32),
    /// 弾き始めの噛み付き(力を余分に掛ける量)と減り方
    bite: (f32, f32),
    vel: f32,
    /// 駒での跳ね返り: 1 次ローパスの係数・1 周の倍率(縦・横)・遅れ・状態
    loss: f32,
    gain: [f32; 2],
    fixed: f32,
    loss_s: [f32; 2],
    turn: (f32, f32),
    /// 弓が離れた後の 1 周の倍率(弾いている間の倍率に掛ける)と、今の効き
    damp_gain: f32,
    damp: f32,
    damp_k: f32,
    noise: Noise,
    hiss: [f32; 2],
    hiss_k: [f32; 2],
    /// 弓の位置による傾きの状態
    tilt: [f32; 2],
    tilt_k: f32,
    /// 音より低い揺れ(弓が弦を片側へ押し続ける分)を取る低域通過の状態
    lean: [f32; 2],
    lean_k: f32,
    /// 駒に着いた波(耳が聴く)
    heard: f32,
    amp: f32,
    level_db: f32,
    harmonic: bool,
    /// 弓トレモロ(高速な弓返し方向反転)の周波数比と位相
    trem_rate: f32,
    trem_phase: f32,
    /// バルトーク・ピチカートの指板スナップ強度
    bartok_snap: f32,
    /// トリル／左手指トレモロの押弦・離弦フィジカル状態(指板タップ衝撃と一瞬の指腹ダンピング)
    trill_hi: bool,
    finger_damp: f32,
    finger_tap: f32,
    pub(crate) expr: PitchExpr,
    /// 今の端の決め方([`Self::tune`])をしたときの高さ(Hz)
    tuned_hz: f32,
    /// 今の減り方を決めたときの弓圧・弓の位置
    tuned: f32,
    place: f32,
    /// 弾き始めの大きさ(0 → 1)と 1 サンプルの増え方
    fade: f32,
    fade_step: f32,
    released: bool,
    env: f32,
    sample_rate: f32,
}

impl AcousticBowVoice {
    /// `seed` は音ごとの小さなばらつき(揺れ・雑音)の種
    pub fn start(
        p: &AcousticBowParams,
        freq: f32,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
        seed: u32,
    ) -> Self {
        let s = p.model.spec();
        let sr = sample_rate.max(8000.0);
        let pinch = articulation == Articulation::PinchHarmonic;
        let freq = clean_freq(if pinch { freq * 2.0 } else { freq }, sr);
        let lowest = lowest(s);
        let oct = (freq / lowest).log2();
        let vel = vel.clamp(0.0, 1.0);

        let bartok = articulation == Articulation::Slap;
        let pizz = articulation == Articulation::PalmMute || bartok;
        // 奏法: 弾き始めの硬さ・噛み付き・大きさ
        let (hard, bite, amp) = match articulation {
            Articulation::Staccato => (0.25, 0.5, 1.05),
            Articulation::Accent => (0.35, 1.0, 1.3),
            Articulation::GhostNote => (-0.25, 0.05, 0.42),
            Articulation::Slap => (0.45, 1.2, 2.35),
            Articulation::Harmonic | Articulation::PinchHarmonic => (-0.1, 0.0, 0.8),
            Articulation::Tremolo => (0.08, 0.12, 1.0),
            _ => (0.0, 0.15, 1.0),
        };
        let attack = (p.attack + hard).clamp(0.0, 1.0);
        let up =
            s.attack * 0.86_f32.powf(oct) * 6.0_f32.powf(1.0 - 2.0 * attack) / (0.6 + 0.6 * vel);
        // 低い音へ滑っても足りる長さ
        let two = sr / freq.min(0.5 * lowest) * 1.02 + 8.0 > STRING_LEN as f32;
        let lines = Line::alloc(two).and_then(|a| Some([a, Line::alloc(two)?, Line::alloc(two)?]));
        let silent = lines.is_none();
        let hz = |f: f32| 1.0 - (-TAU * f.min(0.45 * sr) / sr).exp();
        let mut v = AcousticBowVoice {
            lines,
            mask: if two { LINE_MAX } else { STRING_LEN } - 1,
            write: 0,
            player: Player::new(freq, s.vibrato.2, seed, sr),
            ratio: 1.0,
            now: [0.0; 3],
            step: [0.0; 3],
            bow: Bow::default(),
            gesture: Gesture::new(up, 0.045, sr).from(0.7),
            pluck: if pizz {
                ((0.004 * 0.9_f32.powf(oct) * sr).max(4.0), 0.0)
            } else {
                (0.0, 0.0)
            },
            bite: (bite, (-1.0 / (0.05 * sr)).exp()),
            vel,
            loss: 0.0,
            gain: [0.0; 2],
            fixed: 0.0,
            loss_s: [0.0; 2],
            turn: (1.0, 0.0),
            damp_gain: 1.0,
            damp: 0.0,
            damp_k: 1.0 - (-1.0 / (0.02 * sr)).exp(),
            noise: Noise::new(seed ^ freq.to_bits()),
            hiss: [0.0; 2],
            hiss_k: s.noise_hz.map(hz),
            tilt: [0.0; 2],
            lean: [0.0; 2],
            lean_k: hz(0.35 * freq),
            tilt_k: hz((4.0 * freq).max(300.0)),
            heard: 0.0,
            amp,
            level_db: 0.0,
            harmonic: articulation == Articulation::Harmonic || pinch,
            trem_rate: if articulation == Articulation::Tremolo && !pizz {
                12.0 / sr
            } else {
                0.0
            },
            trem_phase: 0.0,
            bartok_snap: if bartok { 1.0 } else { 0.0 },
            trill_hi: false,
            finger_damp: 0.0,
            finger_tap: 0.0,
            expr: PitchExpr::new(articulation, sample_rate),
            tuned_hz: freq,
            tuned: 0.0,
            place: 0.0,
            fade: 0.0,
            fade_step: 1.0 / (if pizz { 0.001 } else { up.max(0.004) } * sr),
            released: silent,
            env: if silent { 0.0 } else { 0.5 },
            sample_rate: sr,
        };
        v.tune(p);
        v.now = v.aim(p);
        if !pizz {
            v.seed();
        }
        v
    }

    /// 弦が弓に引かれては滑り戻る動き(ヘルムホルツ運動)の波を、落ち着いた大きさの半分ほど入れておく。
    /// 折れ目が 2 つの動きや、1 周期に 2 回滑る音程の上ずった鳴り方に入らないように。
    /// 聞こえる大きさは、弓の立ち上がりに合わせて出口で上げる([`Self::fade`])
    fn seed(&mut self) {
        let [beta, _, speed] = self.now;
        let (mask, period) = (self.mask, self.player.period);
        let Some([nut, bridge, _]) = &mut self.lines else {
            return;
        };
        // 弓の所の速さが、1 周期のうち 1 − β の間は弓と同じ、β の間は逆向きの速い滑りになる、行きと帰りの鋸の歯の波
        let size = 0.5 * speed / beta;
        let saw = |t: f32| size * (0.5 - (t + 0.3).rem_euclid(1.0));
        for (line, share, sign, late) in [(nut, 1.0 - beta, 1.0, beta), (bridge, beta, -1.0, 0.0)] {
            let mut l = line.span();
            for d in 1..=((share * period) as usize + 4).min(mask) {
                let t = -(d as f32) / period - late;
                l.change(0usize.wrapping_sub(d) & mask, |_| sign * saw(t));
            }
        }
    }

    /// 今の高さに合わせて、弦の減り方を決める
    fn tune(&mut self, p: &AcousticBowParams) {
        let s = p.model.spec();
        let (sr, freq) = (self.sample_rate, self.player.sounding());
        self.tuned_hz = freq;
        let oct = (freq / lowest(s)).log2();
        let at = |(t, up): (f32, f32)| t * up.powf(oct);
        let period = sr / freq;
        let w1 = TAU * freq / sr;
        let t1 = at(if self.pluck.0 > 0.0 { s.t_pizz } else { s.t60 });
        let f2 = 4000.0f32.max(3.0 * freq).min(0.4 * sr);
        // 強く押し付けるほど・駒に寄せるほど、弦の折れ目が弓の所で鋭く立て直され、高い倍音が残る
        self.tuned = self.press(p);
        self.place = p.bow_position;
        let clear = 9.0_f32.powf(p.brightness - 0.5)
            * 5.0_f32.powf(self.tuned - 0.5)
            * 4.0_f32.powf(p.bow_position - 0.5)
            * if self.harmonic { 0.35 } else { 1.0 };
        let t2 = (at(s.t_4k) * clear * 4000.0 / f2).min(0.8 * t1);
        let fall = decay_gain(period, t2, sr) / decay_gain(period, t1, sr);
        let loss = one_pole(w1, TAU * f2 / sr, fall * fall);
        let mag = (1.0 - loss) / (1.0 + loss * loss - 2.0 * loss * w1.cos()).sqrt();
        // 直流での倍率は必ず 1 未満(定理 10.1 の g)
        let unit = |t: f32| (decay_gain(period, t, sr) / mag).min(0.999);
        self.loss = loss;
        self.gain = [unit(t1), unit(0.7 * t1)];
        self.fixed = one_pole_delay(loss, w1);
        self.damp_gain =
            (decay_gain(period, at(s.t_off), sr) / decay_gain(period, t1, sr)).min(1.0);
        let (sin, cos) = (0.5 * period / sr).clamp(0.002, 0.05).sin_cos();
        self.turn = (cos, sin);
        self.level_db = s.level_up * oct;
    }

    /// 弓を止めずに次の音へ移る
    pub(crate) fn glide_to(&mut self, freq: f32, articulation: Articulation) {
        let freq = clean_freq(freq, self.sample_rate);
        // 指が弦を押さえ替える間に高さが移る。大きく跳ぶほど、少し長い
        let far = (freq / self.player.freq()).log2().abs();
        self.player.glide_to(freq, 0.012 + 0.012 * far.min(2.0));
        self.expr = PitchExpr::new(articulation, self.sample_rate);
        self.ratio = 1.0;
        if articulation == Articulation::Accent {
            self.bite.0 = 0.7;
        }
    }

    pub fn note_off(&mut self) {
        self.released = true;
    }

    pub fn finished(&self) -> bool {
        self.released && self.env < SILENT
    }

    /// `mid` に 2 か所の振動の平均、`side` に差の半分を書く。`stop` なら鳴り終わる手前で止める。
    /// 返り値は作ったサンプル数
    pub fn render_block(
        &mut self,
        p: &AcousticBowParams,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> usize {
        let Some(mut lines) = self.lines.take() else {
            if stop && self.finished() {
                return 0;
            }
            mid.fill(0.0);
            side.fill(0.0);
            return mid.len();
        };
        let [a, b, c] = &mut lines;
        let done = self.run(p, [a.span(), b.span(), c.span()], mid, side, stop);
        self.lines = Some(lines);
        done
    }

    /// 弓圧: つまみと、強いノートほど自動で増える分
    fn press(&self, p: &AcousticBowParams) -> f32 {
        p.bow_pressure + 0.45 * (self.vel - 0.6)
    }

    /// 弾き方(弓の位置・力・速さ)の狙い
    fn aim(&self, p: &AcousticBowParams) -> [f32; 3] {
        let beta = p.beta() * if self.harmonic { 1.2 } else { 1.0 };
        // 高い音でも、弓と駒の間に波の入る余地を残す
        let beta = beta.max(2.6 / self.player.period).clamp(0.02, 0.45);
        let sway = 0.04 * self.player.force_sway();
        let speed = 0.05
            * 9.0_f32.powf(self.vel)
            * 3.0_f32.powf(p.bow_speed - 0.5)
            * (1.0 + sway + 0.06 * self.player.swing);
        // 鳴る力の幅(下限〜上限)は弓の位置で大きく変わる(シェレンの図)。その幅の中での位置として決める
        let press = self.press(p) + 0.5 * sway;
        // 駒に寄せるほど幅が狭まるので、奏者は力を足す
        let near = (p.model.spec().beta / beta).max(1.0).powf(0.25);
        // 幅の外(2 回滑り・きしみ)へは出さない
        let share = (p.model.spec().force * near * 2.4_f32.powf(press - 0.5)).min(MAX_SHARE)
            * if self.harmonic { 0.6 } else { 1.0 };
        [beta, share / (beta * (STICK - SLIDE)), speed]
    }

    fn run(
        &mut self,
        p: &AcousticBowParams,
        [mut nut, mut bridge, mut cross]: [Span; 3],
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> usize {
        let s = p.model.spec();
        let mask = self.mask;
        let steady_art = self.trem_rate > 0.0 || self.expr.trill_state(self.sample_rate).is_some();
        let vib = if steady_art {
            Vibrato {
                cents: 0.0,
                hz: 0.0,
            }
        } else {
            Vibrato {
                cents: p.vibrato * s.vibrato.0,
                hz: p.vibrato_rate * s.vibrato.1,
            }
        };
        // 駒に寄せるほど弦は大きく振れる(速さ / 位置)。音の大きさはノートの強さで決まるように、半分以上を打ち消す
        let even = (p.beta() / s.beta).powf(0.7);
        let out = even * p.gain * s.level * self.amp * db_to_amp(self.level_db);
        let grain = 0.5 * p.rosin_noise;
        let tilt = 1.6 * (p.bow_position - 0.5);
        let hiss_level = 0.12 * s.noise * p.rosin_noise;
        let plucked = self.pluck.0 > 0.0;
        let fd_decay = (-1.0 / (0.0025 * self.sample_rate)).exp();
        let ft_decay = (-1.0 / (0.0016 * self.sample_rate)).exp();
        for (i, (m, sd)) in mid.iter_mut().zip(side.iter_mut()).enumerate() {
            if stop && self.finished() {
                return i;
            }
            // トリル・しゃくり・フォール等の高速ピッチ移動中は閉ループ耳補正を止めて干渉・揺らぎを防ぐ
            let trust =
                !plucked && !self.released && self.gesture.level > 0.7 && !self.expr.is_active();
            if self.player.step(
                self.heard,
                0.02,
                trust,
                vib,
                &mut self.expr,
                &mut self.ratio,
            ) {
                if (self.player.sounding() / self.tuned_hz - 1.0).abs() > 0.025
                    || (self.press(p) - self.tuned).abs() > 0.004
                    || p.bow_position != self.place
                {
                    self.tune(p);
                }
                // 弾き方は約 10ms で寄せる
                let k = (TICK as f32 / (0.01 * self.sample_rate)).min(1.0) / TICK as f32;
                let to = self.aim(p);
                for ((step, now), to) in self.step.iter_mut().zip(&self.now).zip(to) {
                    *step = (to - now) * k;
                }
            }
            for (now, step) in self.now.iter_mut().zip(&self.step) {
                *now += step;
            }
            let [beta, press, speed] = self.now;
            let w = self.write;
            let total = self.player.period - self.fixed;

            // 指板側から戻る波(指で跳ね返って逆向き)と、駒に着いた波
            let from_nut = -lagrange(&nut, w, mask, total * (1.0 - beta));
            let arrived = lagrange(&bridge, w, mask, total * beta);
            let across = lagrange(&cross, w, mask, total);
            // 駒: 2 つの向きの振れが少し混ざり、高い音ほど失って跳ね返る
            let (tc, ts) = self.turn;
            let x = [tc * arrived - ts * across, ts * arrived + tc * across];
            if self.released {
                self.damp += (1.0 - self.damp) * self.damp_k;
            }
            // トリル／指トレモロ: ヘルムホルツ振動を壊さないごく繊細な指腹ダンピング + 指板タップで滑らかかつ均一に押弦する
            if let Some(hi) = self.expr.trill_state(self.sample_rate) {
                if hi != self.trill_hi {
                    self.trill_hi = hi;
                    if hi {
                        self.finger_damp = 0.018;
                        self.finger_tap = 0.045 * speed;
                    } else {
                        self.finger_damp = 0.010;
                        self.finger_tap = -0.028 * speed;
                    }
                }
            }
            let damp = lerp(1.0, self.damp_gain, self.damp) * (1.0 - self.finger_damp);
            self.finger_damp *= fd_decay;
            for ((s, x), g) in self.loss_s.iter_mut().zip(x).zip(self.gain) {
                *s = g * damp * (1.0 - self.loss) * x + self.loss * *s;
            }
            let from_bridge = -self.loss_s[0];

            // 弓(か指)が弦に加える速さ
            let grip = self.gesture.next(!self.released);
            let white = self.noise.next();
            let mut turn_hiss = 0.0f32;
            let push = if plucked {
                let mut f = self.finger(speed);
                // バルトーク・ピチカート: 放した直後に指板への強いスナップ衝撃を足す
                if self.bartok_snap > 1e-3 {
                    f += 0.45 * speed * self.bartok_snap * white;
                    self.bartok_snap *= 0.992;
                }
                f
            } else if grip > 0.0 {
                // 弓トレモロ: 12 Hz の滑らかな余弦包絡で速度と弓圧を比例変調(シェレン上限を超えず均一で澄んだ揺らめき)
                let (vel_mod, press_mod) = if self.trem_rate > 0.0 {
                    self.trem_phase += self.trem_rate;
                    if self.trem_phase >= 1.0 {
                        self.trem_phase -= 1.0;
                    }
                    let c = (TAU * self.trem_phase).cos();
                    let stroke = 0.72 + 0.28 * c;
                    turn_hiss = 0.18 * (0.5 - 0.5 * c).powi(2);
                    (stroke, stroke)
                } else {
                    (1.0, 1.0)
                };
                let eff_speed = speed * grip * vel_mod;
                let force = press * eff_speed * press_mod * (1.0 + self.bite.0);
                self.bite.0 *= self.bite.1;
                let ruffle = if self.bow.slipping {
                    grain * white
                } else {
                    0.0
                };
                self.bow.rub(
                    eff_speed - (from_nut + from_bridge),
                    force * (1.0 + ruffle),
                    KNEE * eff_speed.max(1e-4),
                )
            } else {
                0.0
            };
            let tap_force = if self.finger_tap.abs() > 1e-6 {
                let f = self.finger_tap * (0.55 + 0.45 * white);
                self.finger_tap *= ft_decay;
                f
            } else {
                0.0
            };
            nut.change(w, |_| from_bridge + push + tap_force);
            bridge.change(w, |_| from_nut + push);
            cross.change(w, |_| self.loss_s[1]);
            self.write = (w + 1) & mask;
            self.heard = arrived;

            // 擦れの音: 滑っている間と弓返しの瞬間にだけわずかに増える
            let slip = if self.bow.slipping { 1.0 } else { 0.35 } + turn_hiss;
            for (lp, k) in self.hiss.iter_mut().zip(self.hiss_k) {
                *lp += k * (white * slip - *lp);
            }
            let hiss = (self.hiss[1] - self.hiss[0]) * hiss_level * grip * speed.sqrt();
            self.fade = (self.fade + self.fade_step).min(1.0);
            let out = out * self.fade;
            let u = (arrived + 0.4 * across + 0.3 * hiss) * out;
            let v = (0.25 * arrived + across + hiss) * out;
            // 駒のそばでは弓の毛の幅が 1 周期に占める分が増え、低い倍音が育ちにくい。指板の上では逆に高い倍音が鈍る
            let [lu, lv] = &mut self.lean;
            *lu += self.lean_k * (u - *lu);
            *lv += self.lean_k * (v - *lv);
            let (u, v) = (u - *lu, v - *lv);
            let colour = |x: f32, lp: &mut f32| {
                *lp += self.tilt_k * (x - *lp);
                x + tilt.max(0.0) * (0.35 * x - 0.8 * *lp) + tilt * (x - *lp)
            };
            let [tu, tv] = &mut self.tilt;
            let (u, v) = (colour(u, tu), colour(v, tv));
            *m = 0.5 * (u + v);
            *sd = 0.5 * (u - v);
            self.env = u.abs().max(v.abs()).max(self.env * 0.9995);
            // ピチカートは、鳴り止んだら終わる
            if plucked && self.env < SILENT {
                self.released = true;
            }
        }
        mid.len()
    }

    /// ピチカート: 指が弦を引いて(だんだん強く)、放す
    #[inline(always)]
    fn finger(&mut self, speed: f32) -> f32 {
        let (len, t) = &mut self.pluck;
        *t += 1.0;
        let release = 0.18 * *len;
        if *t <= *len {
            1.6 * speed * (*t / *len).powi(2)
        } else if *t < *len + release {
            1.6 * speed * (0.5 + 0.5 * (PI * (*t - *len) / release).cos())
        } else {
            0.0
        }
    }

    /// 1 サンプル作る([`Self::render_block`] の 1 サンプル版)。(平均, 差の半分)
    pub fn next_stereo(&mut self, p: &AcousticBowParams) -> (f32, f32) {
        let (mut m, mut s) = ([0.0], [0.0]);
        self.render_block(p, &mut m, &mut s, false);
        (m[0], s[0])
    }
}

/// 最低の開放弦の高さ(Hz)
fn lowest(s: &Spec) -> f32 {
    440.0 * 2.0_f32.powf((s.open[0] - 69.0) / 12.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustic_trial::*;

    const BOW: &str = "acoustic_bow";
    /// 楽器と、普段使う音域の低い・中くらい・高い音
    const RANGE: [(&str, [u8; 3]); 4] = [
        ("violin", [55, 76, 93]),
        ("viola", [48, 65, 81]),
        ("cello", [36, 53, 72]),
        ("contrabass", [28, 40, 55]),
    ];

    /// 定理 10.1: 摩擦の解は式を満たし、大きさは「静止摩擦 × 力」を超えない
    #[test]
    fn friction_solves_its_equation_and_stays_bounded() {
        let mut bow = Bow::default();
        let (mut stuck, mut slid) = (0, 0);
        for i in -400..=400 {
            for force in [0.0f32, 0.02, 0.3, 2.0, 40.0] {
                let (d, knee) = (i as f32 * 0.01, 0.05);
                let x = bow.rub(d, force, knee);
                assert!(x.abs() <= STICK * force * 1.000_01, "{d} {force}: {x}");
                assert!(x * d >= 0.0, "弓の向きに引く");
                let u = (d - x).abs();
                if bow.slipping {
                    let want = force * friction(u, knee);
                    assert!((x.abs() - want).abs() < 2e-3 * (1.0 + want), "{d} {force}");
                    slid += 1;
                } else {
                    assert!(u < 1e-6, "くっついている間は弓と同じ速さ");
                    stuck += 1;
                }
            }
        }
        assert!(stuck > 100 && slid > 100, "{stuck} / {slid}");
        assert!(friction(0.0, 0.1) <= STICK && friction(1e9, 0.1) >= SLIDE);
    }

    #[test]
    fn every_instrument_plays_in_tune_across_its_range_and_dynamics() {
        for (model, keys) in RANGE {
            let p = params(BOW, model, &[("vibrato", 0.0)]);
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

    #[test]
    fn a_harder_stroke_is_louder_and_a_heavier_bow_is_brighter() {
        for (model, keys) in RANGE {
            let p = params(BOW, model, &[("vibrato", 0.0)]);
            let at = |vel| Play::new(&p, keys[1], vel).dry();
            let (soft, hard) = (at(0.25), at(0.95));
            let (soft, hard) = (cut(&soft, 0.4, 0.9), cut(&hard, 0.4, 0.9));
            assert!(db(rms(hard) / rms(soft)) > 8.0, "{model}");
            assert!(
                shine(hard, hz(keys[1])) > shine(soft, hz(keys[1])) + 0.2,
                "{model}"
            );
            let press = |v: f64| {
                let p = params(BOW, model, &[("vibrato", 0.0), ("bow_pressure", v)]);
                let x = Play::new(&p, keys[1], 0.65).dry();
                shine(cut(&x, 0.4, 0.9), hz(keys[1]))
            };
            let (light, heavy) = (press(0.1), press(0.9));
            assert!(heavy > light + 0.3, "{model}: {light:.1} → {heavy:.1}");
        }
    }

    /// 駒に寄せると高い倍音が立ち、指板の上では丸くなる
    #[test]
    fn the_bow_position_moves_from_flute_like_to_glassy() {
        for (model, key) in [("violin", 62u8), ("cello", 45)] {
            let at = |v: f64| {
                let p = params(BOW, model, &[("vibrato", 0.0), ("bow_position", v)]);
                let x = Play::new(&p, key, 0.65).dry();
                shine(cut(&x, 0.4, 0.9), hz(key))
            };
            let [tasto, plain, ponticello] = [0.0, 0.5, 1.0].map(at);
            assert!(
                ponticello > plain + 2.0 && plain > tasto + 2.0,
                "{model}: {tasto:.1} / {plain:.1} / {ponticello:.1} dB"
            );
        }
    }

    #[test]
    fn slurs_keep_the_bow_moving_without_a_click() {
        for (model, keys) in RANGE {
            let p = params(BOW, model, &[("vibrato", 0.0)]);
            let key = keys[1];
            let x = Play {
                secs: 1.6,
                slur: &[(0.5, key + 4), (1.0, key - 3)],
                ..Play::new(&p, key, 0.7)
            }
            .dry();
            let steady = step(cut(&x, 0.3, 0.5));
            for at in [0.5, 1.0] {
                let join = cut(&x, at - 0.01, at + 0.08);
                assert!(step(join) < 1.8 * steady, "{model} {at}");
                assert!(rms(join) > 0.35 * rms(cut(&x, 0.3, 0.5)), "{model} {at}");
            }
            for (a, k) in [(0.7, key + 4), (1.25, key - 3)] {
                let off = off_tune(cut(&x, a, a + 0.3), hz(k));
                assert!(off.abs() < 15.0, "{model} {k}: {off:+.1}");
            }
        }
    }

    /// ビブラートは、音の頭ではまっすぐで、後から掛かる
    #[test]
    fn vibrato_starts_late() {
        let p = params(BOW, "violin", &[("vibrato", 1.0)]);
        let x = Play {
            secs: 2.0,
            ..Play::new(&p, 69, 0.7)
        }
        .dry();
        let sway = |a: f32| {
            let all: Vec<f64> = (0..20)
                .map(|i| {
                    off_tune(
                        cut(&x, a + 0.01 * i as f32, a + 0.21 + 0.01 * i as f32),
                        440.0,
                    )
                })
                .collect();
            let (lo, hi) = all
                .iter()
                .fold((1e9f64, -1e9f64), |(l, h), v| (l.min(*v), h.max(*v)));
            hi - lo
        };
        // 0.2 秒の窓ではならされるので、値は深さそのものではない
        assert!(
            sway(1.2) > 2.0 * sway(0.05),
            "{} / {}",
            sway(1.2),
            sway(0.05)
        );
    }

    #[test]
    fn letting_go_rings_out_and_ends() {
        for (model, keys) in RANGE {
            let p = params(BOW, model, &[]);
            let mut v = Play::new(&p, keys[0], 0.8).voice();
            let (mut m, mut s) = ([0.0; 256], [0.0; 256]);
            for _ in 0..100 {
                v.render_block(&p, &mut m, &mut s, false);
            }
            assert!(rms(&m) > 1e-3 && !v.finished(&p), "{model}");
            v.note_off();
            let mut blocks = 0;
            while !v.finished(&p) && blocks < 2000 {
                v.render_block(&p, &mut m, &mut s, true);
                blocks += 1;
            }
            let secs = blocks as f32 * 256.0 / SR;
            assert!((0.05..4.0).contains(&secs), "{model}: {secs} 秒");
        }
    }

    /// 奏法 palm_mute はピチカート: すぐ鳴って、弓を使わずに消えていく
    #[test]
    fn pizzicato_speaks_at_once_and_dies_away() {
        for (model, keys) in RANGE {
            let p = params(BOW, model, &[("vibrato", 0.0)]);
            let x = Play {
                art: Articulation::PalmMute,
                secs: 1.5,
                ..Play::new(&p, keys[1], 0.8)
            }
            .dry();
            let (head, tail) = (rms(cut(&x, 0.0, 0.1)), rms(cut(&x, 1.2, 1.5)));
            assert!(head > 1e-3 && tail < 0.1 * head, "{model}: {head} → {tail}");
            let off = off_tune(cut(&x, 0.03, 0.33), hz(keys[1]));
            assert!(off.abs() < 12.0, "{model}: {off:+.1}");
        }
    }

    /// 段を通した音は、どの楽器も似た大きさで、割れない
    #[test]
    fn recorded_levels_are_even_and_do_not_clip() {
        for (model, keys) in RANGE {
            let p = params(BOW, model, &[]);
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

    /// どんなつまみ・高さ・つなぎでも、10 秒弾き続けて発散しない
    #[test]
    fn ten_seconds_of_abuse_never_blow_up() {
        for (i, (model, _)) in RANGE.into_iter().enumerate() {
            let (dry, wet) = torture(BOW, model, 11 + i as u32);
            assert!(dry < 3.0 && wet < 6.0, "{model}: 声 {dry} / 録音 {wet}");
        }
    }

    #[test]
    fn new_bow_articulations_are_musical_and_bounded() {
        let p = params(BOW, "violin", &[("vibrato", 0.0)]);
        let norm = Play {
            secs: 1.0,
            ..Play::new(&p, 69, 0.8)
        }
        .dry();
        let ghost = Play {
            art: Articulation::GhostNote,
            secs: 1.0,
            ..Play::new(&p, 69, 0.8)
        }
        .dry();
        let bartok = Play {
            art: Articulation::Slap,
            secs: 1.0,
            ..Play::new(&p, 69, 0.8)
        }
        .dry();
        let trem = Play {
            art: Articulation::Tremolo,
            secs: 1.0,
            ..Play::new(&p, 69, 0.8)
        }
        .dry();
        let pinch = Play {
            art: Articulation::PinchHarmonic,
            secs: 1.0,
            ..Play::new(&p, 69, 0.8)
        }
        .dry();
        for xs in [&ghost, &bartok, &trem, &pinch] {
            assert!(xs.iter().all(|v| v.is_finite() && v.abs() < 6.0));
        }
        // GhostNote は通常より控えめ
        assert!(rms(cut(&ghost, 0.2, 0.8)) < rms(cut(&norm, 0.2, 0.8)) * 0.75);
        // Bartok pizz は強い頭を持ち減衰する
        assert!(rms(cut(&bartok, 0.0, 0.1)) > 1e-3);
        assert!(rms(cut(&bartok, 0.7, 1.0)) < rms(cut(&bartok, 0.0, 0.1)) * 0.25);
        // 弓トレモロは持続して鳴り、ヘルムホルツ運動が崩れて荒ぶらない(音程が破綻しない)
        assert!(rms(cut(&trem, 0.2, 0.9)) > 1e-3);
        let trem_err = off_tune(cut(&trem, 0.2, 0.8), hz(69));
        assert!(
            trem_err.abs() < 25.0,
            "violin tremolo pitch drifted / chaotic: {trem_err:+.1} cents"
        );
    }
}
