//! 生の弦楽器の物理モデル `acoustic_string`(グランドピアノ・アップライトピアノ・鉄弦アコギ・ナイロンギター・ウッドベース)。
//!
//! 音は次の順に通る:
//!
//! 1. **弦**([`AcousticStringVoice`]、1 音に 1 つ): 縦と横の 2 つの振れを 1 本ずつの遅延線で回す。周期と減り方がわずかに違い、
//!    駒で少しずつ混ざる(うなりと、はじめ速く後はゆっくりの 2 段の減衰。定理 9.1)。1 周ごとに、弦の硬さで高い倍音ほど
//!    上ずる分散(1 次オールパスの列。定理 9.2)と、高い音ほど速く減るローパスを通る
//! 2. **弾き方**: ピアノはフェルトのハンマーが弦に当たって離れるまでを計算する(力は食い込みの 2 乗。定理 9.3)。
//!    強く弾くほど接触が短く、鋭い倍音が立つ。ギターとベースは、指・ピックが弦を引いて放すまで。どちらも弾く位置の
//!    櫛形と、打鍵・指の擦れの雑音が付く
//! 3. **共鳴弦**([`AcousticStringStage`]、ここからはトラックに 1 つ): 鳴っていない弦 64 個の共鳴(定理 9.4)。
//!    ダンパーペダルを踏むと全部の弦が、踏まなければ押さえている鍵の弦(ギター・ベースは開放弦)が響く
//! 4. **胴・響板**: 16 個の固有の鳴り(定理 9.5)。3 個の放射点へ、点ごとに違う割合で出す
//! 5. **録音**: 放射点の音を [`StudioMicStage`](crate::StudioMicStage) で 1 回だけ録る(部屋・立て方・マイクは楽器ごとの既定がある)
//!
//! 声は、胴の 2 か所(ピアノは低音側と高音側の駒、ギターとベースは弦のまんなか側と駒)に伝わる振動を
//! 「左 = 1 か所目、右 = 2 か所目」のステレオとして出す。3 以降を通さなくても、胴の無い乾いたステレオの音になる。
//!
//! 式の性質は `proofs/GlauxTheory/AcousticString.lean` の定理 9.1〜9.5 に対応する。
//! 弦の遅延線は [`crate::string_pool`] から借りる。[`AcousticStringStage::new`] のほかは、オーディオスレッドで確保しない。

use crate::expr::PitchExpr;
use crate::modfx::{choice, e, f, fs, get};
use crate::string_pool::{StringBuf, STRING_LEN};
use crate::studio_mic::{
    MicKind, Miking, Polar, RoomKind, SourcePoint, StudioMicSetup, StudioMicStage,
};
use crate::zerobuf::ZeroBuf;
use glaux_core::{Articulation, ParamMap, ParamSpec};
use std::f32::consts::{PI, TAU};

/// 楽器の種類の名前(`model` のつまみ)
pub const MODEL_NAMES: [&str; 5] = [
    "grand_piano",
    "upright_piano",
    "steel_guitar",
    "nylon_guitar",
    "upright_bass",
];

pub static ACOUSTIC_STRING_SPECS: &[ParamSpec] = &[
    e("model", "楽器", &MODEL_NAMES, "grand_piano", "鳴らす楽器。grand_piano はグランドピアノ(低音から高音まで左右に広がる)、upright_piano はアップライト(短めで素朴、中域が近い)、steel_guitar は鉄弦のアコギ(きらびやか。ストローク・アルペジオ)、nylon_guitar はナイロン弦のギター(丸く温かい。ボサノバ・独奏)、upright_bass はウッドベース(指で弾くジャズ・アコースティックの低音)。胴・減衰・録り方の既定もこれで決まる。"),
    f("hammer_hardness", "打つ硬さ", None, 0.0, 1.0, 0.5, "ハンマー(ピアノ)・ピックや指(ギター、ベース)の硬さ。0.5 がその楽器の普通。上げると接触が短くなり、立ち上がりが鋭く明るい(使い込んだピアノ・硬いピック)。下げると丸く柔らかい(新しいフェルト・指の腹)。強く弾くほど明るくなるのは、どの硬さでも同じ。"),
    f("pluck_pos", "弾く位置", None, 0.0, 0.5, 0.0, "弦のどこを打つ・弾くか(弦の長さに対する、端からの割合)。0 はその楽器の普通の位置。0.05〜0.1 は駒のそばで硬く細い音、0.2〜0.3 はサウンドホールの上の太い音、0.5 はまんなかで、偶数の倍音が消えたやわらかい音。"),
    f("inharmonicity", "弦の硬さ", None, 0.0, 3.0, 1.0, "弦の硬さで、高い倍音がどれだけ上ずるか(倍率)。1 がその楽器の普通、0 は上ずらない(シンセのようにきれいに揃う)、2〜3 は小さなピアノ・太い弦の、鐘に近い張りのある低音。"),
    f("body_size", "胴の響き", None, 0.0, 1.0, 0.5, "胴・響板の鳴りの量。0.5 が普通。上げると箱の低い鳴りと厚みが増え、下げると弦そのものの音が前に出て細く軽くなる(伴奏で低域を空けたいときに 0.2〜0.3)。"),
    f("sympathetic", "共鳴弦", None, 0.0, 1.0, 0.4, "弾いていない弦がつられて鳴る量。ピアノはペダルを踏んだとき・ほかの鍵を押さえているときに、ギターとベースは開放弦が鳴る。上げると和音の後ろに薄い光の膜のような響き、0 で無し。"),
    fs("decay", "鳴りの長さ", Some("x"), 0.1, 3.0, 1.0, 0.5, "弦の鳴りの長さ(倍率)。1 がその楽器の普通(低い音ほど長い)。0.3〜0.6 でミュート気味・古い弦、1.5 以上で長く伸びる。鍵を離した後の長さは変わらない。"),
    f("brightness", "明るさ", None, 0.0, 1.0, 0.5, "高い倍音がどれだけ長く残るか。0.5 が普通。上げると新しい弦のきらめきが続き、下げると立ち上がりの後すぐに丸くなる(古い弦・フェルトを挟んだピアノ)。立ち上がりそのものの鋭さは hammer_hardness。"),
    f("detune_2pol", "うなり", None, 0.0, 1.0, 0.35, "弦の縦と横の振れ(ピアノは 1 つの音に張った 2〜3 本の弦)の音程の差。0 でほぼまっすぐ、0.2〜0.5 で生の弦らしいゆっくりした揺らぎ、1 で調律の狂った古いピアノのような揺れ。"),
    f("noise_detail", "演奏の雑音", None, 0.0, 1.0, 0.5, "打鍵のコトッという音・鍵を離す音(ピアノ)、指が弦に触れる・擦れる音(ギター、ベース)の量。0.3〜0.6 で人が弾いている近さ、0 で無し。伴奏に埋めるなら少なめに。"),
    f("pedal", "ダンパーペダル", None, 0.0, 1.0, 0.0, "ダンパーペダル(CC64)。0.75 以上で踏んだ状態: 鍵を離しても音が伸び、ほかの弦も一斉に響く。0.25〜0.75 は半分踏み(少し早く止まる)。device/pedal のオートメーションで、和音が変わる所で 0 に戻して踏み替える。鍵盤で弾くときは実際のペダルでも効く。ギターとベースでは、弾いた音を鳴りっぱなしにする。"),
    e("room", "部屋", &["auto", "dead_booth", "wood_room", "drum_room", "dry_close"], "auto", "録る部屋。auto は楽器に合った部屋(ピアノは wood_room、ギターとベースは dead_booth)。dead_booth は響きの短いブース、wood_room は木の部屋の自然な空気、drum_room は天井の高い部屋、dry_close は響き無し。"),
    e("miking", "立て方", &["auto", "mono_close", "xy", "ortf", "ab_spaced", "ms"], "auto", "マイクの立て方。auto は楽器に合った立て方(ピアノとナイロンは ortf で低音が左・高音が右に広がる、鉄弦は xy、ベースは mono_close でまんなかに)。xy はモノラルにしても痩せない、ortf は自然な広がり、ab_spaced は広く包む、ms は正面が芯、mono_close は 1 本。"),
    e("mic", "マイク", &["auto", "condenser", "ribbon", "dynamic", "small_diaphragm"], "auto", "マイクの種類。auto は楽器に合ったもの(グランドとベースは condenser、アップライトは ribbon、ギターは small_diaphragm)。condenser は艶、ribbon は高域が丸く温かい、dynamic は中高域が前に、small_diaphragm は細部と立ち上がり。"),
    fs("distance_m", "距離", Some("m"), 0.0, 2.5, 0.0, 0.5, "楽器からマイクまでの距離。0 は楽器に合った距離(ピアノ 0.7〜0.8、ギター 0.4、ベース 0.3)。近いほど細部と低音が太く、左右にも広い。1.5 以上で部屋の響きが前に出て奥に引っ込む。"),
    f("room_mic", "部屋のマイク", None, 0.0, 1.0, 0.12, "後ろに立てた部屋のマイクを混ぜる量。0.1〜0.2 で奥行き、0.4 以上でホールの客席寄り。ベースや、混みあった曲の伴奏では 0〜0.1。"),
    f("preamp", "プリアンプ", None, 0.0, 1.0, 0.15, "マイクプリの色(わずかな歪み)。0.1〜0.3 で艶と密度、0.5 以上で太く押し出す。0 で色付け無し。"),
    f("gain_db", "音量", Some("dB"), -24.0, 12.0, 0.0, "楽器の大きさ(マイクの手前)。大きくするほど preamp も深く掛かる。"),
];

// ============================== 楽器ごとの表 =============================

/// 楽器の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringModel {
    GrandPiano,
    UprightPiano,
    SteelGuitar,
    NylonGuitar,
    UprightBass,
}

/// 胴の固有の鳴り 1 つ: 周波数・鋭さ・放射点ごとの強さ(符号は向き)
type Mode = (f32, f32, [f32; 3]);
const MODES: usize = 16;

/// 楽器の物理の値
struct Spec {
    /// 打弦(ピアノ)か、撥弦か
    piano: bool,
    /// 弾く位置(弦の長さに対する割合)
    pos: f32,
    /// 弦の硬さ B: MIDI 60 での値と、1 オクターブ下がる・上がるごとの倍率
    b60: f32,
    b_down: f32,
    b_up: f32,
    /// 基音の減衰(60dB 減るまでの秒): MIDI 60 での値と、1 オクターブごとの倍率(下・上)
    t60: f32,
    t_down: f32,
    t_up: f32,
    /// 横の振れの長さの倍率・弾いたときに入る割合・胴を鳴らす割合
    long: f32,
    share: [f32; 2],
    hear: [f32; 2],
    /// 4kHz の倍音の減衰(秒)と、低い弦での倍率(1 オクターブごと)
    t_4k: f32,
    t_4k_down: f32,
    /// 鍵を離した・指で止めた後の長さ(秒)
    t_off: f32,
    /// 接触の長さ(秒、MIDI 60、強さ 0.7)と、1 オクターブ下がる・上がるごとの倍率
    touch: f32,
    touch_down: f32,
    touch_up: f32,
    /// 指・ピックが弦を抜ける長さ(秒、硬さ 0.5)。ピアノでは使わない
    release: f32,
    /// 縦と横の音程の差(セント、つまみ 1 のとき)
    cents: f32,
    /// 音量: MIDI 60 での倍率と、1 オクターブ下がる・上がるごとの dB
    level: f32,
    level_down: f32,
    level_up: f32,
    /// 固有の鳴りのほかに、板全体から出る割合(放射点 × 胴の 2 か所)
    direct: [[f32; 2]; 3],
    /// 高い音ほどよく放射する分: 効き始める周波数(Hz)と、それより上に足す倍率
    air: (f32, f32),
    /// 放射の低域の切れ目(Hz)と、放射点ごとの高域の切れ目(Hz)
    low_cut: f32,
    high_cut: [f32; 3],
    modes: [Mode; MODES],
    /// 放射点
    points: [SourcePoint; 3],
    /// 録り方の既定
    studio: (RoomKind, Miking, MicKind, f32),
    /// 雑音の大きさ
    noise: f32,
}

const fn pt(x: f32, y: f32, z: f32, hf: f32) -> SourcePoint {
    SourcePoint {
        pos: [x, y, z],
        directivity_hf: hf,
    }
}

static GRAND: Spec = Spec {
    piano: true,
    pos: 0.12,
    b60: 3.6e-4,
    b_down: 0.62,
    b_up: 2.6,
    t60: 6.5,
    t_down: 0.95,
    t_up: 0.5,
    long: 2.6,
    share: [0.96, 0.28],
    hear: [1.0, 0.8],
    t_4k: 2.2,
    t_4k_down: 1.4,
    t_off: 0.22,
    touch: 0.0013,
    touch_down: 1.16,
    touch_up: 0.72,
    release: 0.00000,
    cents: 2.2,
    level: 0.12,
    level_down: 1.5,
    level_up: -2.5,
    direct: [[0.95, 0.1], [0.1, 0.95], [0.25, 0.25]],
    air: (4000.0, 16.0),
    low_cut: 45.0,
    high_cut: [8000.0, 12_000.0, 16_000.0],
    modes: [
        (49.0, 14.0, [2.1, 0.6, 0.3]),
        (67.0, 16.0, [2.4, -0.6, 0.6]),
        (92.0, 18.0, [2.4, 1.2, 0.3]),
        (118.0, 18.0, [1.68, -1.2, 0.48]),
        (147.0, 20.0, [1.44, 1.2, -0.48]),
        (184.0, 20.0, [-1.44, 1.44, 0.48]),
        (232.0, 20.0, [0.3, 0.3, 0.12]),
        (291.0, 20.0, [0.3, -0.36, 0.12]),
        (368.0, 18.0, [-0.24, 0.36, 0.18]),
        (463.0, 18.0, [0.18, 0.22, -0.14]),
        (587.0, 16.0, [0.14, -0.22, 0.14]),
        (742.0, 16.0, [-0.24, 0.4, 0.24]),
        (985.0, 14.0, [0.24, 0.32, -0.24]),
        (1370.0, 12.0, [0.16, -0.32, 0.32]),
        (1980.0, 10.0, [-0.16, 0.24, 0.32]),
        (2900.0, 8.0, [0.08, 0.24, 0.32]),
    ],
    points: [
        pt(-0.45, 0.3, 0.0, 0.3),
        pt(0.4, 0.0, 0.0, 0.35),
        pt(0.0, -0.2, 0.2, 0.5),
    ],
    studio: (RoomKind::WoodRoom, Miking::Ortf, MicKind::Condenser, 0.8),
    noise: 1.0,
};

static UPRIGHT: Spec = Spec {
    piano: true,
    pos: 0.125,
    b60: 5.5e-4,
    b_down: 0.8,
    b_up: 2.6,
    t60: 5.5,
    t_down: 1.0,
    t_up: 0.5,
    long: 2.3,
    share: [0.96, 0.3],
    hear: [1.0, 0.8],
    t_4k: 1.7,
    t_4k_down: 1.35,
    t_off: 0.16,
    touch: 0.0014,
    touch_down: 1.16,
    touch_up: 0.72,
    release: 0.00000,
    cents: 3.4,
    level: 0.082,
    level_down: 1.5,
    level_up: -2.0,
    direct: [[0.85, 0.15], [0.15, 0.85], [0.2, 0.2]],
    air: (3600.0, 15.0),
    low_cut: 70.0,
    high_cut: [7500.0, 11_000.0, 15_000.0],
    modes: [
        (72.0, 12.0, [1.25, 0.5, 0.25]),
        (98.0, 14.0, [3.15, -0.9, 0.9]),
        (131.0, 15.0, [2.16, 1.08, 0.27]),
        (167.0, 16.0, [1.89, -1.35, 0.54]),
        (208.0, 16.0, [0.36, 0.36, -0.12]),
        (259.0, 16.0, [-0.36, 0.36, 0.12]),
        (322.0, 16.0, [0.3, 0.36, 0.18]),
        (401.0, 15.0, [0.3, -0.42, 0.18]),
        (503.0, 14.0, [-0.3, 0.42, 0.18]),
        (634.0, 14.0, [0.32, 0.48, -0.32]),
        (812.0, 12.0, [0.32, -0.4, 0.32]),
        (1050.0, 12.0, [-0.24, 0.4, 0.32]),
        (1390.0, 10.0, [0.24, 0.32, -0.32]),
        (1850.0, 10.0, [0.16, -0.24, 0.32]),
        (2500.0, 8.0, [-0.16, 0.16, 0.24]),
        (3400.0, 8.0, [0.08, 0.16, 0.24]),
    ],
    points: [
        pt(-0.35, 0.1, -0.2, 0.3),
        pt(0.35, 0.1, 0.1, 0.3),
        pt(0.0, -0.1, 0.3, 0.5),
    ],
    studio: (RoomKind::WoodRoom, Miking::Ortf, MicKind::Ribbon, 0.7),
    noise: 1.4,
};

static STEEL: Spec = Spec {
    piano: false,
    pos: 0.17,
    b60: 6.0e-5,
    b_down: 1.5,
    b_up: 0.9,
    t60: 3.8,
    t_down: 1.35,
    t_up: 0.6,
    long: 2.0,
    share: [0.8, 0.5],
    hear: [1.0, 0.5],
    t_4k: 1.4,
    t_4k_down: 0.8,
    t_off: 0.09,
    touch: 0.0022,
    touch_down: 1.05,
    touch_up: 0.95,
    release: 0.00006,
    cents: 1.8,
    level: 0.21,
    level_down: 0.0,
    level_up: 0.0,
    direct: [[0.5, 0.12], [0.08, 0.58], [0.12, 0.17]],
    air: (2500.0, 2.8),
    low_cut: 130.0,
    high_cut: [9000.0, 13_000.0, 4000.0],
    modes: [
        (102.0, 14.0, [0.1, 0.25, 0.6]),
        (196.0, 18.0, [0.4, 1.0, -0.7]),
        (226.0, 20.0, [0.3, 0.6, 0.3]),
        (282.0, 22.0, [-0.4, 0.5, 0.2]),
        (375.0, 24.0, [0.4, 0.7, 0.4]),
        (437.0, 24.0, [0.4, -0.5, 0.2]),
        (522.0, 22.0, [-0.3, 0.6, 0.2]),
        (644.0, 22.0, [0.4, 0.5, -0.2]),
        (790.0, 20.0, [0.3, -0.5, 0.2]),
        (978.0, 18.0, [-0.3, 0.5, 0.2]),
        (1240.0, 16.0, [0.4, 0.5, -0.1]),
        (1610.0, 14.0, [0.3, -0.4, 0.1]),
        (2150.0, 12.0, [-0.3, 0.5, 0.1]),
        (2950.0, 10.0, [0.4, 0.5, 0.0]),
        (4300.0, 8.0, [0.4, -0.4, 0.0]),
        (6500.0, 6.0, [0.3, 0.4, 0.0]),
    ],
    points: [
        pt(-0.3, 0.0, 0.1, 0.4),
        pt(0.2, 0.0, 0.0, 0.3),
        pt(0.0, 0.0, 0.0, 0.1),
    ],
    studio: (
        RoomKind::DeadBooth,
        Miking::Xy,
        MicKind::SmallDiaphragm,
        0.4,
    ),
    noise: 1.0,
};

static NYLON: Spec = Spec {
    piano: false,
    pos: 0.22,
    b60: 3.0e-5,
    b_down: 1.3,
    b_up: 1.0,
    t60: 2.6,
    t_down: 1.3,
    t_up: 0.62,
    long: 1.9,
    share: [0.8, 0.5],
    hear: [1.0, 0.45],
    t_4k: 0.65,
    t_4k_down: 0.8,
    t_off: 0.1,
    touch: 0.0032,
    touch_down: 1.05,
    touch_up: 0.95,
    release: 0.00016,
    cents: 1.5,
    level: 0.22,
    level_down: 0.0,
    level_up: 0.0,
    direct: [[0.5, 0.15], [0.1, 0.6], [0.15, 0.2]],
    air: (1500.0, 1.0),
    low_cut: 120.0,
    high_cut: [5000.0, 7000.0, 3000.0],
    modes: [
        (94.0, 12.0, [0.1, 0.25, 0.65]),
        (178.0, 16.0, [0.4, 1.1, -0.7]),
        (212.0, 18.0, [0.3, 0.6, 0.3]),
        (258.0, 20.0, [-0.4, 0.5, 0.2]),
        (332.0, 20.0, [0.4, 0.7, 0.4]),
        (405.0, 20.0, [0.4, -0.5, 0.2]),
        (478.0, 20.0, [-0.3, 0.6, 0.2]),
        (590.0, 18.0, [0.4, 0.5, -0.2]),
        (715.0, 18.0, [0.3, -0.5, 0.2]),
        (880.0, 16.0, [-0.3, 0.4, 0.2]),
        (1100.0, 14.0, [0.3, 0.4, -0.1]),
        (1420.0, 12.0, [0.3, -0.3, 0.1]),
        (1880.0, 10.0, [-0.2, 0.3, 0.1]),
        (2500.0, 8.0, [0.2, 0.3, 0.0]),
        (3400.0, 8.0, [0.2, -0.2, 0.0]),
        (4800.0, 6.0, [0.1, 0.2, 0.0]),
    ],
    points: [
        pt(-0.3, 0.0, 0.1, 0.4),
        pt(0.2, 0.0, 0.0, 0.3),
        pt(0.0, 0.0, 0.0, 0.1),
    ],
    studio: (
        RoomKind::DeadBooth,
        Miking::Ortf,
        MicKind::SmallDiaphragm,
        0.45,
    ),
    noise: 0.9,
};

static BASS: Spec = Spec {
    piano: false,
    pos: 0.2,
    b60: 4.0e-5,
    b_down: 1.4,
    b_up: 1.0,
    t60: 1.5,
    t_down: 1.75,
    t_up: 0.6,
    long: 1.7,
    share: [0.7, 0.6],
    hear: [1.0, 0.5],
    t_4k: 0.18,
    t_4k_down: 0.9,
    t_off: 0.12,
    touch: 0.0045,
    touch_down: 1.1,
    touch_up: 0.9,
    release: 0.0012,
    cents: 2.0,
    level: 0.55,
    level_down: 0.0,
    level_up: 0.0,
    direct: [[0.06, 0.35], [0.05, 0.1], [0.3, 0.03]],
    air: (1500.0, 0.2),
    low_cut: 45.0,
    high_cut: [2600.0, 1200.0, 4500.0],
    modes: [
        (62.0, 8.0, [0.55, 1.32, 0.11]),
        (98.0, 12.0, [1.1, -0.44, 0.22]),
        (113.0, 14.0, [0.77, 0.55, 0.22]),
        (156.0, 16.0, [0.77, 0.33, -0.22]),
        (198.0, 16.0, [-0.66, 0.44, 0.22]),
        (236.0, 16.0, [0.52, 0.22, 0.15]),
        (291.0, 16.0, [0.38, -0.22, 0.22]),
        (365.0, 15.0, [-0.38, 0.15, 0.22]),
        (452.0, 14.0, [0.38, 0.15, -0.22]),
        (560.0, 12.0, [0.38, -0.08, 0.22]),
        (705.0, 12.0, [-0.3, 0.08, 0.22]),
        (890.0, 10.0, [0.3, 0.08, -0.22]),
        (1130.0, 10.0, [0.22, 0.0, 0.22]),
        (1480.0, 8.0, [-0.15, 0.0, 0.22]),
        (1990.0, 8.0, [0.15, 0.0, 0.22]),
        (2700.0, 6.0, [0.08, 0.0, 0.22]),
    ],
    points: [
        pt(0.0, 0.0, 0.0, 0.2),
        pt(0.1, 0.0, -0.1, 0.1),
        pt(0.0, 0.0, 0.5, 0.4),
    ],
    studio: (
        RoomKind::DeadBooth,
        Miking::MonoClose,
        MicKind::Condenser,
        0.3,
    ),
    noise: 1.0,
};

impl StringModel {
    fn parse(name: &str) -> Self {
        match name {
            "upright_piano" => StringModel::UprightPiano,
            "steel_guitar" => StringModel::SteelGuitar,
            "nylon_guitar" => StringModel::NylonGuitar,
            "upright_bass" => StringModel::UprightBass,
            _ => StringModel::GrandPiano,
        }
    }

    fn spec(self) -> &'static Spec {
        match self {
            StringModel::GrandPiano => &GRAND,
            StringModel::UprightPiano => &UPRIGHT,
            StringModel::SteelGuitar => &STEEL,
            StringModel::NylonGuitar => &NYLON,
            StringModel::UprightBass => &BASS,
        }
    }
}

/// `m60` を MIDI 60 の値とし、1 オクターブ下がるごとに `down` 倍・上がるごとに `up` 倍
fn by_octave(m60: f32, down: f32, up: f32, oct: f32) -> f32 {
    m60 * if oct < 0.0 {
        down.powf(-oct)
    } else {
        up.powf(oct)
    }
}

// ============================== 焼き込み ================================

/// 焼き込み済みパラメータ(1 トラック分)。録り方の `auto`(None・0)は楽器の既定に読み替える
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticStringParams {
    pub model: StringModel,
    pub hammer_hardness: f32,
    /// 0 = 楽器の普通の位置
    pub pluck_pos: f32,
    pub inharmonicity: f32,
    pub body_size: f32,
    pub sympathetic: f32,
    pub decay: f32,
    pub brightness: f32,
    pub detune_2pol: f32,
    pub noise_detail: f32,
    pub pedal: f32,
    pub room: Option<RoomKind>,
    pub miking: Option<Miking>,
    pub mic: Option<MicKind>,
    /// 0 = 楽器に合った距離
    pub distance_m: f32,
    pub room_mic: f32,
    pub preamp: f32,
    /// リニアゲイン(dB から変換済み)
    pub gain: f32,
}

fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

impl AcousticStringParams {
    pub(crate) fn from_map(map: &ParamMap) -> Self {
        let s = ACOUSTIC_STRING_SPECS;
        let mut p = AcousticStringParams {
            model: StringModel::parse(choice(map, s, "model")),
            hammer_hardness: 0.0,
            pluck_pos: 0.0,
            inharmonicity: 0.0,
            body_size: 0.0,
            sympathetic: 0.0,
            decay: 0.0,
            brightness: 0.0,
            detune_2pol: 0.0,
            noise_detail: 0.0,
            pedal: 0.0,
            room: match choice(map, s, "room") {
                "dead_booth" => Some(RoomKind::DeadBooth),
                "wood_room" => Some(RoomKind::WoodRoom),
                "drum_room" => Some(RoomKind::DrumRoom),
                "dry_close" => Some(RoomKind::DryClose),
                _ => None,
            },
            miking: match choice(map, s, "miking") {
                "mono_close" => Some(Miking::MonoClose),
                "xy" => Some(Miking::Xy),
                "ortf" => Some(Miking::Ortf),
                "ab_spaced" => Some(Miking::AbSpaced),
                "ms" => Some(Miking::Ms),
                _ => None,
            },
            mic: match choice(map, s, "mic") {
                "condenser" => Some(MicKind::Condenser),
                "ribbon" => Some(MicKind::Ribbon),
                "dynamic" => Some(MicKind::Dynamic),
                "small_diaphragm" => Some(MicKind::SmallDiaphragm),
                _ => None,
            },
            distance_m: 0.0,
            room_mic: 0.0,
            preamp: 0.0,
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
            "hammer_hardness" => self.hammer_hardness = unit,
            "pluck_pos" => self.pluck_pos = v.clamp(0.0, 0.5),
            "inharmonicity" => self.inharmonicity = v.clamp(0.0, 3.0),
            "body_size" => self.body_size = unit,
            "sympathetic" => self.sympathetic = unit,
            "decay" => self.decay = v.clamp(0.1, 3.0),
            "brightness" => self.brightness = unit,
            "detune_2pol" => self.detune_2pol = unit,
            "noise_detail" => self.noise_detail = unit,
            "pedal" => self.pedal = unit,
            "distance_m" => self.distance_m = v.clamp(0.0, 2.5),
            "room_mic" => self.room_mic = unit,
            "preamp" => self.preamp = unit,
            "gain_db" => self.gain = db_to_amp(v.clamp(-24.0, 12.0)),
            _ => return false,
        }
        true
    }

    /// 高さ `freq` の弦の硬さ B(n 番目の倍音は n f₀ √(1 + B n²))
    pub fn stiffness(&self, freq: f32) -> f32 {
        let s = self.model.spec();
        by_octave(s.b60, s.b_down, s.b_up, (freq / 261.6256).log2()) * self.inharmonicity
    }

    /// 録り方(`auto` は楽器の既定に)
    pub fn studio(&self) -> StudioMicSetup {
        let (room, miking, mic, distance) = self.model.spec().studio;
        StudioMicSetup {
            room: self.room.unwrap_or(room),
            miking: self.miking.unwrap_or(miking),
            mic: self.mic.unwrap_or(mic),
            polar: Polar::Cardioid,
            distance_m: if self.distance_m > 0.0 {
                self.distance_m
            } else {
                distance
            },
            angle_deg: 0.0,
            room_mic: self.room_mic,
            width: 1.0,
            preamp: self.preamp,
            mix: 1.0,
        }
    }
}

// ============================== 弦 ======================================

/// 分散のオールパスの段数の上限
const DISPERSION: usize = 8;
/// 遅延線 1 本の最も長い長さ(置き場のバッファ 2 本分。96kHz でも最低音まで)
const LINE_MAX: usize = 2 * STRING_LEN;
/// 鍵を離してからペダルで伸ばせる長さ(秒。エンジンが声を打ち切る 8 秒より前に、自分で消える)
const PEDAL_HOLD_SECS: f32 = 6.5;
/// これより小さくなったら鳴り終わり
const SILENT: f32 = 1.5e-5;

/// 遅延線 1 本(置き場のバッファ 1〜2 本をつないだもの)
#[derive(Debug)]
struct Line {
    a: StringBuf,
    b: Option<StringBuf>,
}

impl Line {
    fn alloc(two: bool) -> Option<Line> {
        let a = StringBuf::alloc()?;
        let b = if two { Some(StringBuf::alloc()?) } else { None };
        Some(Line { a, b })
    }

    fn span(&mut self) -> Span<'_> {
        Span {
            a: self.a.as_mut_array(),
            b: match &mut self.b {
                Some(b) => b.as_mut_slice(),
                None => &mut [],
            },
        }
    }
}

/// 借りた遅延線の中身
struct Span<'a> {
    a: &'a mut [f32; STRING_LEN],
    b: &'a mut [f32],
}

impl Span<'_> {
    /// `i` は長さ(2 のべき乗)で折り返し済み
    #[inline(always)]
    fn get(&self, i: usize) -> f32 {
        if i < STRING_LEN {
            self.a[i]
        } else {
            self.b.get(i - STRING_LEN).copied().unwrap_or(0.0)
        }
    }

    #[inline(always)]
    fn change(&mut self, i: usize, f: impl Fn(f32) -> f32) {
        if i < STRING_LEN {
            self.a[i] = f(self.a[i]);
        } else if let Some(v) = self.b.get_mut(i - STRING_LEN) {
            *v = f(*v);
        }
    }
}

/// 1 次オールパスの 1 サンプル(定理 9.2: 出したエネルギー + 状態のエネルギーが変わらない)
#[inline(always)]
fn allpass(a: f32, s: &mut f32, x: f32) -> f32 {
    let y = a * x + *s;
    *s = x - a * y;
    y
}

/// 1 次オールパスの、角周波数 `w` での遅れ(サンプル)。`r = (1 − a) / (1 + a)` は直流での遅れ
fn allpass_delay(r: f32, w: f32) -> f32 {
    2.0 * (r * (0.5 * w).tan()).atan() / w
}

/// 接触の力(定理 9.3)
#[inline(always)]
fn contact(k: f32, d: f32) -> f32 {
    if d <= 0.0 {
        0.0
    } else {
        k * d * d
    }
}

/// 駒での縦・横の混ざり(定理 9.1 の回転)
#[inline(always)]
fn turn((c, s): (f32, f32), [v, h]: [f32; 2]) -> [f32; 2] {
    [c * v - s * h, s * v + c * h]
}

/// `t`(秒)で 60dB 減るときの、`n` サンプルあたりの倍率
fn decay_gain(n: f32, t: f32, sr: f32) -> f32 {
    10.0_f32.powf(-3.0 * n / (sr * t.max(1e-3)))
}

/// 弾いている間の計算
#[derive(Clone, Copy, Debug)]
enum Touch {
    /// ハンマー: 速さ・食い込み・硬さ・重さの逆数・残りの上限(サンプル)
    Hammer {
        v: f32,
        depth: f32,
        k: f32,
        lighter: f32,
        left: u32,
    },
    /// 指・ピック: 経過・引く長さ・放す長さ(サンプル)・力の係数
    Finger {
        t: f32,
        pull: f32,
        release: f32,
        k: f32,
    },
    Done,
}

impl Touch {
    /// 弾く力を 1 サンプル進める。`string` は弦の、弾く位置での速さ(弾いた力の分は除く)
    #[inline(always)]
    fn push(&mut self, string: f32) -> f32 {
        match self {
            Touch::Done => 0.0,
            Touch::Hammer {
                v,
                depth,
                k,
                lighter,
                left,
            } => {
                *left = left.saturating_sub(1);
                // 押した分だけ弦も逃げる。次の食い込みを 1 回だけ見積もり直す
                let guess = contact(*k, *depth);
                let next = contact(*k, *depth + *v - string - guess);
                let f = (0.5 * (guess + next)).min(4.0);
                *depth += *v - string - f;
                *v -= *lighter * f;
                if *left == 0 || (*depth <= 0.0 && *v <= string) {
                    *self = Touch::Done;
                }
                f
            }
            Touch::Finger {
                t,
                pull,
                release,
                k,
            } => {
                *t += 1.0;
                // 引いている間は食い込みが増え、放すと(弦が指の幅を抜ける間に)0 に戻る
                if *t <= *pull {
                    contact(*k, *t)
                } else if *t < *pull + *release {
                    let x = (*t - *pull) / *release;
                    contact(*k, *pull) * (0.5 + 0.5 * (PI * x).cos())
                } else {
                    *self = Touch::Done;
                    0.0
                }
            }
        }
    }
}

/// 打鍵・指の擦れの雑音(帯域を絞った雑音が、すばやく減る)
#[derive(Clone, Copy, Debug)]
struct Hiss {
    rng: u32,
    level: f32,
    fall: f32,
    lp: [f32; 2],
    coef: [f32; 2],
}

impl Hiss {
    #[inline(always)]
    fn next(&mut self) -> f32 {
        if self.level < 1e-6 {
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

/// 発音中の 1 音。左右は胴の 2 か所に伝わる振動([`AcousticStringStage`] が胴と録音を通す)
#[derive(Debug)]
pub struct AcousticStringVoice {
    /// 縦・横の遅延線(借りられなければ None で鳴らない)
    lines: Option<[Line; 2]>,
    mask: usize,
    write: usize,
    /// 縦の 1 周の長さ(サンプル)と、横の音程の比、線の外のフィルタの遅れ
    period: f32,
    ratio: f32,
    fixed: f32,
    /// 線を読む整数の遅れと、端数のオールパス
    delay: [usize; 2],
    frac: [f32; 2],
    frac_s: [f32; 2],
    /// 分散
    disp: f32,
    stages: usize,
    disp_s: [[f32; 2]; DISPERSION],
    /// 駒での混ざり(回転)と、減衰(1 次ローパス)
    turn: (f32, f32),
    loss: f32,
    gain: [f32; 2],
    loss_s: [f32; 2],
    /// ダンパー: 効き具合・1 周の倍率・寄せる速さ
    damp: f32,
    damp_gain: f32,
    damp_k: f32,
    /// 弾く位置(線の上の遅れ)と、弦のまんなか
    pos: (usize, f32),
    mid_tap: usize,
    touch: Touch,
    share: [f32; 2],
    hear: [f32; 2],
    /// 胴の 2 か所への分け方と、まんなかの振れが 1 か所目に伝わる割合
    place: [f32; 2],
    neck: f32,
    amp: f32,
    hiss: Hiss,
    off_noise: f32,
    /// ピッチ表現
    pub(crate) expr: PitchExpr,
    bent: bool,
    released: bool,
    /// 離してからの経過(サンプル)
    since_off: u32,
    never_damped: bool,
    env: f32,
    sample_rate: f32,
}

impl AcousticStringVoice {
    /// `seed` は音ごとの小さなばらつき(弾く位置・硬さ・雑音)の種
    pub fn start(
        p: &AcousticStringParams,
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
            440.0
        };
        let period = sr / freq;
        let oct = (freq / 261.6256).log2();
        let vel = vel.clamp(0.0, 1.0);

        // 音ごとの小さなばらつき(−1〜1)
        let mut rng = (freq.to_bits() ^ seed.wrapping_mul(0x9e37_79b9)) | 1;
        let mut vary = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        vary();
        let wander = [vary(), vary()];

        // 奏法: 長さ・高域の残り・硬さ・大きさ
        let harmonic = articulation == Articulation::Harmonic;
        let (long, bright, hard, amp) = match articulation {
            // 掌(ピアノは弦に置いた指)で押さえる
            Articulation::PalmMute => (0.07, 0.35, -0.4, 1.0),
            Articulation::Accent => (1.0, 1.1, 0.12, 1.3),
            // 弦の節に触れて弾く: 高い倍音の少ない、澄んだ長い音
            Articulation::Harmonic => (1.2, 0.5, -0.6, 1.0),
            _ => (1.0, 1.0, 0.0, 1.0),
        };
        let hardness = (p.hammer_hardness + hard + 0.03 * wander[0]).clamp(0.0, 1.0);

        // 減衰: 基音と高い倍音の 2 か所で長さを決め、1 次ローパスの係数を求める
        let w1 = TAU * freq / sr;
        let t1 = by_octave(s.t60, s.t_down, s.t_up, oct) * p.decay * long;
        let f2 = (4000.0f32).max(3.0 * freq).min(0.4 * sr);
        let clear = 16.0_f32.powf(p.brightness - 0.5) * bright;
        let t2 =
            (by_octave(s.t_4k, s.t_4k_down, 1.0, oct) * clear * (p.decay * long).sqrt() * 4000.0
                / f2)
                .min(0.8 * t1);
        let fall = decay_gain(period, t2, sr) / decay_gain(period, t1, sr);
        let loss = one_pole(w1, TAU * f2 / sr, fall * fall);
        // 1 次ローパス (1 − c) / (1 − c z⁻¹) の、基音での大きさと遅れ
        let cw = w1.cos();
        let lp_mag = (1.0 - loss) / (1.0 + loss * loss - 2.0 * loss * cw).sqrt();
        let lp_delay = one_pole_delay(loss, w1);
        // 直流での倍率は必ず 1 未満(定理 9.1 の gv・gh)
        let unit = |t: f32| (decay_gain(period, t, sr) / lp_mag).min(0.999_99);

        // 硬さ: 高い倍音 1 つを、理論の周波数 n f₀ √(1 + B n²) に合わせる
        let (stages, r) = dispersion(period, w1, p.stiffness(freq), loss);

        // 弾く位置(弦の長さに対する割合 → 1 周の中の遅れ)
        let pos = if harmonic {
            0.4
        } else if p.pluck_pos > 0.0 {
            p.pluck_pos.max(0.02)
        } else if s.piano {
            // 高い弦ほど端を打つ
            s.pos * by_octave(1.0, 1.0, 0.88, oct)
        } else {
            s.pos
        } * (1.0 + 0.04 * wander[1]);
        let detune = s.cents * (0.15 + p.detune_2pol) * if harmonic { 0.4 } else { 1.0 };

        // 弾く強さと接触の長さ
        let speed = 0.02 + vel.powf(1.6);
        let soft = 2.0_f32.powf(2.4 * (0.5 - hardness));
        let secs = by_octave(s.touch, s.touch_down, s.touch_up, oct) * soft;
        let touch = if s.piano {
            // バネと重りが離れるまでの長さ T ≈ 2.94 (1.5 v² / (k μ))^⅓ / v から硬さを逆算する(v = 0.55 で `secs`)。
            // 強いほどフェルトが締まって、さらに硬くなる
            let lighter = by_octave(1500.0, 1.35, 1.12, oct) / sr;
            let n = (secs * sr).max(3.0);
            Touch::Hammer {
                v: speed,
                depth: 0.0,
                k: 38.1 / (lighter * 0.55 * n * n * n) * (speed / 0.55).powf(0.2),
                lighter,
                left: (0.02 * sr) as u32,
            }
        } else {
            let pull = (secs * sr).max(4.0);
            Touch::Finger {
                t: 0.0,
                pull,
                // 硬いピック・強く弾くほど、放すのが速い
                release: (s.release * sr * soft / (0.3 + vel)).max(1.0),
                k: 0.6 * speed / (pull * pull),
            }
        };

        let level_db = if oct < 0.0 {
            -s.level_down * oct
        } else {
            s.level_up * oct
        };
        let noise = if s.piano { 0.2 } else { 0.05 } * s.noise * p.noise_detail * speed;
        let hz = |f: f32| 1.0 - (-TAU * f / sr).exp();
        let two = period * 1.02 + 8.0 > STRING_LEN as f32;
        let lines = Line::alloc(two).and_then(|a| Some([a, Line::alloc(two)?]));
        let silent = lines.is_none();
        let place = if s.piano {
            // 低い弦は左の駒、高い弦は右の駒(その間はなめらかに)
            let x = ((oct + 2.4) / 4.6).clamp(0.0, 1.0);
            let a = (0.08 + 0.84 * x) * 0.5 * PI;
            [a.cos(), a.sin()]
        } else {
            [0.35, 1.0]
        };
        let mut v = AcousticStringVoice {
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
            // 駒での混ざりは、音の高さによらず 1 秒あたり同じくらい
            turn: {
                let (sin, cos) = (0.35 * period / sr).min(0.05).sin_cos();
                (cos, sin)
            },
            loss,
            gain: [unit(t1), unit(t1 * s.long)],
            loss_s: [0.0; 2],
            damp: 0.0,
            damp_gain: decay_gain(period, s.t_off * 0.8_f32.powf(oct), sr),
            damp_k: 1.0 - (-1.0 / (0.008 * sr)).exp(),
            pos: (1, 0.0),
            mid_tap: 1,
            touch,
            share: s.share,
            hear: s.hear,
            place,
            neck: if s.piano { 0.0 } else { 0.5 },
            amp: s.level * db_to_amp(level_db) * amp,
            hiss: Hiss {
                rng,
                level: noise,
                fall: (-1.0 / (if s.piano { 0.03 } else { 0.004 } * sr)).exp(),
                lp: [0.0; 2],
                coef: if s.piano {
                    [hz(900.0), hz(80.0)]
                } else {
                    [hz(7000.0), hz(900.0)]
                },
            },
            off_noise: 0.35 * noise,
            expr: PitchExpr::new(articulation, sample_rate),
            bent: false,
            released: silent,
            since_off: 0,
            // ピアノの高い弦にはダンパーが無い(F6 から上)
            never_damped: s.piano && oct > 2.45,
            env: if silent { 0.0 } else { 0.5 },
            sample_rate: sr,
        };
        // 線を読む位置と端数のオールパス
        for (k, period) in [period, period / v.ratio].into_iter().enumerate() {
            let d = (period - v.fixed).clamp(1.5, (v.mask - 4) as f32);
            let whole = (d - 0.5).floor();
            let r = (0.5 * w1 * (d - whole)).tan() / (0.5 * w1).tan();
            v.delay[k] = whole as usize;
            v.frac[k] = (1.0 - r) / (1.0 + r);
        }
        let d = (pos * period).clamp(1.0, (v.delay[0] as f32 - 2.0).max(1.0));
        v.pos = (d as usize, d.fract());
        v.mid_tap = ((0.5 * period) as usize).clamp(1, v.delay[0]);
        v
    }

    pub fn note_off(&mut self) {
        self.released = true;
    }

    pub fn finished(&self) -> bool {
        self.released && self.env < SILENT
    }

    /// `mid` に 2 か所の振動の平均、`side` に差の半分を書く(左 = 1 か所目、右 = 2 か所目)。
    /// `stop` なら鳴り終わる手前で止める。返り値は作ったサンプル数
    pub fn render_block(
        &mut self,
        p: &AcousticStringParams,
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
        let [a, b] = &mut lines;
        let done = self.run(p, [a.span(), b.span()], mid, side, stop);
        self.lines = Some(lines);
        done
    }

    fn run(
        &mut self,
        p: &AcousticStringParams,
        [mut a, mut b]: [Span; 2],
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> usize {
        let mask = self.mask;
        // 一度でも音程が動いたら、線は小数の位置で読む(端数のオールパスは飛びに弱い)
        self.bent |= self.expr.is_active();
        let lifted = 1.0 - ((p.pedal - 0.25) * 2.0).clamp(0.0, 1.0);
        let hold = (PEDAL_HOLD_SECS * self.sample_rate) as u32;
        let out = p.gain * self.amp;
        for (i, (m, sd)) in mid.iter_mut().zip(side.iter_mut()).enumerate() {
            if stop && self.finished() {
                return i;
            }
            let w = self.write;
            // 1 周前の音: 線 → 端数 → 分散 → 混ざり → 減衰
            let mut x = if self.bent {
                let base = self.period / self.expr.next_ratio(self.sample_rate);
                let rest = std::mem::take(&mut self.frac_s);
                [
                    lagrange(&a, w, mask, base - self.fixed) + rest[0],
                    lagrange(&b, w, mask, base / self.ratio - self.fixed) + rest[1],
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
            if self.released {
                self.since_off = self.since_off.saturating_add(1);
                let to = if self.never_damped {
                    0.0
                } else if self.since_off > hold {
                    1.0
                } else {
                    lifted
                };
                if self.damp < 0.5 && to > 0.5 {
                    self.hiss.level = self.hiss.level.max(self.off_noise);
                }
                self.damp += (to - self.damp) * self.damp_k;
            }
            let damp = 1.0 - self.damp * (1.0 - self.damp_gain);
            for ((x, g), s) in x.iter_mut().zip(self.gain).zip(&mut self.loss_s) {
                *s = g * damp * (1.0 - self.loss) * *x + self.loss * *s;
                *x = *s;
            }
            // 弾く位置を、端で跳ね返って通る波
            let (pi, pf) = self.pos;
            let i0 = w.wrapping_sub(pi) & mask;
            let i1 = w.wrapping_sub(pi + 1) & mask;
            let back = [&a, &b].map(|l| l.get(i0) * (1.0 - pf) + l.get(i1) * pf);
            // 弾いた力は両向きに進む: いま書く位置と、端で跳ね返って戻る位置
            let push = self.touch.push(x[0] - back[0]);
            let give = self.share.map(|s| s * push);
            for (k, line) in [&mut a, &mut b].into_iter().enumerate() {
                line.change(w, |_| x[k] + give[k]);
                if push != 0.0 {
                    line.change(i0, |v| v - give[k] * (1.0 - pf));
                    line.change(i1, |v| v - give[k] * pf);
                }
            }
            self.write = (w + 1) & mask;

            // 駒へ向かう波(力)と、弦のまんなかの振れ
            let bridge = self.hear[0] * (give[0] - back[0]) + self.hear[1] * (give[1] - back[1]);
            let middle = if self.neck > 0.0 {
                self.neck * (x[0] - a.get(w.wrapping_sub(self.mid_tap) & mask))
            } else {
                0.0
            };
            let hiss = self.hiss.next();
            let u = (self.place[0] * bridge + middle + 0.8 * hiss) * out;
            let v = (self.place[1] * bridge + hiss) * out;
            *m = 0.5 * (u + v);
            *sd = 0.5 * (u - v);
            self.env = u.abs().max(v.abs()).max(self.env * 0.9995);
            // 鳴り止んだら、鍵を離すのを待たずに終える
            if self.env < SILENT {
                self.released = true;
            }
        }
        mid.len()
    }

    /// 1 サンプル作る([`Self::render_block`] の 1 サンプル版)。(平均, 差の半分)
    pub fn next_stereo(&mut self, p: &AcousticStringParams) -> (f32, f32) {
        let (mut m, mut s) = ([0.0], [0.0]);
        self.render_block(p, &mut m, &mut s, false);
        (m[0], s[0])
    }
}

/// 小数の遅れの読み出し(前後 4 点の 3 次ラグランジュ。どの高さの音も大きくしない)
#[inline(always)]
fn lagrange(l: &Span, w: usize, mask: usize, delay: f32) -> f32 {
    let d = delay.clamp(2.0, (mask - 4) as f32);
    let i = d as usize;
    let t = d - i as f32;
    let y = |k: usize| l.get(w.wrapping_sub(k) & mask);
    let (tp, tm, t2) = (t + 1.0, t - 1.0, t - 2.0);
    y(i) * (0.5 * tp * tm * t2) - y(i - 1) * (t * tm * t2 / 6.0) - y(i + 1) * (0.5 * tp * t * t2)
        + y(i + 2) * (tp * t * tm / 6.0)
}

/// 1 次ローパス (1 − c) / (1 − c z⁻¹) の、角周波数 `w` での遅れ(サンプル)
fn one_pole_delay(c: f32, w: f32) -> f32 {
    (c * w.sin()).atan2(1.0 - c * w.cos()) / w
}

/// `w1` に対して `w2` の大きさ(2 乗)が `ratio` 倍になる 1 次ローパスの係数(0 以上 1 未満)
fn one_pole(w1: f32, w2: f32, ratio: f32) -> f32 {
    let q = ratio.clamp(1e-6, 0.999_99) as f64;
    let beta = ((w1 as f64).cos() - q * (w2 as f64).cos()) / (1.0 - q);
    if beta <= 1.0 {
        return 0.98;
    }
    (beta - (beta * beta - 1.0).sqrt()).clamp(0.0, 0.98) as f32
}

/// 分散のオールパスの段数と、1 段の直流での遅れ。目安の倍音(4.5kHz までの、10 番目までの最も高いもの)の周波数を
/// `n f₀ √(1 + B n²) / √(1 + B)` に合わせる(`loss` は減衰のローパスの係数。その遅れの差も数える)
fn dispersion(period: f32, w1: f32, b: f32, loss: f32) -> (usize, f32) {
    if b <= 0.0 {
        return (0, 1.0);
    }
    let stages = if period > 500.0 {
        DISPERSION
    } else if period > 180.0 {
        6
    } else if period > 60.0 {
        4
    } else if period > 24.0 {
        2
    } else {
        1
    };
    let n = (0.6 / w1).floor().clamp(2.0, 10.0);
    let stretch = ((1.0 + b * n * n) / (1.0 + b)).sqrt();
    let wn = (n * w1 * stretch).min(2.6);
    // 基音より、その倍音の 1 周がどれだけ短いか(サンプル)
    let lp = one_pole_delay(loss, w1) - one_pole_delay(loss, wn);
    let want = (period * (1.0 - 1.0 / stretch) - lp) / stages as f32;
    // 分散の遅れが 1 周の半分を超えない所まで
    let (mut lo, mut hi) = (1.0f32, (0.5 * period / stages as f32).max(1.0));
    for _ in 0..24 {
        let r = 0.5 * (lo + hi);
        if allpass_delay(r, w1) - allpass_delay(r, wn) < want {
            lo = r;
        } else {
            hi = r;
        }
    }
    (stages, 0.5 * (lo + hi))
}

// ============================== 共鳴弦・胴・録音 =========================

/// 同時に計算する幅
const LANES: usize = 4;
type Lane = [f32; LANES];

/// 回りながら減る共鳴の集まり(定理 9.4・9.5)。`N` × 4 個
#[derive(Clone, Debug)]
struct Resonators<const N: usize> {
    re: [Lane; N],
    im: [Lane; N],
    /// 1 サンプルの回転 × 減り(実部・虚部)
    turn: [[Lane; 2]; N],
}

impl<const N: usize> Resonators<N> {
    fn new() -> Self {
        Resonators {
            re: [[0.0; LANES]; N],
            im: [[0.0; LANES]; N],
            turn: [[[0.0; LANES]; 2]; N],
        }
    }

    /// `i` 番目の周波数(Hz)と 1 サンプルの倍率 `r`(1 未満)
    fn set(&mut self, i: usize, hz: f32, r: f32, sr: f32) {
        let (sin, cos) = (TAU * hz.min(0.45 * sr) / sr).sin_cos();
        let r = r.clamp(0.0, 0.999_999);
        self.turn[i / LANES][0][i % LANES] = r * cos;
        self.turn[i / LANES][1][i % LANES] = r * sin;
    }

    fn clear(&mut self) {
        self.re = [[0.0; LANES]; N];
        self.im = [[0.0; LANES]; N];
    }

    /// 1 サンプル進める(`input` は組ごとの入力)
    #[inline(always)]
    fn step(&mut self, input: impl Fn(usize) -> Lane) {
        for g in 0..N {
            let x = input(g);
            let [c, s] = &self.turn[g];
            let (re, im) = (&mut self.re[g], &mut self.im[g]);
            for k in 0..LANES {
                let a = c[k] * re[k] - s[k] * im[k] + x[k];
                im[k] = s[k] * re[k] + c[k] * im[k];
                re[k] = a;
            }
        }
    }
}

/// 組ごとの値に出口の重みを掛けて足す
#[inline(always)]
fn collect<const N: usize, const O: usize>(v: &[Lane; N], out: &[[Lane; O]; N]) -> [f32; O] {
    let mut sum = [[0.0f32; LANES]; O];
    for (v, out) in v.iter().zip(out) {
        for (sum, w) in sum.iter_mut().zip(out) {
            for k in 0..LANES {
                sum[k] += v[k] * w[k];
            }
        }
    }
    sum.map(|s| s[0] + s[1] + s[2] + s[3])
}

/// 共鳴弦の数(4 個ずつ)
const BANK: usize = 16;
/// 胴の固有の鳴りの数(4 個ずつ)
const BODY: usize = MODES / LANES;
/// まとめて計算する長さ(サンプル)
const CHUNK: usize = 64;

/// トラックに 1 つ置く、共鳴弦・胴・録音。声の合算(2 か所の振動)を、録った左右の音に置き換える。
/// [`Self::new`] だけがメモリを確保する
pub struct AcousticStringStage {
    /// 今の係数を作ったときの値(つまみ・ペダル・押さえている鍵)
    seen: Option<(AcousticStringParams, f32, u128)>,
    bank: Resonators<BANK>,
    /// 共鳴弦の、2 か所への出方と、入る強さ
    bank_out: [[Lane; 2]; BANK],
    bank_in: f32,
    body: Resonators<BODY>,
    /// 固有の鳴りの入り方(2 か所)と、放射点ごとの出方
    body_in: [[Lane; 2]; BODY],
    body_out: [[Lane; 3]; BODY],
    direct: [[f32; 2]; 3],
    /// 高い音ほどよく放射する分(係数・倍率と、放射点ごとの状態)
    air: (f32, f32),
    air_s: [f32; 3],
    /// 放射の低域・高域の切れ目(係数と、放射点ごとの状態)
    low: f32,
    low_s: [f32; 3],
    high: [f32; 3],
    high_s: [[f32; 2]; 3],
    mic: StudioMicStage,
    sample_rate: f32,
    awake: bool,
    quiet: u32,
}

impl AcousticStringStage {
    pub fn new(sample_rate: f32) -> Self {
        Self::with_buf(sample_rate, ZeroBuf::new(Self::buf_len(sample_rate)))
    }

    /// `sample_rate` で使う遅延線の長さ(サンプル)
    pub fn buf_len(sample_rate: f32) -> usize {
        StudioMicStage::buf_len(sample_rate.max(8000.0))
    }

    /// 0 で埋まった `buf`(長さは [`Self::buf_len`] 以上)を遅延線に使って作る
    pub fn with_buf(sample_rate: f32, buf: ZeroBuf) -> Self {
        let sr = sample_rate.max(8000.0);
        AcousticStringStage {
            seen: None,
            bank: Resonators::new(),
            bank_out: [[[0.0; LANES]; 2]; BANK],
            bank_in: 0.0,
            body: Resonators::new(),
            body_in: [[[0.0; LANES]; 2]; BODY],
            body_out: [[[0.0; LANES]; 3]; BODY],
            direct: [[0.0; 2]; 3],
            air: (0.0, 0.0),
            air_s: [0.0; 3],
            low: 0.0,
            low_s: [0.0; 3],
            high: [0.0; 3],
            high_s: [[0.0; 2]; 3],
            mic: StudioMicStage::with_buf(StudioMicSetup::default(), &GRAND.points, sr, buf),
            sample_rate: sr,
            awake: false,
            quiet: 0,
        }
    }

    /// サンプルレートを合わせる(変わらなければ何もしない)。確保しない。遅延線が足りなければ false(使えない)
    pub fn set_sample_rate(&mut self, sample_rate: f32) -> bool {
        let sr = sample_rate.max(8000.0);
        if sr == self.sample_rate {
            return true;
        }
        if !self.mic.set_sample_rate(sr) {
            return false;
        }
        self.awake = true;
        self.reset();
        self.sample_rate = sr;
        self.seen = None;
        true
    }

    /// 置き場の大きさ(バイト)
    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() - std::mem::size_of::<StudioMicStage>() + self.mic.bytes()
    }

    /// 鳴っている(響きが残っている)か
    pub fn is_awake(&self) -> bool {
        self.awake
    }

    /// つまみ・ペダル(`pedal` は鍵盤で踏んでいるペダル。つまみの `pedal` と大きい方)・押さえている鍵(MIDI の高さの
    /// ビット)を反映する。変わったものだけ計算し直す(確保しない)
    pub fn follow(&mut self, p: &AcousticStringParams, pedal: f32, held: u128) {
        let pedal = p.pedal.max(pedal.clamp(0.0, 1.0));
        let now = (*p, pedal, held);
        if self.seen == Some(now) {
            return;
        }
        let was = self.seen.replace(now).filter(|w| w.0.model == p.model);
        let s = p.model.spec();
        let changed = |f: fn(&AcousticStringParams) -> f32| was.map_or(true, |w| f(&w.0) != f(p));
        if changed(|p| p.body_size) {
            self.set_body(s, p.body_size);
        }
        if changed(|p| p.sympathetic) {
            self.bank_in = 2.0 * p.sympathetic / self.sample_rate;
        }
        if was.map_or(true, |w| (w.1, w.2) != (pedal, held)) {
            self.set_bank(p.model, pedal, held);
        }
        if was.is_none() {
            self.mic.set_sources(&s.points);
        }
        if was.map(|w| w.0.studio()) != Some(p.studio()) {
            self.mic.set_setup(p.studio());
        }
    }

    fn set_body(&mut self, s: &Spec, size: f32) {
        let sr = self.sample_rate;
        // 0.5 で 1 倍
        let amount = 4.0 * size * size;
        for (i, &(hz, q, out)) in s.modes.iter().enumerate() {
            // 幅が hz / q になる減り方。山の高さが 1 になるように入れる
            let r = (-PI * hz / (q * sr)).exp();
            self.body.set(i, hz, r, sr);
            let (g, k) = (i / LANES, i % LANES);
            // ピアノは、低い鳴りほど低音側の駒から、高い鳴りほど高音側の駒からよく入る
            let x = i as f32 / (MODES - 1) as f32;
            let shares = if s.piano {
                [1.1 - 0.6 * x, 0.5 + 0.6 * x]
            } else {
                [0.45, 1.0]
            };
            for (side, w) in shares.into_iter().enumerate() {
                self.body_in[g][side][k] = 2.0 * (1.0 - r) * w * amount;
            }
            for (o, w) in out.into_iter().enumerate() {
                self.body_out[g][o][k] = w;
            }
        }
        self.direct = s.direct;
        let coef = |hz: f32| 1.0 - (-TAU * hz.min(0.45 * sr) / sr).exp();
        self.air = (coef(s.air.0), s.air.1);
        self.low = coef(s.low_cut);
        self.high = s.high_cut.map(coef);
    }

    /// 共鳴弦の高さと減り方
    fn set_bank(&mut self, model: StringModel, pedal: f32, held: u128) {
        let sr = self.sample_rate;
        // 開放弦(MIDI)
        let open: &[f32] = match model {
            StringModel::UprightBass => &[28.0, 33.0, 38.0, 43.0],
            _ => &[40.0, 45.0, 50.0, 55.0, 59.0, 64.0],
        };
        // ほかの鍵も押さえていれば、その弦の上の倍音の高さ(1 つだけなら、響く相手の弦が無い。
        // 鳴らしている音そのものは弦が受け持つ)
        let ring = match held.count_ones() {
            0 | 1 => 0,
            _ => [12, 19, 24, 28, 31, 34, 36]
                .iter()
                .fold(0u128, |m, k| m | held << k),
        };
        let pedal = ((pedal - 0.25) * 2.0).clamp(0.0, 1.0);
        for i in 0..BANK * LANES {
            let (pitch, t) = match model {
                StringModel::GrandPiano | StringModel::UprightPiano => {
                    let key = 33 + i;
                    let long = 9.0 * 2.0_f32.powf(-(i as f32) / 26.0);
                    let free = if key > 89 || ring >> key & 1 == 1 {
                        1.0
                    } else {
                        pedal
                    };
                    // ダンパーの当たり具合の間は、長さを比で渡る
                    (key as f32, 0.03 * (long / 0.03).powf(free))
                }
                _ => {
                    let n = (i / open.len() + 1) as f32;
                    let long = match model {
                        StringModel::SteelGuitar => 3.5,
                        StringModel::NylonGuitar => 1.8,
                        _ => 1.5,
                    };
                    (open[i % open.len()] + 12.0 * n.log2(), long / n.sqrt())
                }
            };
            let hz = 440.0 * 2.0_f32.powf((pitch - 69.0) / 12.0);
            self.bank.set(i, hz, decay_gain(1.0, t, sr), sr);
            let x = i as f32 / (BANK * LANES - 1) as f32;
            // 符号はそろえる(鳴らした音と同じ高さの弦が打ち消して、踏むと小さくなる音が出ないように)
            self.bank_out[i / LANES][0][i % LANES] = 1.0 - 0.7 * x;
            self.bank_out[i / LANES][1][i % LANES] = 0.3 + 0.7 * x;
        }
    }

    /// 響きの残りを消して、最初の状態に戻す(確保しない)
    pub fn reset(&mut self) {
        if !self.awake {
            return;
        }
        self.awake = false;
        self.quiet = 0;
        self.bank.clear();
        self.body.clear();
        self.air_s = [0.0; 3];
        self.low_s = [0.0; 3];
        self.high_s = [[0.0; 2]; 3];
        self.mic.reset();
    }

    /// 声の合算(`mid`・`side`)を、録った音に置き換える。[`Self::follow`] の後に呼ぶ
    pub fn process_block(&mut self, mid: &mut [f32], side: &mut [f32]) {
        for (mid, side) in mid.chunks_mut(CHUNK).zip(side.chunks_mut(CHUNK)) {
            let silent = mid.iter().chain(side.iter()).all(|v| *v == 0.0);
            if silent && !self.awake {
                continue;
            }
            self.awake = true;
            let n = mid.len().min(side.len());
            let mut src = [[0.0f32; CHUNK]; 3];
            for (i, (m, s)) in mid.iter().zip(side.iter()).enumerate() {
                let out = self.radiate(m + s, m - s);
                for (s, o) in src.iter_mut().zip(out) {
                    s[i] = o;
                }
            }
            let [a, b, c] = &src;
            let (mut l, mut r) = ([0.0f32; CHUNK], [0.0f32; CHUNK]);
            self.mic
                .process_multi_source(&[&a[..n], &b[..n], &c[..n]], &mut l[..n], &mut r[..n]);
            let mut peak = 0.0f32;
            for (((m, s), l), r) in mid.iter_mut().zip(side.iter_mut()).zip(&l).zip(&r) {
                *m = 0.5 * (l + r);
                *s = 0.5 * (l - r);
                peak = peak.max(l.abs()).max(r.abs());
            }
            // 入力が無く、響きも消えてしばらくたったら休む
            if silent && peak < 1e-6 {
                self.quiet += n as u32;
                if self.quiet as f32 > 0.5 * self.sample_rate {
                    self.reset();
                }
            } else {
                self.quiet = 0;
            }
        }
    }

    /// 2 か所の振動 → 共鳴弦 → 胴 → 3 つの放射点
    #[inline(always)]
    fn radiate(&mut self, a: f32, b: f32) -> [f32; 3] {
        let u = (a + b) * self.bank_in;
        self.bank.step(|_| [u; LANES]);
        let sung = collect(&self.bank.re, &self.bank_out);
        let x = [a + sung[0], b + sung[1]];
        let input = &self.body_in;
        self.body.step(|g| {
            let [p, q] = &input[g];
            std::array::from_fn(|k| x[0] * p[k] + x[1] * q[k])
        });
        let mut out = collect(&self.body.im, &self.body_out);
        for (j, o) in out.iter_mut().enumerate() {
            let y = self.direct[j][0] * x[0] + self.direct[j][1] * x[1];
            // 板は小さいので、低い音は放射しにくい。高い音は点ごとに減り方が違う
            let low = &mut self.low_s[j];
            *low += self.low * (y - *low);
            let y = y - *low;
            let air = &mut self.air_s[j];
            *air += self.air.0 * (y - *air);
            let mut y = y + self.air.1 * (y - *air);
            for s in &mut self.high_s[j] {
                *s += self.high[j] * (y - *s);
                y = *s;
            }
            *o += y;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_core::ParamValue;

    const SR: f32 = 48_000.0;
    const PIANOS: [&str; 2] = ["grand_piano", "upright_piano"];

    fn params(model: &str, knobs: &[(&str, f64)]) -> AcousticStringParams {
        let mut m = ParamMap::new();
        m.insert("model".into(), ParamValue::Enum(model.into()));
        for (k, v) in knobs {
            assert!(ACOUSTIC_STRING_SPECS.iter().any(|s| s.name == *k), "{k}");
            m.insert((*k).into(), ParamValue::Float(*v));
        }
        AcousticStringParams::from_map(&m)
    }

    fn hz(key: u8) -> f32 {
        440.0 * 2.0_f32.powf((key as f32 - 69.0) / 12.0)
    }

    struct Play<'a> {
        p: AcousticStringParams,
        keys: &'a [u8],
        vel: f32,
        art: Articulation,
        hold: f32,
        secs: f32,
        sr: f32,
    }

    impl<'a> Play<'a> {
        fn new(p: AcousticStringParams, keys: &'a [u8]) -> Self {
            Play {
                p,
                keys,
                vel: 0.7,
                art: Articulation::Normal,
                hold: 99.0,
                secs: 1.0,
                sr: SR,
            }
        }

        /// 弦だけの音(2 か所の平均)
        fn dry(&self) -> Vec<f32> {
            self.run(false).iter().map(|(m, _)| *m).collect()
        }

        /// 録った音(左, 右)
        fn wet(&self) -> Vec<(f32, f32)> {
            let x = self.run(true);
            x.iter().map(|(m, s)| (m + s, m - s)).collect()
        }

        fn run(&self, studio: bool) -> Vec<(f32, f32)> {
            let mut voices: Vec<_> = self
                .keys
                .iter()
                .map(|k| {
                    AcousticStringVoice::start(&self.p, hz(*k), self.vel, self.art, self.sr, 1)
                })
                .collect();
            let mut stage = AcousticStringStage::new(self.sr);
            let held = self.keys.iter().fold(0u128, |m, k| m | 1 << k);
            let mut out = Vec::new();
            let mut on = true;
            while (out.len() as f32) < self.secs * self.sr {
                if on && out.len() as f32 >= self.hold * self.sr {
                    on = false;
                    voices.iter_mut().for_each(|v| v.note_off());
                }
                let (mut mid, mut side) = ([0.0; 128], [0.0; 128]);
                for v in &mut voices {
                    let (mut a, mut b) = ([0.0; 128], [0.0; 128]);
                    v.render_block(&self.p, &mut a, &mut b, false);
                    for k in 0..128 {
                        mid[k] += a[k];
                        side[k] += b[k];
                    }
                }
                if studio {
                    stage.follow(&self.p, 0.0, if on { held } else { 0 });
                    stage.process_block(&mut mid, &mut side);
                }
                out.extend(mid.into_iter().zip(side));
            }
            out
        }
    }

    fn energy(x: &[f32]) -> f64 {
        x.iter().map(|v| (*v as f64).powi(2)).sum()
    }

    fn db(x: f64) -> f64 {
        10.0 * x.max(1e-30).log10()
    }

    fn cut(x: &[f32], a: f32, b: f32) -> &[f32] {
        &x[(a * SR) as usize..((b * SR) as usize).min(x.len())]
    }

    fn mono(x: &[(f32, f32)]) -> Vec<f32> {
        x.iter().map(|(l, r)| 0.5 * (l + r)).collect()
    }

    /// `hz` の成分の大きさ(窓を掛けた相関)
    fn tone(x: &[f32], hz: f64) -> f64 {
        let w = std::f64::consts::TAU * hz / SR as f64;
        let n = x.len() as f64;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let i = i as f64;
            let win = 0.5 - 0.5 * (std::f64::consts::TAU * i / n).cos();
            re += *v as f64 * win * (w * i).cos();
            im += *v as f64 * win * (w * i).sin();
        }
        (re * re + im * im).sqrt() * 2.0 / n
    }

    /// `hz` のそば(±`cents`)で最も強い所の、`hz` からのずれ(セント)
    fn off_by(x: &[f32], hz: f64, cents: i32) -> f64 {
        let at = |c: f64| tone(x, hz * 2.0f64.powf(c / 1200.0));
        let best = (-cents..=cents)
            .step_by(2)
            .map(|c| (c as f64, at(c as f64)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        best.map_or(f64::NAN, |b| b.0)
    }

    /// 2kHz より上の割合(dB)
    fn bright(x: &[f32]) -> f64 {
        let (mut a, mut b) = (0.0, 0.0);
        let k = 1.0 - (-TAU * 2000.0 / SR).exp();
        let high: Vec<f32> = x
            .iter()
            .map(|v| {
                a += k * (v - a);
                let y = v - a;
                b += k * (y - b);
                y - b
            })
            .collect();
        db(energy(&high) / energy(x))
    }

    #[test]
    fn rotation_and_dispersion_keep_energy() {
        // 定理 9.1: 駒での混ざりはエネルギーを変えない
        for a in [0.0f32, 0.01, 0.05, 1.0] {
            let [x, y] = turn((a.cos(), a.sin()), [0.6, -0.8]);
            assert!((x * x + y * y - 1.0).abs() < 1e-6);
        }
        // 定理 9.2: 出したエネルギー + 状態に残る分 = 入れたエネルギー
        for a in [-0.95f32, -0.5, 0.0, 0.7] {
            let (mut s, mut sum, mut out) = (0.0, 0.0f64, 0.0f64);
            let mut rng = 1u32;
            for _ in 0..10_000 {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let x = (rng >> 16) as f32 / 65_536.0 - 0.5;
                let y = allpass(a, &mut s, x);
                sum += (x as f64).powi(2);
                out += (y as f64).powi(2);
            }
            let kept = (s as f64).powi(2) / (1.0 - (a as f64).powi(2));
            assert!(((out + kept) / sum - 1.0).abs() < 1e-3, "{a}");
        }
    }

    #[test]
    fn contact_force_is_nonnegative_monotone_and_quadratic() {
        assert_eq!(contact(3.0, 0.0), 0.0);
        assert_eq!(contact(3.0, -1.0), 0.0);
        let mut last = 0.0;
        for i in 1..=100 {
            let f = contact(3.0, i as f32 * 0.01);
            assert!(f > last && f <= 3.0);
            last = f;
        }
        assert_eq!(contact(3.0, 0.5), 4.0 * contact(3.0, 0.25));
    }

    #[test]
    fn harder_strikes_are_shorter_and_brighter() {
        let p = params("grand_piano", &[("noise_detail", 0.0)]);
        // ハンマーが弦に触れている長さ(サンプル)
        let touching = |vel| {
            let mut v = AcousticStringVoice::start(&p, hz(60), vel, Articulation::Normal, SR, 1);
            let mut n = 0;
            while !matches!(v.touch, Touch::Done) {
                v.next_stereo(&p);
                n += 1;
            }
            n
        };
        assert!(touching(0.24) > touching(0.63) && touching(0.63) > touching(0.94));
        for model in PIANOS {
            for key in [48, 60, 72] {
                let sound = |vel| {
                    let p = params(model, &[]);
                    mono(
                        &Play {
                            vel,
                            ..Play::new(p, &[key])
                        }
                        .wet(),
                    )
                };
                let [soft, mid, loud] = [0.24, 0.63, 0.94].map(sound);
                assert!(energy(&soft) < 0.1 * energy(&mid), "{model} {key}");
                assert!(energy(&mid) < 0.5 * energy(&loud), "{model} {key}");
                let [a, b, c] = [&soft, &mid, &loud].map(|x| bright(x));
                assert!(a + 2.0 < b && b + 0.5 < c, "{model} {key}: {a} {b} {c}");
            }
        }
        // 硬いハンマー・ピックほど明るい
        for model in MODEL_NAMES {
            let sound = |h| Play::new(params(model, &[("hammer_hardness", h)]), &[48]).dry();
            assert!(bright(&sound(0.1)) + 3.0 < bright(&sound(0.9)), "{model}");
        }
    }

    #[test]
    fn every_model_plays_in_tune() {
        for model in MODEL_NAMES {
            let keys: &[u8] = match model {
                "upright_bass" => &[28, 40, 55],
                "grand_piano" | "upright_piano" => &[24, 45, 69, 93],
                _ => &[40, 57, 76],
            };
            for &key in keys {
                let x = Play {
                    secs: 1.5,
                    ..Play::new(params(model, &[]), &[key])
                }
                .dry();
                let off = off_by(cut(&x, 0.05, 1.45), hz(key) as f64, 30);
                assert!(off.abs() <= 4.0, "{model} {key}: {off}");
            }
        }
    }

    #[test]
    fn stiff_strings_stretch_the_partials() {
        for (key, tol) in [(36u8, 2.5), (60, 3.5)] {
            let p = params("grand_piano", &[("detune_2pol", 0.0)]);
            let b = p.stiffness(hz(key)) as f64;
            let x = Play {
                secs: 2.0,
                ..Play::new(p, &[key])
            }
            .dry();
            let x = cut(&x, 0.05, 1.95);
            for n in 2..=8 {
                let n = n as f64;
                let want = 1200.0 * ((1.0 + b * n * n) / (1.0 + b)).sqrt().log2();
                let got = off_by(x, n * hz(key) as f64, 40);
                assert!((got - want).abs() < tol, "{key} {n}: {got} / {want}");
            }
        }
        // 0 なら上ずらない
        let p = params("grand_piano", &[("inharmonicity", 0.0)]);
        let x = Play::new(p, &[48]).dry();
        let off = off_by(&x, 8.0 * hz(48) as f64, 40);
        assert!(off.abs() <= 4.0, "{off}");
    }

    #[test]
    fn piano_notes_decay_in_two_stages() {
        for key in [36, 60, 72] {
            let x = Play {
                secs: 5.0,
                ..Play::new(params("grand_piano", &[]), &[key])
            }
            .wet();
            let x = mono(&x);
            let level = |t: f32| db(energy(cut(&x, t, t + 0.2)));
            let first = (level(0.1) - level(0.7)) / 0.6;
            let after = (level(2.5) - level(4.5)) / 2.0;
            assert!(first > 1.5 * after && after > 0.5, "{key}: {first} {after}");
        }
    }

    #[test]
    fn low_notes_lean_left_and_high_notes_right() {
        let lean = |key| {
            let x = Play::new(params("grand_piano", &[]), &[key]).wet();
            let (l, r): (Vec<f32>, Vec<f32>) = x.into_iter().unzip();
            db(energy(&r) / energy(&l))
        };
        let (low, high) = (lean(36), lean(84));
        assert!(low + 3.0 < high, "{low} {high}");
        // どの楽器も、モノラルにして消えない
        for model in MODEL_NAMES {
            for key in [36, 48, 60, 72] {
                let x = Play::new(params(model, &[]), &[key]).wet();
                let both: f64 = x.iter().map(|(l, r)| (l * l + r * r) as f64).sum();
                let loss = db(energy(&mono(&x)) / (0.5 * both));
                assert!(loss > -4.0, "{model} {key}: {loss}");
            }
        }
    }

    #[test]
    fn pedal_sustains_and_rings_the_other_strings() {
        let run = |sym, pedal, hold| {
            let p = params(
                "grand_piano",
                &[("sympathetic", sym), ("pedal", pedal), ("preamp", 0.0)],
            );
            mono(
                &Play {
                    hold,
                    secs: 2.0,
                    ..Play::new(p, &[48])
                }
                .wet(),
            )
        };
        // 離した後: ペダルで伸びる
        let after = |x: &[f32]| energy(cut(x, 1.0, 2.0));
        assert!(after(&run(0.4, 1.0, 0.3)) > 1000.0 * after(&run(0.4, 0.0, 0.3)));
        // 共鳴弦を上げるほど、踏んだときの響きが増える(弾いた弦を打ち消さない)
        for key in [[48], [49]] {
            let ring = |sym| {
                let p = params("grand_piano", &[("sympathetic", sym), ("pedal", 1.0)]);
                let play = Play {
                    hold: 0.3,
                    secs: 1.5,
                    ..Play::new(p, &key)
                };
                energy(cut(&mono(&play.wet()), 0.5, 1.5))
            };
            let (none, some, full) = (ring(0.0), ring(0.4), ring(1.0));
            assert!(none < some && some < full, "{key:?}: {none} {some} {full}");
        }
        // 共鳴弦の分だけ(弾いた弦は同じ): 踏むと増える
        let part = |pedal| {
            let (a, b) = (run(0.4, pedal, 9.0), run(0.0, pedal, 9.0));
            let d: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a - b).collect();
            energy(&d) / energy(&b)
        };
        let (off, on) = (part(0.0), part(1.0));
        assert!(on > 10.0 * off && on < 0.25, "{off} {on}");
    }

    #[test]
    fn held_keys_ring_with_the_other_notes() {
        // C3 を押さえたまま(弾かずに)C4 の音を入れると、C3 の弦の倍音が残る
        let p = params("grand_piano", &[("sympathetic", 1.0)]);
        let tail = |held: u128| {
            let mut st = AcousticStringStage::new(SR);
            let mut last = 0.0;
            for i in 0..300 {
                let mut mid: [f32; 128] = std::array::from_fn(|k| {
                    let t = (i * 128 + k) as f32 / SR;
                    if t < 0.3 {
                        0.2 * (TAU * hz(60) * t).sin()
                    } else {
                        0.0
                    }
                });
                st.follow(&p, 0.0, held);
                st.process_block(&mut mid, &mut [0.0; 128]);
                last = energy(&mid);
            }
            last
        };
        assert!(tail(1 << 48 | 1 << 52) > 10.0 * tail(0));
    }

    #[test]
    fn plucking_the_middle_removes_even_partials() {
        for (pos, quiet) in [(0.5, 2.0), (0.25, 4.0)] {
            let p = params("nylon_guitar", &[("pluck_pos", pos), ("noise_detail", 0.0)]);
            let mut v = AcousticStringVoice::start(&p, hz(45), 0.7, Articulation::Normal, SR, 1);
            // 音ごとのばらつきと、まんなかの振れを拾う分を除いて比べる
            v.pos = (
                (pos as f32 * v.period) as usize,
                (pos as f32 * v.period).fract(),
            );
            v.neck = 0.0;
            let x: Vec<f32> = (0..SR as usize).map(|_| v.next_stereo(&p).0).collect();
            let f = hz(45) as f64;
            let (a, b) = (tone(&x, quiet * f), tone(&x, (quiet + 1.0) * f));
            assert!(a < 0.2 * b, "{pos}: {a} {b}");
        }
    }

    #[test]
    fn articulations_change_the_note() {
        for model in ["steel_guitar", "nylon_guitar", "upright_bass"] {
            let sound = |art| {
                Play {
                    art,
                    ..Play::new(params(model, &[]), &[45])
                }
                .dry()
            };
            let plain = sound(Articulation::Normal);
            let level = |x: &[f32], a, b| db(energy(cut(x, a, b)));
            let mute = sound(Articulation::PalmMute);
            assert!(
                level(&mute, 0.4, 0.6) + 10.0 < level(&plain, 0.4, 0.6),
                "{model}"
            );
            // 高い音の残り
            let high = |x| bright(cut(x, 0.03, 0.2)) + level(x, 0.03, 0.2);
            assert!(high(&mute) + 6.0 < high(&plain), "{model}");
            let accent = sound(Articulation::Accent);
            assert!(
                level(&accent, 0.0, 0.2) > level(&plain, 0.0, 0.2) + 1.5,
                "{model}"
            );
            let harmonic = sound(Articulation::Harmonic);
            assert!(bright(&harmonic) + 3.0 < bright(&plain), "{model}");
        }
    }

    #[test]
    fn release_stops_the_string_and_silence_ends_the_voice() {
        for model in MODEL_NAMES {
            let p = params(model, &[]);
            let mut v = AcousticStringVoice::start(&p, hz(48), 0.8, Articulation::Normal, SR, 1);
            for _ in 0..9600 {
                v.next_stereo(&p);
            }
            assert!(!v.finished());
            v.note_off();
            let mut n = 0;
            while !v.finished() {
                v.next_stereo(&p);
                n += 1;
                assert!(n < SR as usize, "{model}");
            }
        }
        // 離さない音も、踏みっぱなしのペダルも、いつかは終わる
        let p = params("grand_piano", &[("pedal", 1.0), ("decay", 3.0)]);
        let mut v = AcousticStringVoice::start(&p, hz(30), 1.0, Articulation::Normal, SR, 1);
        v.note_off();
        let mut n = 0;
        while !v.finished() {
            v.next_stereo(&p);
            n += 1;
            assert!(n < 8 * SR as usize);
        }
        let p = params("nylon_guitar", &[("decay", 0.1)]);
        let mut v = AcousticStringVoice::start(&p, hz(76), 0.5, Articulation::Normal, SR, 1);
        let ended = (0..4 * SR as usize).any(|_| {
            v.next_stereo(&p);
            v.finished()
        });
        assert!(ended);
    }

    #[test]
    fn extremes_stay_bounded_for_ten_seconds() {
        let knobs = [
            "hammer_hardness",
            "inharmonicity",
            "body_size",
            "sympathetic",
            "decay",
            "brightness",
            "detune_2pol",
            "noise_detail",
            "pedal",
            "distance_m",
            "room_mic",
            "preamp",
        ];
        for (i, model) in MODEL_NAMES.into_iter().enumerate() {
            for high in [false, true] {
                let set: Vec<_> = knobs
                    .iter()
                    .map(|k| (*k, if high { 9.0 } else { -9.0 }))
                    .collect();
                let sr = [44_100.0, 96_000.0][(i + high as usize) % 2];
                let play = Play {
                    vel: 1.0,
                    art: Articulation::Accent,
                    secs: 10.0,
                    sr,
                    ..Play::new(params(model, &set), &[21, 28, 64, 108, 127])
                };
                let x = play.wet();
                let peak = |x: &[(f32, f32)]| {
                    x.iter().fold(0.0f32, |m, (l, r)| {
                        assert!(l.is_finite() && r.is_finite(), "{model} {high}");
                        m.max(l.abs()).max(r.abs())
                    })
                };
                let n = x.len();
                let (head, tail) = (peak(&x[..n / 4]), peak(&x[3 * n / 4..]));
                assert!(head > 1e-3 && head < 12.0, "{model} {high}: {head}");
                assert!(tail < head, "{model} {high}: {head} {tail}");
            }
        }
    }

    #[test]
    fn broken_input_is_harmless() {
        let mut p = params("grand_piano", &[]);
        assert!(p.set_continuous("decay", f32::NAN) && !p.set_continuous("model", 1.0));
        for freq in [0.0, -1.0, 5.0, 1e9, f32::NAN, f32::INFINITY] {
            let mut v =
                AcousticStringVoice::start(&p, freq, 2.0, Articulation::Normal, 192_000.0, 1);
            for _ in 0..4000 {
                let (m, s) = v.next_stereo(&p);
                assert!(m.is_finite() && s.is_finite() && m.abs() < 10.0);
            }
        }
    }

    #[test]
    fn stage_is_the_same_for_any_block_length_and_goes_back_to_sleep() {
        let p = params("steel_guitar", &[]);
        let mut rng = 7u32;
        let input: Vec<f32> = (0..9600)
            .map(|i| {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((rng >> 16) as f32 / 65_536.0 - 0.5) * (-(i as f32) / 2000.0).exp()
            })
            .collect();
        let run = |sizes: &[usize]| {
            let mut st = AcousticStringStage::new(SR);
            st.follow(&p, 0.0, 0);
            let (mut m, mut s) = (input.clone(), input.clone());
            let (mut i, mut k) = (0, 0);
            while i < m.len() {
                let n = sizes[k % sizes.len()].min(m.len() - i);
                st.process_block(&mut m[i..i + n], &mut s[i..i + n]);
                i += n;
                k += 1;
            }
            (m, s, st)
        };
        let (a, b, mut st) = run(&[512]);
        // 録音の段はつまみを 64 サンプルごとに寄せるので、きりのよい長さどうしで比べる
        let (c, d, _) = run(&[64, 128, 192]);
        assert_eq!(a, c);
        assert_eq!(b, d);
        assert!(st.is_awake());
        let mut n = 0;
        while st.is_awake() {
            st.process_block(&mut [0.0; 480], &mut [0.0; 480]);
            n += 480;
            assert!(n < 8 * SR as usize);
        }
        let (mut m, mut s) = ([0.0; 64], [0.0; 64]);
        st.process_block(&mut m, &mut s);
        assert!(!st.is_awake() && m == [0.0; 64] && s == [0.0; 64]);
    }

    #[test]
    fn stage_follows_the_sample_rate_when_the_buffer_is_long_enough() {
        let p = params("upright_piano", &[]);
        let ring = |st: &mut AcousticStringStage| {
            st.follow(&p, 1.0, 0);
            let mut mid: [f32; 960] = std::array::from_fn(|i| if i == 0 { 1.0 } else { 0.0 });
            st.process_block(&mut mid, &mut [0.0; 960]);
            mid
        };
        let mut st = AcousticStringStage::new(SR);
        ring(&mut st);
        assert!(st.set_sample_rate(44_100.0));
        assert!(!st.is_awake());
        assert_eq!(ring(&mut st), ring(&mut AcousticStringStage::new(44_100.0)));
        assert!(!st.set_sample_rate(192_000.0));
    }

    #[test]
    fn studio_defaults_follow_the_model() {
        let grand = params("grand_piano", &[]).studio();
        let bass = params("upright_bass", &[]).studio();
        assert_ne!(grand.miking, bass.miking);
        assert_ne!(grand.room, bass.room);
        assert!(bass.distance_m < grand.distance_m);
        assert_eq!(
            params("grand_piano", &[("distance_m", 1.5)])
                .studio()
                .distance_m,
            1.5
        );
    }
}
