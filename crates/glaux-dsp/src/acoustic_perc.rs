//! 生の打楽器とフォーリー(効果音)の物理モデル `acoustic_perc`
//! (スネア・キックとタム・シンバル・ティンパニ・マリンバとビブラフォン / 木〜金属の打撃・足音と擦れ・機械)。
//!
//! 音は次の順に通る:
//!
//! 1. **接触**: マレット・スティック・靴が触れている間の力([`Pulse`])。硬い・強いほど短く、高い鳴りまで起きる。
//!    足音の爪先・ラチェットの歯・床のきしみは、同じ接触を何度も起こす。擦れと粒は雑音で、触れている間だけ入る(定理 11.4)
//! 2. **固有の鳴り** 最大 32 個: 円い膜(ベッセル関数)・金属板・調律した音板・物の形ごとの表。打つ位置の鳴りの形で起き方が決まる
//!    - 膜は大きく振れるほど張りが強くなり、音の高さが上がる(減るにつれて下りてくる。定理 11.2)
//!    - シンバルは、低い鳴りから高い鳴りへエネルギーを回転で渡す(増やさない。定理 11.1)
//!    - スネアの響き線は、膜の振れが隙間を越えた間だけ触れて鳴る(定理 11.3)
//! 3. **胴と録音**([`AcousticStage`](crate::AcousticStage)、トラックに 1 つ): 胴・床・筐体の鳴り 16・放射点 3・マイク
//!
//! 1 打が 1 つの声で、同じ高さを連打しても前の声は鳴り続け、段で足される(定理 11.5)。打つ位置・硬さ・鳴りの割合は
//! 音ごとにわずかに揺れるので、同じ音の繰り返しにならない。
//! 式の性質は `proofs/GlauxTheory/AcousticPerc.lean` の定理 11.1〜11.5 に対応する。遅延線は使わず、確保もしない。

use crate::acoustic_stage::{collect, pt, Lane, Mode, Radiator, Resonators, StudioKnobs, LANES};
use crate::expr::PitchExpr;
use crate::modfx::{choice, e, f, fs, get};
use crate::player::{lerp, Noise};
use crate::studio_mic::{MicKind, Miking, RoomKind, StudioMicSetup};
use glaux_core::{Articulation, ParamMap, ParamSpec};
use std::f32::consts::{PI, TAU};

/// 楽器の種類の名前(`model` のつまみ)
pub const MODEL_NAMES: [&str; 8] = [
    "snare_drum",
    "kick_tom",
    "cymbal",
    "timpani",
    "marimba_vibe",
    "wood_metal_hit",
    "footstep_scrape",
    "mechanical_foley",
];

pub static ACOUSTIC_PERC_SPECS: &[ParamSpec] = &[
    e("model", "楽器", &MODEL_NAMES, "snare_drum", "鳴らす楽器・物。snare_drum(スネア。D2 = 38 が普通の胴、高い音ほど小さく締まる)、kick_tom(音の高さがそのまま太鼓の高さ。B0〜C2 = 35〜36 でキック、G2 = 43 前後でフロアタム、D3 = 50 前後でハイタム)、cymbal(C#3 = 49 が普通のクラッシュ)、timpani(D2〜C4 で音程のはっきりした太鼓)、marimba_vibe(F2〜C7。material で木のマリンバから金属のビブラフォンへ)、wood_metal_hit(木・石・ガラス・金属を叩く・割る効果音。C4 = 60 が普通の大きさ)、footstep_scrape(足音・砂利・擦れ・床のきしみ。音を伸ばすと擦り続ける)、mechanical_foley(スイッチ・ラチェット・ドア・サーボ。音を伸ばすと回り続ける)。"),
    f("material", "材質", None, 0.0, 1.0, 0.0, "何でできているか。wood_metal_hit と footstep_scrape は 0 = 木・0.33 = 石・0.66 = ガラスやタイル・1 = 金属の間をなめらかに移る。marimba_vibe は 0 = 木のマリンバ、1 = 長く伸びるビブラフォン。snare_drum は 0 = 木の胴、1 = 金属の胴(縁の響きが硬く伸びる)。cymbal は 0 = 暗く落ち着いた、1 = 明るく鋭い。mechanical_foley は 0 = 薄い板・樹脂、1 = 厚い鋼。kick_tom と timpani では打面の張りの明るさ。"),
    f("mallet_hardness", "打つ物の硬さ", None, 0.0, 1.0, 0.5, "叩く物の硬さ。0 は柔らかいフェルト・ゴム(丸く、頭の無い音)、0.5 がその楽器の普通のスティックやマレット、1 は硬い木・金属(頭が鋭く、高い音まで出る)。強いノートほど自動で少し硬くなる。"),
    f("strike_pos", "打つ位置", None, 0.0, 1.0, 0.35, "どこを叩くか。0 はまんなか(太く短い)、0.35 がその楽器の普通の位置、1 は縁(基音が引っ込み、倍音と胴・枠の響きが前に出る。スネアはリムショット)。シンバルは 0 がカップ(鐘のような芯)、1 が縁(大きく広がる)。ティンパニは普通の位置が縁寄り。"),
    f("tension_drop", "音程の下がり", None, 0.0, 1.0, 0.4, "強く叩いたとき、膜の張りで高く始まってから下りてくる量。0 は最初から同じ高さ、0.4 が自然、1 は大きくうなる(昔の太いキック・劇伴の大太鼓)。弱い音ではほとんど下がらない。footstep_scrape と mechanical_foley では、伸ばしている間のきしみの量(0.5 から上で聞こえ始める)。"),
    f("snare_buzz", "響き線・ざらつき", None, 0.0, 1.0, 0.5, "触れ合ってざらつく音の量。snare_drum は裏の響き線(0 = 響き線を外した太鼓、0.5 が普通、1 = 緩めてジャラジャラ長い)。wood_metal_hit は割れて散る破片、footstep_scrape は砂利の粒と擦れ、mechanical_foley は歯車のかみ合う音。ほかの楽器では効かない。"),
    f("shimmer", "金属のきらめき", None, 0.0, 1.0, 0.5, "叩いた後、低い鳴りから高い鳴りへエネルギーが移っていく量。cymbal では、上げると叩いた直後よりも少し後にシャーッと高い音が開く。0 は動かない響き。wood_metal_hit と mechanical_foley は金属に近いほど効く。太鼓・ティンパニ・音板では効かない。"),
    f("damping", "響きの止め方", None, 0.0, 1.0, 0.2, "響きの短さ。0 で長く伸び、0.2 が普通、0.5 で布やテープを貼った締まった音、1 で手で押さえた詰まった音。上げるほど、ノートを離したときに手で止める動き(シンバルのチョーク)も強くなる。"),
    f("size", "大きさ", None, 0.0, 1.0, 0.5, "物の大きさ。snare_drum・cymbal・効果音は、上げると低く長く、下げると高く短い。音の高さがノートで決まる kick_tom・timpani・marimba_vibe では、胴と共鳴管の大きさ(響きの低さと長さ)だけが変わる。"),
    f("noise_detail", "触れる音", None, 0.0, 1.0, 0.4, "叩いた瞬間の、皮や表面とこすれ合う細かい音の量。0.3〜0.5 で近くで録った感じ、0 で無し、0.8 以上はブラシ・ざらざらした表面。"),
    e("room", "部屋", &["auto", "dead_booth", "wood_room", "drum_room", "dry_close"], "auto", "録る部屋。auto は楽器に合った部屋(太鼓・シンバル・ティンパニは天井の高い drum_room、marimba_vibe は wood_room、効果音は響きの短い dead_booth)。dry_close は響き無し(後から場面に合わせた響きを付ける効果音に)。"),
    e("miking", "立て方", &["auto", "mono_close", "xy", "ortf", "ab_spaced", "ms"], "auto", "マイクの立て方。auto は楽器に合った立て方(シンバル・ティンパニ・マリンバは広い ortf、スネアは xy、キックと効果音は mono_close)。ms は正面が芯、ab_spaced はいちばん広い。"),
    e("mic", "マイク", &["auto", "condenser", "ribbon", "dynamic", "small_diaphragm"], "auto", "マイクの種類。auto は楽器に合ったもの(スネアとキックは dynamic、シンバルと足音は small_diaphragm、ほかは condenser)。dynamic は中高域のアタックが前に、condenser は艶と空気、ribbon は高域が丸く、small_diaphragm は細部。"),
    e("polar", "指向性", &["auto", "cardioid", "omni", "figure8", "supercardioid"], "auto", "マイクの拾う向き。auto は cardioid(前だけ)。omni は全方向(近づいても低音が増えず、部屋の鳴りがたっぷり入る)、figure8 は前と後ろ(横は拾わない。近接の低音が最も太い)、supercardioid は cardioid より狭く、ほかの太鼓の被りを避ける向き。"),
    fs("distance_m", "距離", Some("m"), 0.0, 2.5, 0.0, 0.5, "叩く所からマイクまでの距離。0 は楽器に合った距離(キック 0.35、スネア 0.4、シンバル 0.9、ティンパニ 0.65 など)。0.2 で革や破片の細部まで、1.5 以上で部屋の響きが前に出て大きな空間の音になる。"),
    f("angle_deg", "角度", Some("°"), -90.0, 90.0, 0.0, "マイクの正面から見た楽器の向き。0 は真正面、+ で楽器が右寄り、- で左寄り。外すほど高域が落ちて、シンバルや打面の刺さる頭が丸くなる(20〜45)。figure8 の 90 は直接の音がほぼ消えて部屋の響きだけになる。"),
    f("room_mic", "部屋のマイク", None, 0.0, 1.0, 0.2, "後ろに立てた部屋のマイクを混ぜる量。0.2〜0.4 でドラムに空気と大きさ、0.6 以上で部屋ごと鳴るロックの音。近い効果音は 0〜0.1。"),
    f("preamp", "プリアンプ", None, 0.0, 1.0, 0.15, "マイクプリの色(わずかな歪み)。0.1〜0.3 で密度、0.5 以上は頭が潰れて太い。0 で色付け無し。"),
    f("gain_db", "音量", Some("dB"), -24.0, 12.0, 0.0, "楽器の大きさ(マイクの手前)。大きくするほど preamp も深く掛かる。"),
];

// ============================== 楽器ごとの表 =============================

/// 楽器の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PercModel {
    SnareDrum,
    KickTom,
    Cymbal,
    Timpani,
    MarimbaVibe,
    WoodMetalHit,
    FootstepScrape,
    MechanicalFoley,
}

/// 楽器の物理の値
struct Spec {
    /// 普通の大きさになる音(MIDI)と、そのときのいちばん低い鳴り(Hz)、ノートの高さに付いて動く割合
    /// (1 ならノートの高さどおり)
    pitch: (f32, f32, f32),
    /// 触れている長さ(秒、強さ 1・硬さ 0.5)と、硬さ 0 ↔ 0.5 ↔ 1 の倍率
    touch: (f32, f32),
    /// 打つ位置(まんなか 0 〜 縁 1): つまみ 0・0.35・1 のとき
    place: [f32; 3],
    /// 張りで上がる高さの上限(割合、`tension_drop` 1)と、エネルギーの物差し
    drop: (f32, f32),
    /// 触れる音の大きさ
    scuff: f32,
    /// ノートを離した後の、減る長さの倍率(`damping` 0.2 以下)
    off: f32,
    level: f32,
    body: Radiator,
    studio: (RoomKind, Miking, MicKind, f32),
}

/// 使わない鳴り
const REST: Mode = (1000.0, 1.0, [0.0; 3]);

static SNARE: Spec = Spec {
    pitch: (38.0, 186.0, 0.4),
    touch: (0.0016, 2.4),
    place: [0.0, 0.24, 0.93],
    drop: (0.3, 0.9),
    scuff: 0.9,
    off: 1.0,
    level: 0.16,
    body: Radiator {
        shares: [(0.5, 0.2), (0.3, 0.2)],
        // 上の膜・下の膜と響き線・胴の横
        direct: [[1.0, 0.15], [0.1, 0.9], [0.25, 0.25]],
        air: (3500.0, 0.4),
        low_cut: 70.0,
        high_cut: [15_000.0, 17_000.0, 9000.0],
        modes: [
            (215.0, 10.0, [0.2, 0.1, 0.5]),
            (330.0, 12.0, [0.1, 0.1, 0.5]),
            (455.0, 14.0, [0.1, -0.1, 0.45]),
            (610.0, 16.0, [-0.1, 0.1, 0.4]),
            (790.0, 18.0, [0.1, 0.1, 0.4]),
            (980.0, 18.0, [0.1, -0.1, -0.4]),
            (1230.0, 18.0, [-0.1, 0.1, 0.35]),
            (1560.0, 18.0, [0.1, 0.1, 0.35]),
            (1990.0, 16.0, [0.1, -0.1, 0.3]),
            (2540.0, 14.0, [0.1, 0.1, -0.3]),
            (3250.0, 12.0, [0.1, 0.1, 0.25]),
            (4200.0, 10.0, [0.05, 0.1, 0.2]),
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(0.0, 0.0, 0.1, 0.35),
            pt(0.05, 0.05, -0.1, 0.2),
            pt(-0.14, 0.05, 0.0, 0.3),
        ],
    },
    studio: (RoomKind::DrumRoom, Miking::Xy, MicKind::Dynamic, 0.4),
};

static KICK: Spec = Spec {
    pitch: (69.0, 440.0, 1.0),
    touch: (0.0034, 2.2),
    place: [0.0, 0.2, 0.9],
    drop: (0.6, 0.8),
    scuff: 0.8,
    off: 1.0,
    level: 0.2,
    body: Radiator {
        shares: [(0.6, -0.2), (0.4, 0.2)],
        // 打面・裏の膜・胴の横
        direct: [[1.0, 0.2], [0.35, 0.5], [0.2, 0.15]],
        air: (3000.0, 0.3),
        low_cut: 18.0,
        high_cut: [11_000.0, 5000.0, 4000.0],
        modes: [
            (58.0, 5.0, [0.1, 0.4, 0.1]),
            (92.0, 6.0, [0.1, 0.35, 0.2]),
            (138.0, 7.0, [0.1, 0.3, 0.3]),
            (195.0, 8.0, [0.05, 0.2, 0.3]),
            (270.0, 9.0, [0.05, -0.2, 0.25]),
            (365.0, 10.0, [0.05, 0.15, 0.25]),
            (490.0, 11.0, [0.05, 0.1, -0.2]),
            (650.0, 12.0, [0.05, 0.1, 0.2]),
            (870.0, 12.0, [0.05, -0.1, 0.15]),
            (1150.0, 12.0, [0.05, 0.05, 0.15]),
            (1600.0, 10.0, [0.05, 0.05, 0.1]),
            (2300.0, 9.0, [0.05, 0.05, 0.1]),
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(0.0, 0.0, 0.0, 0.3),
            pt(0.0, 0.35, 0.0, 0.15),
            pt(-0.24, 0.18, 0.05, 0.2),
        ],
    },
    studio: (
        RoomKind::DrumRoom,
        Miking::MonoClose,
        MicKind::Dynamic,
        0.35,
    ),
};

static CYMBAL: Spec = Spec {
    pitch: (49.0, 236.0, 0.5),
    // スティックの先は小さく硬い。長く触れると、中心になる 2〜10kHz の鳴りが起きない
    touch: (0.0003, 2.6),
    place: [0.0, 0.6, 1.0],
    drop: (0.0, 1.0),
    scuff: 0.5,
    off: 1.0,
    level: 0.095,
    body: Radiator {
        shares: [(0.3, 0.0), (0.2, 0.1)],
        // カップ・縁・全体
        direct: [[0.9, 0.15], [0.15, 0.9], [0.35, 0.45]],
        air: (5000.0, 0.5),
        low_cut: 700.0,
        high_cut: [19_000.0, 19_000.0, 14_000.0],
        modes: [REST; 16],
        points: [
            pt(0.0, 0.0, 0.04, 0.2),
            pt(0.2, -0.05, 0.0, 0.3),
            pt(-0.18, 0.1, 0.0, 0.2),
        ],
    },
    studio: (
        RoomKind::DrumRoom,
        Miking::Ortf,
        MicKind::SmallDiaphragm,
        0.9,
    ),
};

static TIMPANI: Spec = Spec {
    pitch: (69.0, 440.0, 1.0),
    // 大きく柔らかいフェルト。短いと、皮の高い鳴りが起きて弦をはじいた音に寄る
    touch: (0.006, 1.6),
    place: [0.0, 0.72, 0.96],
    drop: (0.03, 0.12),
    scuff: 0.9,
    off: 0.45,
    level: 0.115,
    body: Radiator {
        shares: [(0.5, 0.0), (0.4, 0.1)],
        // 打つ側の膜・向かいの膜・釜
        direct: [[1.0, 0.2], [0.2, 0.9], [0.25, 0.3]],
        air: (1500.0, 0.3),
        low_cut: 24.0,
        high_cut: [3200.0, 2600.0, 900.0],
        modes: [
            (84.0, 5.0, [0.1, 0.1, 0.4]),
            (128.0, 5.0, [0.1, 0.1, 0.25]),
            (176.0, 6.0, [0.1, 0.1, 0.2]),
            (238.0, 7.0, [0.05, 0.1, 0.3]),
            (322.0, 8.0, [0.05, 0.05, 0.25]),
            (437.0, 9.0, [0.05, 0.05, 0.2]),
            (590.0, 10.0, [0.05, 0.05, 0.15]),
            (810.0, 10.0, [0.0, 0.05, 0.1]),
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
            pt(0.15, -0.15, 0.1, 0.2),
            pt(-0.2, 0.15, 0.1, 0.15),
            pt(0.0, 0.05, -0.25, 0.1),
        ],
    },
    // 遠いと、床と壁の返しが低い基音を音ごとに強めたり消したりする
    studio: (RoomKind::DrumRoom, Miking::Ortf, MicKind::Condenser, 0.65),
};

static MARIMBA: Spec = Spec {
    pitch: (69.0, 440.0, 1.0),
    touch: (0.0011, 2.6),
    place: [0.0, 0.14, 0.85],
    drop: (0.0, 1.0),
    scuff: 0.3,
    off: 1.0,
    level: 0.15,
    body: Radiator {
        shares: [(0.07, 0.0), (0.07, 0.0)],
        // 音板・共鳴管・枠
        direct: [[1.0, 0.0], [0.0, 1.0], [0.15, 0.1]],
        air: (3000.0, 0.3),
        low_cut: 45.0,
        high_cut: [16_000.0, 3500.0, 5000.0],
        modes: [
            (180.0, 5.0, [0.0, 0.05, 0.12]),
            (310.0, 6.0, [0.0, 0.05, 0.12]),
            (520.0, 7.0, [0.0, 0.0, 0.1]),
            (860.0, 8.0, [0.0, 0.0, 0.1]),
            (1450.0, 8.0, [0.0, 0.0, 0.08]),
            (2400.0, 8.0, [0.0, 0.0, 0.06]),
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
            pt(0.05, 0.0, 0.1, 0.25),
            pt(-0.05, 0.05, -0.3, 0.05),
            pt(-0.25, 0.1, 0.0, 0.2),
        ],
    },
    studio: (RoomKind::WoodRoom, Miking::Ortf, MicKind::Condenser, 0.7),
};

static HIT: Spec = Spec {
    pitch: (60.0, 430.0, 1.0),
    touch: (0.0011, 2.0),
    place: [0.0, 0.3, 1.0],
    drop: (0.0, 1.0),
    scuff: 0.35,
    off: 1.0,
    level: 0.14,
    body: Radiator {
        shares: [(0.4, 0.0), (0.3, 0.1)],
        // 触れた所・物の面・置いた台
        direct: [[1.0, 0.1], [0.1, 0.9], [0.1, 0.1]],
        air: (4000.0, 0.4),
        low_cut: 60.0,
        high_cut: [18_000.0, 15_000.0, 3000.0],
        modes: [
            (110.0, 4.0, [0.0, 0.05, 0.35]),
            (170.0, 5.0, [0.0, 0.05, 0.3]),
            (260.0, 5.0, [0.0, 0.05, 0.25]),
            (410.0, 6.0, [0.0, 0.05, 0.2]),
            (640.0, 6.0, [0.0, 0.0, 0.15]),
            (1000.0, 6.0, [0.0, 0.0, 0.1]),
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
            pt(0.0, 0.0, 0.0, 0.3),
            pt(0.1, 0.05, 0.05, 0.2),
            pt(-0.05, 0.05, -0.2, 0.05),
        ],
    },
    studio: (
        RoomKind::DeadBooth,
        Miking::MonoClose,
        MicKind::Condenser,
        0.4,
    ),
};

static FOOTSTEP: Spec = Spec {
    pitch: (48.0, 92.0, 0.5),
    touch: (0.0042, 2.4),
    place: [0.0, 0.35, 1.0],
    drop: (0.0, 1.0),
    scuff: 0.6,
    off: 1.0,
    level: 0.24,
    body: Radiator {
        shares: [(0.6, -0.1), (0.3, 0.2)],
        // 靴の触れる所・床板・床下
        direct: [[1.0, 0.15], [0.25, 0.8], [0.15, 0.1]],
        air: (4000.0, 0.4),
        low_cut: 35.0,
        high_cut: [16_000.0, 8000.0, 1200.0],
        modes: [
            (64.0, 4.0, [0.0, 0.1, 0.5]),
            (97.0, 5.0, [0.0, 0.1, 0.45]),
            (148.0, 5.0, [0.0, 0.15, 0.4]),
            (215.0, 6.0, [0.0, 0.15, 0.3]),
            (310.0, 7.0, [0.0, 0.15, 0.2]),
            (450.0, 7.0, [0.0, 0.1, 0.15]),
            (650.0, 8.0, [0.0, 0.1, 0.1]),
            (980.0, 8.0, [0.0, 0.1, 0.05]),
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
            pt(0.0, 0.0, -0.1, 0.25),
            pt(0.15, 0.1, -0.15, 0.15),
            pt(-0.1, 0.15, -0.25, 0.0),
        ],
    },
    studio: (
        RoomKind::DeadBooth,
        Miking::MonoClose,
        MicKind::SmallDiaphragm,
        0.6,
    ),
};

static MECHANICAL: Spec = Spec {
    pitch: (60.0, 640.0, 0.7),
    touch: (0.0005, 2.4),
    place: [0.0, 0.4, 1.0],
    drop: (0.0, 1.0),
    scuff: 1.0,
    off: 1.0,
    level: 0.13,
    body: Radiator {
        shares: [(0.5, 0.0), (0.4, 0.1)],
        // 歯と爪・筐体の面・取り付けた台
        direct: [[1.0, 0.1], [0.15, 0.9], [0.1, 0.15]],
        air: (4000.0, 0.3),
        low_cut: 90.0,
        high_cut: [18_000.0, 12_000.0, 2500.0],
        modes: [
            (165.0, 6.0, [0.0, 0.2, 0.35]),
            (248.0, 8.0, [0.0, 0.25, 0.3]),
            (371.0, 10.0, [0.0, 0.3, 0.2]),
            (540.0, 12.0, [0.0, 0.3, 0.15]),
            (770.0, 14.0, [0.05, -0.25, 0.1]),
            (1120.0, 16.0, [0.05, 0.25, 0.05]),
            (1640.0, 18.0, [0.05, 0.2, 0.0]),
            (2350.0, 18.0, [0.05, -0.2, 0.0]),
            (3300.0, 16.0, [0.05, 0.15, 0.0]),
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
            REST,
        ],
        points: [
            pt(0.0, 0.0, 0.0, 0.3),
            pt(0.08, 0.04, 0.03, 0.2),
            pt(-0.06, 0.05, -0.12, 0.05),
        ],
    },
    studio: (
        RoomKind::DeadBooth,
        Miking::MonoClose,
        MicKind::Condenser,
        0.35,
    ),
};

impl PercModel {
    fn parse(name: &str) -> Self {
        match name {
            "kick_tom" => PercModel::KickTom,
            "cymbal" => PercModel::Cymbal,
            "timpani" => PercModel::Timpani,
            "marimba_vibe" => PercModel::MarimbaVibe,
            "wood_metal_hit" => PercModel::WoodMetalHit,
            "footstep_scrape" => PercModel::FootstepScrape,
            "mechanical_foley" => PercModel::MechanicalFoley,
            _ => PercModel::SnareDrum,
        }
    }

    fn spec(self) -> &'static Spec {
        match self {
            PercModel::SnareDrum => &SNARE,
            PercModel::KickTom => &KICK,
            PercModel::Cymbal => &CYMBAL,
            PercModel::Timpani => &TIMPANI,
            PercModel::MarimbaVibe => &MARIMBA,
            PercModel::WoodMetalHit => &HIT,
            PercModel::FootstepScrape => &FOOTSTEP,
            PercModel::MechanicalFoley => &MECHANICAL,
        }
    }

    pub(crate) fn radiator(self) -> &'static Radiator {
        &self.spec().body
    }
}

// ============================== 焼き込み ================================

/// 焼き込み済みパラメータ(1 トラック分)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticPercParams {
    pub model: PercModel,
    pub material: f32,
    pub mallet_hardness: f32,
    pub strike_pos: f32,
    pub tension_drop: f32,
    pub snare_buzz: f32,
    pub shimmer: f32,
    pub damping: f32,
    pub size: f32,
    pub noise_detail: f32,
    pub studio: StudioKnobs,
    /// リニアゲイン(dB から変換済み)
    pub gain: f32,
}

fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

impl AcousticPercParams {
    pub(crate) fn from_map(map: &ParamMap) -> Self {
        let s = ACOUSTIC_PERC_SPECS;
        let mut p = AcousticPercParams {
            model: PercModel::parse(choice(map, s, "model")),
            material: 0.0,
            mallet_hardness: 0.0,
            strike_pos: 0.0,
            tension_drop: 0.0,
            snare_buzz: 0.0,
            shimmer: 0.0,
            damping: 0.0,
            size: 0.0,
            noise_detail: 0.0,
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
            "material" => self.material = unit,
            "mallet_hardness" => self.mallet_hardness = unit,
            "strike_pos" => self.strike_pos = unit,
            "tension_drop" => self.tension_drop = unit,
            "snare_buzz" => self.snare_buzz = unit,
            "shimmer" => self.shimmer = unit,
            "damping" => self.damping = unit,
            "size" => self.size = unit,
            "noise_detail" => self.noise_detail = unit,
            "gain_db" => self.gain = db_to_amp(v.clamp(-24.0, 12.0)),
            _ => return self.studio.set(name, v),
        }
        true
    }

    /// 録り方(`auto` は楽器の既定に)
    pub fn studio(&self) -> StudioMicSetup {
        self.studio.setup(self.model.spec().studio)
    }

    /// 胴の鳴りの高さの倍率(`size` 0.5 で 1)
    pub(crate) fn body_scale(&self) -> f32 {
        1.7_f32.powf(1.0 - 2.0 * self.size)
    }
}

/// つまみ 0・`mid`・1 のときの値の間を、直線でつなぐ
fn bend3(x: f32, mid: f32, [a, b, c]: [f32; 3]) -> f32 {
    if x < mid {
        lerp(a, b, x / mid)
    } else {
        lerp(b, c, (x - mid) / (1.0 - mid))
    }
}

// ============================== 鳴りの表 =================================

/// 円い膜の固有の鳴り: ベッセル関数の次数・零点・大きさをそろえる倍率 `1 / |J_{m+1}(零点)|`(低い順)
const MEMBRANE: [(u8, f32, f32); 17] = [
    (0, 2.40483, 1.9262),
    (1, 3.83171, 2.4829),
    (2, 5.13562, 2.9440),
    (0, 5.52008, 2.9389),
    (3, 6.38016, 3.3526),
    (1, 7.01559, 3.3320),
    (4, 7.58834, 3.7263),
    (2, 8.41724, 3.6848),
    (0, 8.65373, 3.6839),
    (5, 8.77148, 4.0744),
    (3, 9.76102, 4.0094),
    (6, 9.93611, 4.4027),
    (1, 10.17347, 4.0047),
    (4, 11.06471, 4.3127),
    (7, 11.08637, 4.7150),
    (2, 11.61984, 4.3021),
    (0, 11.79153, 4.3018),
];

/// 第 1 種ベッセル関数 `J_m(x)`(`x` は 13 まで。積分の台形則で、この範囲では 1e-5 より正確)
fn bessel(m: u8, x: f32) -> f32 {
    const N: usize = 24;
    let mut sum = 0.0;
    for i in 0..=N {
        let t = PI * i as f32 / N as f32;
        let w = if i == 0 || i == N { 0.5 } else { 1.0 };
        sum += w * (m as f32 * t - x * t.sin()).cos();
    }
    sum / N as f32
}

/// ティンパニの釜の空気でそろった鳴り: 高さ(基音 (1,1) に対する比)・60dB 減る長さの比・大きさ・次数・零点。
/// (1,1)・(2,1)・(3,1)… が 1 : 1.5 : 2 : 2.5 … に並び、はっきりした音程になる。
/// 2.5 から上は、残すと弦の倍音列に聞こえるので、頭の「皮の張り」が分かるだけの大きさと長さにとどめる
const KETTLE: [(f32, f32, f32, u8, f32); 14] = [
    (0.84, 0.12, 1.0, 0, 2.40483),
    (1.0, 1.0, 3.0, 1, 3.83171),
    (1.503, 0.75, 0.65, 2, 5.13562),
    (1.72, 0.08, 0.8, 0, 5.52008),
    (1.997, 0.55, 1.3, 3, 6.38016),
    (2.16, 0.1, 0.8, 1, 7.01559),
    (2.49, 0.2, 0.8, 4, 7.58834),
    (2.70, 0.09, 0.8, 2, 8.41724),
    (2.97, 0.12, 0.8, 5, 8.77148),
    (3.24, 0.08, 0.8, 3, 9.76102),
    (3.46, 0.09, 0.8, 6, 9.93611),
    (3.95, 0.08, 0.8, 7, 11.08637),
    (4.43, 0.07, 0.8, 8, 12.22509),
    (4.91, 0.06, 0.8, 9, 13.3543),
];

/// 金属の円板(シンバル)の固有の鳴りの比。初めの 4 つは打った瞬間の胴鳴り(すぐ消える)、残りの 24 個が
/// 1.6〜10.5kHz(普通の大きさで)に詰まった、整数比にならない鳴り。間が狭く、どの 1 つも音の高さには聞こえない
const PLATE: [f32; 28] = [
    2.31, 3.17, 4.36, 5.61, 6.83, 7.29, 8.07, 8.61, 9.52, 10.13, 11.24, 12.02, 13.27, 14.11, 15.52,
    16.49, 17.94, 19.33, 20.71, 22.63, 24.14, 26.05, 28.3, 30.22, 33.1, 35.8, 39.7, 44.3,
];
/// [`PLATE`] のうち、すぐ消える胴鳴りの数
const BODY_MODES: usize = 4;

/// 物を叩いたときの鳴りの比(低い順。木の塊・石・ガラスの器・金属の棒と板)
const SOLID: [[f32; 4]; 14] = [
    [1.0, 1.0, 1.0, 1.0],
    [1.58, 1.83, 2.32, 1.52],
    [2.42, 2.71, 2.36, 2.76],
    [3.1, 3.42, 4.25, 3.31],
    [4.0, 4.45, 4.33, 5.4],
    [4.86, 5.38, 6.63, 5.72],
    [5.9, 6.6, 6.71, 7.9],
    [7.1, 7.9, 9.38, 8.93],
    [8.3, 9.3, 9.51, 10.6],
    [9.6, 10.9, 12.5, 13.34],
    [11.2, 12.7, 12.7, 14.1],
    [13.1, 14.8, 16.0, 17.2],
    [15.4, 17.1, 16.3, 18.64],
    [18.0, 19.9, 19.8, 22.1],
];

/// 材質の並び(木・石・ガラス・金属)の間の値(大きさの比で混ぜる)
fn blend(material: f32, t: [f32; 4]) -> f32 {
    let x = 3.0 * material.clamp(0.0, 1.0);
    let i = (x as usize).min(2);
    t[i] * (t[i + 1] / t[i]).powf(x - i as f32)
}

// ============================== 声 ======================================

/// 鳴りの高さ・やりとり・減り方を計算し直す間隔(サンプル)
const TICK: u32 = 32;
/// 鳴りの数(4 個ずつ)
const GROUPS: usize = 10;
const MODES: usize = GROUPS * LANES;
/// シンバルの、混み合った鳴りの帯の組(4 個ずつ。はっきりした鳴りのすぐ後ろに並ぶ)
const SWELLS: usize = 3;
/// これより小さくなったら鳴り終わり
const SILENT: f32 = 4e-5;
/// 粒 1 つの立ち上がりの速さ(秒。山はこの 1 倍の所、消えるまで約 5 倍)
const GRAIN: f32 = 0.0008;

/// 触れている間の力。山の形(sin²)で、合計がちょうど `amp`(サンプルレートによらない)
#[derive(Clone, Copy, Debug, Default)]
struct Pulse {
    /// 経過と長さ(サンプル)
    t: f32,
    len: f32,
    amp: f32,
}

impl Pulse {
    fn new(secs: f32, amp: f32, sr: f32) -> Self {
        Pulse {
            t: 0.0,
            len: (secs * sr).max(3.0),
            amp,
        }
    }

    #[inline(always)]
    fn on(&self) -> bool {
        self.t < self.len
    }

    /// (力, 0〜1 の押し具合)
    #[inline(always)]
    fn next(&mut self) -> (f32, f32) {
        if !self.on() {
            return (0.0, 0.0);
        }
        self.t += 1.0;
        let s = (PI * (self.t / self.len).min(1.0)).sin();
        (self.amp * 2.0 * s * s / self.len, s * s)
    }
}

/// 響き線の接触の強さ(定理 11.3)。隙間 `gap` より小さい振れではちょうど 0、いつも 1 未満
#[inline(always)]
fn snare_contact(gap: f32, x: f32) -> f32 {
    let d = (x.abs() - gap).max(0.0);
    d / (1.0 + d)
}

/// 張りで上がった高さの倍率(定理 11.2)
#[inline(always)]
fn tension(rise: f32, energy: f32) -> f32 {
    1.0 + rise * (energy / (1.0 + energy))
}

/// 低い鳴りから高い鳴りへ、大きい方から小さい方へ振幅を回転で渡す(定理 11.1。2 乗の和は変わらない)。
/// 角は半角の正接 `t` で決めるので、`c² + s² = 1` が式の上でちょうど成り立つ
fn exchange(a: &mut [f32], step: usize, amount: f32) {
    for i in 0..a.len().saturating_sub(step) {
        let (x, y) = (a[i], a[i + step]);
        let (x2, y2) = (x * x, y * y);
        let t = amount * (x2 - y2) / (x2 + y2 + 1e-20);
        let k = 1.0 / (1.0 + t * t);
        let (c, s) = ((1.0 - t * t) * k, 2.0 * t * k);
        a[i] = c * x - s * y;
        a[i + step] = s * x + c * y;
    }
}

/// 次に起きる接触の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// もう無い
    Rest,
    /// 足の爪先
    Toe,
    /// 床や蝶番のきしみ(くっついては滑る 1 回)
    Creak,
    /// 掛け金が落ちる
    Latch,
    /// 歯車の歯
    Tooth,
    /// ドラムロール／マリンバロール連打(定理 15.4)
    Roll,
}

/// 発音中の 1 打。左右は放射の 2 か所(打面・触れた所と、裏面・縁・筐体)
#[derive(Clone, Debug)]
pub struct AcousticPercVoice {
    bank: Resonators<GROUPS>,
    /// 接触の力・雑音の入り方と、2 か所への出方
    hit: [Lane; GROUPS],
    rough: [Lane; GROUPS],
    out: [[Lane; 2]; GROUPS],
    /// 鳴りの角周波数(rad / サンプル)と、1 サンプルの減り(自然対数、0 以下)
    w: [f32; MODES],
    fall: [f32; MODES],
    /// 使う組の数と、はっきりした鳴りの数(残りは、数えきれない高い鳴りをまとめた幅の広い鳴り)
    groups: u8,
    clear: u8,
    left: u32,
    /// 今の高さ・減り方の倍率
    mult: f32,
    slack: f32,
    pulse: Pulse,
    /// 触れる音の大きさと減り方
    scuff: f32,
    scuff_k: f32,
    /// 響き線の揺れ(接触が切れた後もわずかに残る)と減り方、張りの隙間
    wire: f32,
    wire_k: f32,
    /// シンバルの、混み合った鳴りの帯ごとの大きさ(隣のはっきりした鳴りから、少し遅れて受け取る)
    swell: [Lane; SWELLS],
    /// 1 つ前の雑音(差を取って、帯の下に漏れる低い音を消す)
    last: f32,
    /// 粒(砂利・破片): 今の粒(なめらかに立ち上がって消える山。2 段)・起きる割合(1 サンプルあたり)・大きさの減り方
    grain: [f32; 2],
    grain_rate: f32,
    grain_amp: f32,
    grain_k: f32,
    /// 擦れ・回転の強さ(0〜1)
    rub: f32,
    next: Next,
    wait: f32,
    count: u16,
    /// 同じ接触をもう一度起こすときの長さ(秒)と大きさ
    touch: f32,
    amp: f32,
    level: f32,
    /// 奏法: 手で押さえる量と、離したときに止めるか
    hush: f32,
    choke: bool,
    noise: Noise,
    pub(crate) expr: PitchExpr,
    ratio: f32,
    released: bool,
    env: f32,
    sample_rate: f32,
}

/// 鳴りを 1 つずつ並べる
struct Draft<'a> {
    v: &'a mut AcousticPercVoice,
    n: usize,
    dice: Noise,
}

impl Draft<'_> {
    fn put(&mut self, hz: f32, fall: f32, hit: f32, rough: f32, out: [f32; 2]) {
        if self.n >= MODES {
            return;
        }
        let sr = self.v.sample_rate;
        let (g, k) = (self.n / LANES, self.n % LANES);
        // 高すぎて鳴らせないものは起こさない
        let on = if (10.0..0.4 * sr).contains(&hz) {
            1.0
        } else {
            0.0
        };
        self.v.w[self.n] = TAU * hz.clamp(10.0, 0.45 * sr) / sr;
        self.v.fall[self.n] = fall;
        self.v.hit[g][k] = hit * on;
        self.v.rough[g][k] = rough * on;
        self.v.out[g][0][k] = out[0];
        self.v.out[g][1][k] = out[1];
        self.n += 1;
    }

    /// はっきりした鳴り: 高さ・60dB 減る長さ(秒)・叩いたときの大きさ・2 か所への出方。
    /// 大きさは音ごとにわずかに揺れる
    fn ring(&mut self, hz: f32, t60: f32, hit: f32, out: [f32; 2]) {
        self.chime(hz, t60, hit, 0.0, out);
    }

    /// 粒でも起きる、はっきりした鳴り(割れたガラスの破片)
    fn chime(&mut self, hz: f32, t60: f32, hit: f32, rough: f32, out: [f32; 2]) {
        let sway = 1.0 + 0.1 * self.dice.next();
        let fall = -6.9078 / (t60.max(2e-3) * self.v.sample_rate);
        self.put(hz, fall, hit * sway, rough, out);
    }

    /// 幅の広い鳴り(高い鳴りの混み合った所): 高さ・鋭さ・雑音の入り方・2 か所への出方
    fn band(&mut self, hz: f32, q: f32, rough: f32, out: [f32; 2]) {
        let fall = -PI * hz / (q * self.v.sample_rate);
        // 大きさ 1 の雑音が、大きさ 1 で出てくるように
        let gain = (2.0 * (1.0 - (2.0 * fall).exp())).sqrt();
        self.put(hz, fall, 0.0, rough * gain, out);
    }
}

impl AcousticPercVoice {
    /// `seed` は音ごとの小さなばらつき(打つ位置・硬さ・鳴りの割合・雑音)の種
    pub fn start(
        p: &AcousticPercParams,
        freq: f32,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
        seed: u32,
    ) -> Self {
        let s = p.model.spec();
        let sr = sample_rate.max(8000.0);
        let freq = if freq.is_finite() {
            freq.clamp(16.0, 12_000.0)
        } else {
            s.pitch.1
        };
        let mut vel = vel.clamp(0.0, 1.0);
        let roll = articulation == Articulation::Tremolo;
        let (hush, choke, hard_bias, place_override) = match articulation {
            Articulation::PalmMute => (0.42, true, 0.0, None),
            Articulation::Staccato => (0.1, true, 0.0, None),
            Articulation::GhostNote => {
                vel *= 0.36;
                (0.18, false, -0.22, None)
            }
            Articulation::Slap => {
                vel = (vel * 1.25).min(1.15);
                // リムショット: 縁(0.86)付近を硬く叩き、金属リムモードを強く鳴らす
                (0.0, false, 0.28, Some(0.86))
            }
            Articulation::Accent => {
                vel = (vel * 1.25).min(1.15);
                (0.0, false, 0.12, None)
            }
            Articulation::Tremolo => (0.0, false, 0.05, None),
            _ => (0.0, false, 0.0, None),
        };
        let mut dice = Noise::new(seed ^ freq.to_bits());
        let amp = (vel * (1.0 + 0.03 * dice.next())).powf(1.6);
        let hard = (p.mallet_hardness + hard_bias + 0.05 * dice.next() + 0.25 * (vel - 0.7)
            - if hush > 0.3 { 0.12 } else { 0.0 })
        .clamp(0.0, 1.0);
        let place = (place_override.unwrap_or_else(|| bend3(p.strike_pos, 0.35, s.place))
            + 0.035 * dice.next())
        .clamp(0.0, 1.0);
        // 硬いほど・強いほど短い(Hertz の接触。強さの 1/5 乗)
        let touch = s.touch.0 * s.touch.1.powf(1.0 - 2.0 * hard) * (0.15 + vel).powf(-0.2);
        let hz = s.pitch.1 * (freq / hz_of(s.pitch.0)).powf(s.pitch.2);
        let mut v = AcousticPercVoice {
            bank: Resonators::new(),
            hit: [[0.0; LANES]; GROUPS],
            rough: [[0.0; LANES]; GROUPS],
            out: [[[0.0; LANES]; 2]; GROUPS],
            w: [0.0; MODES],
            fall: [0.0; MODES],
            groups: 0,
            clear: 0,
            left: 0,
            mult: 0.0,
            slack: 0.0,
            pulse: Pulse::new(touch, amp, sr),
            scuff: 0.0,
            scuff_k: (-1.0 / (2.5 * touch * sr)).exp(),
            wire: 0.0,
            wire_k: (-1.0 / (0.009 * sr)).exp(),
            swell: [[0.0; LANES]; SWELLS],
            last: 0.0,
            grain: [0.0; 2],
            grain_rate: 0.0,
            grain_amp: 0.0,
            grain_k: 1.0,
            rub: 0.0,
            next: if roll { Next::Roll } else { Next::Rest },
            wait: if roll { 0.062 * sr } else { 0.0 },
            count: 0,
            touch,
            amp,
            level: s.level,
            hush,
            choke,
            noise: dice,
            expr: PitchExpr::new(articulation, sample_rate),
            ratio: 1.0,
            released: false,
            env: 0.5,
            sample_rate: sr,
        };
        dice.next();
        let mut d = Draft {
            v: &mut v,
            n: 0,
            dice,
        };
        match p.model {
            PercModel::SnareDrum => d.snare(p, hz * p.body_scale(), place),
            PercModel::KickTom => d.drum(p, hz, place),
            PercModel::Cymbal => d.cymbal(p, hz * p.body_scale(), place),
            PercModel::Timpani => d.kettle(p, hz, place),
            PercModel::MarimbaVibe => d.bar(p, hz, place),
            PercModel::WoodMetalHit => d.solid(p, hz * p.body_scale(), place),
            PercModel::FootstepScrape => d.floor(p, hz * p.body_scale(), place),
            PercModel::MechanicalFoley => d.casing(p, hz * p.body_scale(), place),
        }
        let n = d.n;
        v.groups = n.div_ceil(LANES) as u8;
        v
    }

    pub fn note_off(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.left = 0;
        // 機械は、離したときに掛け金が戻る。ロールは離した瞬間に停止
        if self.next == Next::Tooth {
            self.next = Next::Latch;
            self.wait = 0.004 * self.sample_rate;
        } else if self.next == Next::Roll {
            self.next = Next::Rest;
        }
    }

    pub fn finished(&self) -> bool {
        self.env < SILENT && !self.pulse.on() && self.next == Next::Rest && self.rub < 1e-4
    }

    /// `mid` に 2 か所の振動の平均、`side` に差の半分を書く。`stop` なら鳴り終わる手前で止める。
    /// 返り値は作ったサンプル数
    pub fn render_block(
        &mut self,
        p: &AcousticPercParams,
        mid: &mut [f32],
        side: &mut [f32],
        stop: bool,
    ) -> usize {
        let groups = (self.groups as usize).min(GROUPS);
        let out_gain = p.gain * self.level;
        // 柔らかい物は長く触れるが、こすれる音は小さい
        let scuff_level =
            p.noise_detail * p.model.spec().scuff * 2.5_f32.powf(2.0 * p.mallet_hardness - 1.0);
        let snare = p.model == PercModel::SnareDrum;
        // 緩めるほど隙間が狭く、よく触れる
        let gap = 0.05 * (1.0 - 0.85 * p.snare_buzz);
        let wire_level = if snare { 1.5 * p.snare_buzz } else { 0.0 };
        let rub_level = 0.3 * self.amp.sqrt() * (0.15 + 0.85 * p.noise_detail);
        // 1 粒は 2〜5ms の山(1 サンプルで跳ぶと、割れた音に聞こえる)
        let soft = if self.grain_rate > 0.0 {
            1.0 - (-1.0 / (GRAIN * self.sample_rate)).exp()
        } else {
            0.0
        };
        // シンバルの帯が並ぶ所(ほかの楽器では使わない)
        let dense = if p.model == PercModel::Cymbal {
            self.clear as usize / LANES
        } else {
            GROUPS
        };
        for (i, (m, sd)) in mid.iter_mut().zip(side.iter_mut()).enumerate() {
            if stop && self.finished() {
                return i;
            }
            if self.left == 0 {
                self.left = TICK;
                self.tick(p);
            }
            self.left -= 1;
            if self.next != Next::Rest {
                self.wait -= 1.0;
                if self.wait <= 0.0 {
                    self.touch_again(p);
                }
            }

            // 接触の力と、触れ合う雑音(どれも大きさに上限がある)
            let (force, press) = self.pulse.next();
            let white = self.noise.next();
            self.scuff = (press * self.pulse.amp).max(self.scuff * self.scuff_k);
            let mut level = scuff_level * self.scuff;
            if snare {
                // 裏の膜の振れ(低い 8 つの鳴り)が隙間を越えた間だけ、響き線が触れる
                let x: f32 = (0..2)
                    .map(|g| {
                        let (im, out) = (&self.bank.im[g], &self.out[g][1]);
                        (0..LANES).map(|k| im[k] * out[k]).sum::<f32>()
                    })
                    .sum();
                self.wire = (self.wire * self.wire_k).max(snare_contact(gap, 0.7 * x));
                level += wire_level * self.wire;
            }
            level += rub_level * self.rub;
            if self.grain_rate > 0.0 {
                if self.noise.next().abs() < self.grain_rate {
                    let size = self.noise.next();
                    self.grain[0] += self.grain_amp * size * size;
                }
                self.grain[1] += soft * (self.grain[0] - self.grain[1]);
                self.grain[0] -= soft * self.grain[0];
                level += self.grain[1];
                self.grain_amp *= self.grain_k;
            }
            let mut rough = level * white;
            let airy = white - self.last;
            if dense < GROUPS {
                self.last = white;
                rough = level * airy;
            }

            let (hit, noisy, swell) = (&self.hit, &self.rough, &self.swell);
            self.bank.step_first(groups, |g| {
                let more = if g < dense {
                    None
                } else {
                    swell.get(g - dense)
                };
                match more {
                    None => std::array::from_fn(|k| force * hit[g][k] + rough * noisy[g][k]),
                    Some(more) => std::array::from_fn(|k| (rough + airy * more[k]) * noisy[g][k]),
                }
            });
            let [a, b] = collect(&self.bank.im[..groups], &self.out[..groups]);
            let (a, b) = (a * out_gain, b * out_gain);
            *m = 0.5 * (a + b);
            *sd = 0.5 * (a - b);
            self.env = a.abs().max(b.abs()).max(self.env * 0.9995);
        }
        mid.len()
    }

    /// 32 サンプルごと: 高さ(張り・ベンド)・鳴りどうしのやりとり・減り方を決め直す
    fn tick(&mut self, p: &AcousticPercParams) {
        let s = p.model.spec();
        let n = (self.groups as usize * LANES).min(MODES);
        let clear = (self.clear as usize).min(n);
        if self.expr.is_active() {
            for _ in 0..TICK {
                self.ratio = self.expr.next_ratio(self.sample_rate);
            }
        }
        // 張り: 大きく振れているほど高い
        let (rise, scale) = s.drop;
        let mut mult = self.ratio;
        if rise > 0.0 && p.tension_drop > 0.0 {
            let mut e = 0.0;
            for g in 0..clear.div_ceil(LANES).min(2) {
                for k in 0..LANES {
                    e += self.bank.re[g][k].powi(2) + self.bank.im[g][k].powi(2);
                }
            }
            mult *= tension(rise * p.tension_drop, scale * e);
        }
        self.creep(p);

        // やりとり(金属だけ)
        let metal = match p.model {
            PercModel::Cymbal => 1.0,
            PercModel::WoodMetalHit => (3.0 * p.material - 2.0).max(0.0) * 0.4,
            PercModel::MechanicalFoley => 0.4 * p.material,
            _ => 0.0,
        };
        let mut shift = [0.0f32; MODES];
        let mut moving = metal * p.shimmer > 0.0;
        if p.model == PercModel::Cymbal || moving {
            // 鳴りごとのエネルギー
            let mut a = [0.0f32; MODES];
            for (i, a) in a.iter_mut().enumerate().take(clear) {
                let (g, k) = (i / LANES, i % LANES);
                *a = self.bank.re[g][k].powi(2) + self.bank.im[g][k].powi(2);
            }
            let e: f32 = a[..clear].iter().sum();
            // 小さくなったら、もう移らない
            moving &= e > 2e-4;
            if moving {
                a[..clear].iter_mut().for_each(|a| *a = a.sqrt());
                let was = a;
                exchange(
                    &mut a[..clear],
                    5,
                    0.008 * metal * p.shimmer * (e / (0.02 + e)).sqrt(),
                );
                for i in 0..clear {
                    // 倍率 g を TICK 回に分けて掛ける。log g ≥ 1 − 1/g なので、渡しすぎない
                    if a[i] > 1e-12 {
                        shift[i] = (1.0 - was[i] / a[i]).max(-1.0) / TICK as f32;
                    }
                }
                a[..clear].iter_mut().for_each(|a| *a *= *a);
            }
            if p.model == PercModel::Cymbal {
                self.swell(&a[..clear], p);
            }
        }

        // 減り方
        let d = p.damping;
        let mut slack = if d < 0.2 {
            2.0_f32.powf(5.0 * d - 1.0)
        } else {
            30.0_f32.powf((d - 0.2) / 0.8)
        };
        slack *= 20.0_f32.powf(self.hush);
        if self.released {
            slack /= match p.model {
                PercModel::MarimbaVibe => lerp(1.0, 0.09, p.material),
                _ => s.off,
            };
            let hold = if self.choke {
                1.0
            } else {
                ((d - 0.2) / 0.8).max(0.0)
            };
            slack *= 14.0_f32.powf(hold);
        }
        if (mult - self.mult).abs() < 1e-6 && slack == self.slack && !moving {
            return;
        }
        self.mult = mult;
        // 渡している間は毎回、渡し終えたら 1 度だけ決め直す
        self.slack = if moving { -1.0 } else { slack };
        for (i, shift) in shift.into_iter().enumerate().take(n) {
            let (sin, cos) = (self.w[i] * mult).min(0.92 * PI).sin_cos();
            let fall = if i < clear {
                self.fall[i] * slack + shift
            } else {
                self.fall[i]
            };
            let r = fall.exp();
            self.bank.turn[i / LANES][0][i % LANES] = r * cos;
            self.bank.turn[i / LANES][1][i % LANES] = r * sin;
        }
    }

    /// シンバルの混み合った鳴り(数えきれないので雑音の帯で表す)の大きさ。隣のはっきりした鳴り(エネルギー `e`)が鳴っている
    /// 分だけ鳴り、きらめきを上げるほど、少し遅れて(高い所ほど遅く)開く
    fn swell(&mut self, e: &[f32], p: &AcousticPercParams) {
        let secs = TICK as f32 / self.sample_rate;
        let depth = 0.8 + 1.0 * p.shimmer;
        for (b, v) in self.swell.iter_mut().flatten().enumerate() {
            let at = (BODY_MODES + 2 * b).min(e.len().saturating_sub(4));
            let near: f32 = e[at..].iter().take(4).sum();
            let to = depth * near.sqrt();
            let slow = p.shimmer * (0.012 + 0.003 * b as f32);
            *v += (to - *v) * if to > *v { secs / (secs + slow) } else { 1.0 };
        }
    }

    /// 擦れの強さを、触れている間は上げ、離したら下げる
    fn creep(&mut self, p: &AcousticPercParams) {
        // 機械は、歯と掛け金が当たった瞬間にしか音を出さない(間に擦れる雑音は無い)
        if p.model != PercModel::FootstepScrape {
            return;
        }
        let secs = TICK as f32 / self.sample_rate;
        let (to, speed) = if self.released && self.next != Next::Toe {
            (0.0, 0.035)
        } else {
            // 着いた瞬間がいちばん強く、そのまま伸ばすと軽く擦り続ける
            (0.6 * p.snare_buzz, 0.05)
        };
        // 足の運び・回転のゆっくりしたむら
        let sway = 1.0 + 0.35 * self.noise.next();
        self.rub += (to * sway - self.rub) * (secs / speed).min(1.0);
        if to == 0.0 && self.rub < 2e-4 {
            self.rub = 0.0;
        }
        self.grain_amp = 2.0 * self.amp.sqrt() * self.rub;
    }

    /// 次の接触を起こし、その次を決める
    fn touch_again(&mut self, p: &AcousticPercParams) {
        let sr = self.sample_rate;
        let wobble = 1.0 + 0.25 * self.noise.next();
        let creak = (2.0 * p.tension_drop - 1.0).max(0.0);
        let after = |v: &Self| match p.model {
            // 伸ばしている間だけ続く
            _ if v.released => Next::Rest,
            PercModel::FootstepScrape if creak > 0.0 => Next::Creak,
            PercModel::MechanicalFoley => Next::Tooth,
            _ => Next::Rest,
        };
        match self.next {
            Next::Rest => {}
            Next::Roll => {
                if self.released {
                    self.next = Next::Rest;
                } else {
                    // 16 Hz 前後のドラム／マリンバロール(左右スティックの微妙な強弱ゆらぎ付き、定理 15.4)
                    self.pulse = Pulse::new(self.touch, 0.58 * wobble * self.amp, sr);
                    self.next = Next::Roll;
                    self.wait = (0.058 * (0.88 + 0.24 * self.noise.next().abs())) * sr;
                }
            }
            Next::Toe => {
                self.pulse = Pulse::new(0.8 * self.touch, 0.55 * wobble * self.amp, sr);
                // 爪先に体重が乗り、もう一度踏みしめる
                self.rub = self.rub.max(0.8 * p.snare_buzz);
                self.next = after(self);
                self.wait = 0.05 * sr;
            }
            Next::Creak => {
                self.count = self.count.wrapping_add(1);
                // くっついては滑る速さと力は、体重の掛かり方でゆっくり動く
                let (slow, lean) = (self.count as f32 * 0.026).sin_cos();
                let push = 0.45 * creak * (0.7 - 0.3 * lean) * self.amp;
                // 1 回の滑りは、押されて戻る 1 組。差し引き 0 なので、床の低い鳴りがうなり続けない
                if self.count % 2 == 1 {
                    self.pulse = Pulse::new(0.0013, push, sr);
                    self.wait = 0.0013 * sr;
                } else {
                    self.pulse = Pulse::new(0.0013, -push, sr);
                    self.wait = sr * (0.85 + 0.15 * wobble) / (105.0 + 45.0 * slow);
                }
                self.next = after(self);
            }
            Next::Latch => {
                self.pulse = Pulse::new(0.8 * self.touch, 0.6 * wobble * self.amp, sr);
                self.next = if self.released {
                    Next::Rest
                } else {
                    Next::Tooth
                };
                self.wait = 0.09 * sr;
            }
            Next::Tooth => {
                self.count = self.count.wrapping_add(1);
                // 1 つおきに強い(爪が上がって落ちる)
                let strong = if self.count % 2 == 0 { 1.0 } else { 0.55 };
                self.pulse = Pulse::new(
                    0.7 * self.touch,
                    0.6 * p.snare_buzz * strong * wobble * self.amp,
                    sr,
                );
                let hz = 24.0 * p.body_scale() * (1.0 + 0.6 * creak);
                self.wait = sr / hz * (1.0 + 0.04 * self.noise.next());
                self.next = after(self);
            }
        }
    }

    /// 1 サンプル作る([`Self::render_block`] の 1 サンプル版)。(平均, 差の半分)
    pub fn next_stereo(&mut self, p: &AcousticPercParams) -> (f32, f32) {
        let (mut m, mut s) = ([0.0], [0.0]);
        self.render_block(p, &mut m, &mut s, false);
        (m[0], s[0])
    }
}

/// `i` 番目の鳴りの、出ていく向き(±1)
fn flip(i: usize) -> f32 {
    if (2.4 * i as f32).cos() > 0.0 {
        1.0
    } else {
        -1.0
    }
}

/// MIDI の高さの周波数(Hz)
fn hz_of(key: f32) -> f32 {
    440.0 * 2.0_f32.powf((key - 69.0) / 12.0)
}

impl Draft<'_> {
    /// 膜の鳴り: 基音の高さ・長さ(秒)・打つ位置・高い鳴りほど弱くなる割合・短くなる割合。
    /// 節の多い鳴りほど遠くへ届きにくく、節の無い(円い)鳴りは空気を大きく押すので早く減る
    fn membrane(&mut self, count: usize, hz: f32, t60: f32, place: f32, (tilt, short): (f32, f32)) {
        for (m, zero, norm) in MEMBRANE.into_iter().take(count) {
            let ratio = zero / MEMBRANE[0].1;
            // 前後の空気を一緒に動かすので、低い鳴りは理想の膜より低くなる分だけ間が広い
            let ratio = ratio * (1.0 + 0.06 * (1.0 - 1.0 / ratio));
            let shape = bessel(m, zero * place) * norm / MEMBRANE[0].2;
            let far = 1.0 / (1.0 + 0.45 * m as f32);
            let back = if m == 0 { 0.8 } else { -0.5 * far };
            let round = if m == 0 { 0.55 } else { 1.0 };
            let round = if ratio > 1.01 { round } else { 1.0 };
            let t = t60 * round / (1.0 + short * (ratio - 1.0));
            self.ring(
                hz * ratio,
                t,
                round * shape * ratio.powf(-tilt),
                [far, back],
            );
        }
    }

    /// 裏の膜と響き線の太鼓
    fn snare(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let metal = p.material;
        self.membrane(16, hz, 0.27, place, (0.1, 0.25));
        // 2 枚の膜が逆向きに振れる鳴り
        self.ring(1.78 * hz, 0.2, 0.55 * bessel(0, 2.4 * place), [0.7, -0.9]);
        // 縁と枠: 縁に近いほどよく鳴る
        let rim = 0.06 + 2.4 * ((place - 0.55) / 0.4).clamp(0.0, 1.0).powi(2);
        let size = p.body_scale();
        for (hz, g) in [(815.0, 0.6), (1430.0, 0.8), (2380.0, 0.9)] {
            let t = lerp(0.07, 0.42, metal);
            self.ring(hz * size.sqrt(), t, rim * g, [0.7, 0.35]);
        }
        self.clear();
        let tight = lerp(1.0, 1.12, metal);
        for (hz, q, g) in [
            (950.0, 0.8, 0.4),
            (2000.0, 0.9, 0.6),
            (3700.0, 1.0, 0.75),
            (6200.0, 1.1, 0.9),
            (9800.0, 1.2, 0.7),
        ] {
            self.band(hz * tight, q, g, [0.3, 1.0]);
        }
    }

    /// キック〜タム
    fn drum(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let low = (hz / 60.0).max(0.4);
        // 低い太鼓は毛布やビーターで早く止まる。タムは伸びる
        let tom = ((hz - 68.0) / 34.0).clamp(0.0, 1.0);
        let t = lerp(0.4, 1.7, tom) * low.powf(-0.2) * 1.35_f32.powf(2.0 * p.size - 1.0);
        // キックはビーター、タムはスティック
        self.retouch(lerp(1.0, 0.4, tom));
        let short = lerp(1.0, 0.7, tom) - 0.35 * p.material;
        self.membrane(17, hz, t, place, (lerp(0.7, 0.1, tom), short));
        // 裏の膜とのやりとりで分かれた、もう 1 つの低い鳴り
        self.ring(1.7 * hz, 0.3 * t, 0.3, [0.35, -0.7]);
        self.clear();
        let bright = lerp(1.6, 2.4, p.material) * lerp(1.0, 2.6, tom);
        for (hz, q, g) in [
            (900.0, 0.9, 0.3 + 0.3 * tom),
            (2100.0, 1.0, 0.6),
            (3600.0, 1.1, 0.55),
            (6800.0, 1.1, 0.2),
        ] {
            self.band(hz, q, g * bright, [1.0, 0.15]);
        }
    }

    /// シンバル: 28 個の板の鳴りと、その間と上を埋める混み合った 12 の帯
    fn cymbal(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let long = 1.5_f32.powf(2.0 * p.size - 1.0);
        for (i, ratio) in PLATE.into_iter().enumerate() {
            let hz = hz * ratio * (1.0 + 0.012 * self.dice.next());
            let side = (1.7 * i as f32).cos();
            if i < BODY_MODES {
                // 薄い板は低い音を放射しにくい(表と裏が打ち消し合う)。打った瞬間の厚みだけを残す
                let t = long * 0.14;
                self.ring(hz, t, 0.25 + 0.08 * i as f32, [0.8, 0.5 + 0.3 * side]);
                continue;
            }
            let x = (i - BODY_MODES) as f32 / (PLATE.len() - BODY_MODES - 1) as f32;
            // カップでは中ほどの鳴り(芯)、縁では全部が起きる
            let cup = (-((x - 0.36) / 0.16).powi(2)).exp();
            let near = (1.0 - place / 0.55).max(0.0);
            // 縁に近いほど、腹と節が鳴りごとに入れ替わる
            let shape = lerp(
                0.7 + 0.3 * (2.1 * i as f32 + 5.0 * place).cos(),
                0.3 + 1.5 * cup,
                near,
            );
            // 中心の 3〜8kHz がいちばん長い。下の鳴りを長く残すと、鐘のような高さが聞こえる
            let core = (hz / 3300.0).min(1.0).powf(1.6);
            let t = long * 6.6 * core / (1.0 + (hz / lerp(9000.0, 14_000.0, p.material)).powi(2));
            // 向きは鳴りごとに違う(全部がそろうと、頭が 1 本の針になる)
            let far = flip(i) * (0.8 + 0.3 * x);
            self.ring(
                hz,
                t,
                0.42 * (0.6 + 0.4 * core) * (1.0 - 0.25 * x) * shape,
                [far * (0.7 + 0.3 * side), far * (0.7 - 0.45 * side)],
            );
        }
        self.clear();
        let lift = lerp(0.85, 1.15, p.material);
        for i in 0..SWELLS * LANES {
            let hz = 1750.0 * 1.232_f32.powi(i as i32);
            // 差を取った雑音は低いほど小さいので、その分を戻す
            let tilt = 2.0 * (PI * (hz * lift / self.v.sample_rate).min(0.45)).sin();
            let g = (0.9 - 0.02 * i as f32) / tilt;
            let side = if i % 2 == 0 { 1.0 } else { 0.6 };
            self.band(hz * lift, 4.0, g, [side, 1.6 - side]);
        }
    }

    /// ティンパニ
    fn kettle(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let t60 = 2.6 * (110.0 / hz).powf(0.5) * 1.4_f32.powf(2.0 * p.size - 1.0);
        // 高い(小さく、張りの強い)太鼓ほど、皮がマレットを早くはね返す
        self.retouch((98.0 / hz).powf(0.45).clamp(0.55, 1.1));
        for (ratio, t, g, m, zero) in KETTLE {
            let shape = bessel(m, zero * place) * 2.4;
            // 向かい側では、奇数の節の鳴りが逆に振れる
            let back = if m % 2 == 1 { -0.7 } else { 0.7 };
            let t = t60 * t * lerp(0.9, 1.3, p.material);
            self.ring(hz * ratio, t, g * shape, [1.0, back]);
        }
        self.clear();
        // フェルトが皮を押す「ボムッ」と、そのあとの皮の細かい揺れ。高い音は入れない
        self.v.scuff_k = (-1.0 / (0.07 * self.v.sample_rate)).exp();
        for (hz, q, g) in [(240.0, 0.8, 1.2), (520.0, 0.8, 1.5), (1100.0, 0.9, 1.4)] {
            self.band(hz, q, g, [1.0, 0.2]);
        }
    }

    /// 調律した音板と共鳴管(1 : 4 : 10 に削ってある)
    fn bar(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let metal = p.material;
        let wood = 1.1 * (220.0 / hz).powf(0.4);
        let steel = 7.5 * (220.0 / hz).powf(0.45);
        let t60 = wood.max(0.05) * (steel / wood).max(1.0).powf(metal);
        // 振れの形: まんなかで 2 番目の鳴りは節
        let shapes = [
            (PI * 0.5 * place / 0.55).cos(),
            (PI * place / 0.95).sin(),
            (PI * 1.5 * place / 0.82).cos(),
            (PI * 2.0 * place / 0.95).sin(),
        ];
        let falls = [1.0, 0.24, 0.11, 0.06];
        let gains = [1.0, 1.4, 1.5, 0.8];
        // 高い音ほど、小さく硬いマレットを選ぶ
        self.retouch((220.0 / hz).powf(0.75).clamp(0.15, 1.0));
        for (i, ratio) in [1.0, 4.0, 10.0, 18.2].into_iter().enumerate() {
            let t = t60 * lerp(falls[i], falls[i].sqrt(), metal);
            self.ring(hz * ratio, t, gains[i] * shapes[i], [1.0, 0.0]);
        }
        // 板のねじれ(低い音でだけわずかに聞こえる)
        self.ring(2.68 * hz, 0.12 * t60, 0.06 + 0.2 * place, [0.8, 0.0]);
        self.ring(6.3 * hz, 0.06 * t60, 0.05 + 0.15 * place, [0.7, 0.0]);
        // 共鳴管: 基音だけをためて返す。板より早く立ち上がりきり、板のエネルギーを使うので少し短い
        let pipe = lerp(0.9, 0.7, metal) * 1.3_f32.powf(2.0 * p.size - 1.0);
        self.ring(hz, 0.8 * t60, pipe * shapes[0], [0.0, 1.0]);
        self.clear();
        for (hz, q, g) in [(1500.0, 0.9, 0.4), (3800.0, 1.0, 0.5)] {
            self.band(hz, q, g, [1.0, 0.0]);
        }
    }

    /// 物を叩く・割る
    fn solid(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let m = p.material;
        let t60 = blend(m, [0.13, 0.26, 0.95, 3.6]) * 1.4_f32.powf(2.0 * p.size - 1.0);
        let slope = blend(m, [0.85, 0.7, 0.55, 0.4]);
        let tilt = blend(m, [1.15, 0.75, 0.6, 0.55]);
        let hz = hz * blend(m, [1.0, 1.35, 1.9, 1.5]);
        self.retouch(blend(m, [1.15, 0.6, 0.45, 0.45]));
        // 割れて散る破片。だんだんまばらに弱くなる。ガラスと金属では、破片が高い鳴りも鳴らす
        let chips = p.snare_buzz * p.snare_buzz;
        let ringing = (3.0 * m - 1.0).clamp(0.0, 1.0);
        for (i, ratios) in SOLID.into_iter().enumerate() {
            let ratio = blend(m, ratios);
            let x = i as f32;
            // 縁に寄せるほど、低い鳴りより高い鳴りが起きる
            let shape = 0.35 + 0.65 * (0.9 * x * (place + 0.35)).cos().abs();
            // 手で持つ・置く場所が毎回わずかに違い、高い鳴りほど起き方が変わる
            let shape = shape * (1.0 + (0.1 + 0.08 * x).min(0.45) * self.dice.next());
            let hz = hz * (1.0 + 0.004 * self.dice.next());
            let up = (1.0 + x).powf(0.5 * (place - 0.3));
            let side = (2.3 * x).cos();
            // 向きは鳴りごとに違う(全部がそろうと、頭が 1 本の針になる)
            let far = flip(i);
            self.chime(
                hz * ratio,
                t60 * ratio.powf(-slope),
                0.95 * shape * up * ratio.powf(-tilt),
                if i > 2 {
                    0.06 * ringing * ratio.powf(-0.4)
                } else {
                    0.0
                },
                [far * (0.7 + 0.3 * side), far * (0.7 - 0.3 * side)],
            );
        }
        self.clear();
        let lift = blend(m, [0.8, 1.2, 1.7, 1.6]);
        for (hz, g) in [(900.0, 0.5), (2100.0, 0.5), (4200.0, 0.32), (7300.0, 0.15)] {
            self.band(hz * lift, 1.2, g, [1.0, 0.5]);
        }
        let sr = self.v.sample_rate;
        if chips > 0.0 {
            self.v.grain_rate = 260.0 * chips / sr;
            self.v.grain_amp = 1.6 * chips * self.v.amp;
            self.v.grain_k = (-1.0 / (blend(m, [0.05, 0.08, 0.16, 0.1]) * sr)).exp();
        }
    }

    /// 足音・擦れ・きしみ
    fn floor(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let m = p.material;
        let t60 = blend(m, [0.16, 0.06, 0.09, 0.5]);
        let hz = hz * blend(m, [1.0, 1.5, 2.2, 2.6]);
        self.retouch(blend(m, [1.0, 0.8, 0.5, 0.5]));
        for (i, ratios) in SOLID.into_iter().take(12).enumerate() {
            let x = i as f32;
            let ratio = blend(m, ratios);
            let shape = 0.4 + 0.6 * (1.1 * x * (place + 0.3)).cos().abs();
            let side = (1.9 * x).cos();
            self.ring(
                hz * ratio,
                t60 * ratio.powf(-0.45),
                1.2 * shape * ratio.powf(-0.8),
                [flip(i) * (0.6 + 0.3 * side), flip(i) * (0.8 - 0.2 * side)],
            );
        }
        self.clear();
        // 表面の粒: 木は低く鈍い、砂利は中域、ガラスと金属は高い
        let lift = blend(m, [0.7, 1.0, 1.5, 1.7]);
        for (hz, g) in [
            (420.0, 0.3),
            (1050.0, 0.5),
            (2200.0, 0.6),
            (4000.0, 0.42),
            (6900.0, 0.22),
            (10_500.0, 0.08),
        ] {
            self.band(hz * lift, 1.1, 0.6 * g, [1.0, 0.4]);
        }
        let v = &mut *self.v;
        v.grain_rate = blend(m, [160.0, 420.0, 260.0, 200.0]) / v.sample_rate;
        // 踵から爪先まで。強い(速い)足ほど短い
        v.rub = p.snare_buzz;
        v.next = Next::Toe;
        v.wait = (0.17 - 0.09 * v.amp.min(1.0)) * v.sample_rate * (1.0 + 0.1 * self.dice.next());
    }

    /// 機械の筐体
    fn casing(&mut self, p: &AcousticPercParams, hz: f32, place: f32) {
        let m = p.material;
        // ねじで留まった筐体は短くしか響かない。次の歯までに静まる長さ
        let t60 = lerp(0.022, 0.075, m) * 1.5_f32.powf(2.0 * p.size - 1.0);
        for (i, ratios) in SOLID.into_iter().enumerate() {
            let x = i as f32;
            let ratio = lerp(ratios[1], ratios[3], m);
            let shape = 0.4 + 0.6 * (1.3 * x * (place + 0.3)).cos().abs();
            let side = (2.7 * x).cos();
            self.ring(
                hz * ratio,
                t60 * ratio.powf(-0.45),
                1.1 * shape * ratio.powf(-0.35),
                [flip(i) * (0.8 + 0.2 * side), flip(i) * (0.6 - 0.4 * side)],
            );
        }
        self.clear();
        for (hz, g) in [(1300.0, 0.4), (2900.0, 0.5), (5200.0, 0.45), (8800.0, 0.3)] {
            self.band(hz * lerp(0.8, 1.25, m), 1.3, g, [1.0, 0.45]);
        }
        let v = &mut *self.v;
        v.next = Next::Latch;
        v.wait = 0.022 * v.sample_rate * (1.0 + 0.15 * self.dice.next());
    }

    /// 触れている長さを、物に合わせて変える
    fn retouch(&mut self, by: f32) {
        let v = &mut *self.v;
        v.touch *= by;
        v.pulse = Pulse::new(v.touch, v.amp, v.sample_rate);
        v.scuff_k = (-1.0 / (2.5 * v.touch.max(4e-4) * v.sample_rate)).exp();
    }

    /// ここまでが、はっきりした鳴り
    fn clear(&mut self) {
        self.v.clear = self.n as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustic_trial::*;
    use crate::{AcousticPatch, AcousticStage, InstrumentParams, VoiceState};

    const PERC: &str = "acoustic_perc";
    /// 楽器と、普段使う音域の低い・中くらい・高い音
    const RANGE: [(&str, [u8; 3]); 8] = [
        ("snare_drum", [34, 38, 45]),
        ("kick_tom", [33, 41, 52]),
        ("cymbal", [42, 49, 58]),
        ("timpani", [38, 46, 58]),
        ("marimba_vibe", [45, 65, 89]),
        ("wood_metal_hit", [45, 60, 76]),
        ("footstep_scrape", [40, 48, 58]),
        ("mechanical_foley", [48, 60, 72]),
    ];

    fn knobs(model: &str, list: &[(&str, f64)]) -> InstrumentParams {
        params(PERC, model, list)
    }

    fn inner(p: &InstrumentParams) -> &AcousticPercParams {
        match p {
            InstrumentParams::AcousticPerc(p) => p,
            _ => panic!("acoustic_perc ではない"),
        }
    }

    fn voice(p: &InstrumentParams, key: u8, vel: f32, seed: u32) -> AcousticPercVoice {
        AcousticPercVoice::start(inner(p), hz(key), vel, Articulation::Normal, SR, seed)
    }

    /// `a`〜`b` Hz の大きさの、`split` より上の割合(dB)。窓を掛けた 1 点の変換を並べたもの
    fn above(x: &[f32], split: f32) -> f32 {
        let sum = |from: f32, to: f32| {
            let n = 160;
            (0..n)
                .map(|i| {
                    let f = from * (to / from).powf((i as f32 + 0.5) / n as f32);
                    partial(x, f, 1).powi(2) * f
                })
                .sum::<f32>()
                * (to / from).ln()
        };
        let (low, high) = (sum(40.0, split), sum(split, 16_000.0));
        10.0 * (high / (low + high)).max(1e-12).log10()
    }

    /// 60dB 減る長さ(秒)。10ms ごとの大きさが、いちばん大きい所から 30dB 下がるまでの 2 倍
    fn ring_time(x: &[f32]) -> f32 {
        let e: Vec<f32> = x.chunks(480).map(rms).collect();
        let (at, top) = e
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        let last = e.iter().rposition(|v| *v > top * 0.0316).unwrap();
        0.02 * (last - at) as f32
    }

    /// 近くの山の高さと、狙いの差(セント)
    fn cents(x: &[f32], f: f32) -> f32 {
        (-60..=60)
            .map(|i| 0.5 * i as f32)
            .max_by(|a, b| {
                let at = |c: f32| partial(x, f * 2.0_f32.powf(c / 1200.0), 1);
                at(*a).total_cmp(&at(*b))
            })
            .unwrap()
    }

    #[test]
    fn every_model_has_a_table_and_the_voice_stays_small() {
        assert_eq!(MODEL_NAMES.len(), RANGE.len());
        for (name, _) in RANGE {
            assert!(MODEL_NAMES.contains(&name), "{name}");
            let p = knobs(name, &[]);
            let i = MODEL_NAMES.iter().position(|m| *m == name).unwrap();
            assert_eq!(inner(&p).model as usize, i, "{name}");
        }
        // 声の置き場(全部の音源で共用)を広げない
        assert!(std::mem::size_of::<AcousticPercVoice>() < std::mem::size_of::<VoiceState>());
    }

    #[test]
    fn the_drum_head_modes_are_bessel_zeros() {
        for (m, zero, norm) in MEMBRANE {
            assert!(bessel(m, zero).abs() < 2e-5, "J{m}({zero})");
            assert!((bessel(m + 1, zero).abs() * norm - 1.0).abs() < 2e-3, "{m}");
        }
        for (_, _, _, m, zero) in KETTLE {
            assert!(bessel(m, zero).abs() < 2e-4, "J{m}({zero})");
        }
        assert!((bessel(0, 0.0) - 1.0).abs() < 1e-6 && bessel(3, 0.0).abs() < 1e-6);
    }

    /// 定理 11.1: 鳴りどうしのやりとりはエネルギーを変えず、大きい方から小さい方へ渡す
    #[test]
    fn modes_exchange_energy_without_creating_any() {
        let mut noise = Noise::new(3);
        for round in 0..200 {
            let mut a: [f32; 24] = std::array::from_fn(|_| noise.next().abs());
            let was: f64 = a.iter().map(|v| (*v as f64).powi(2)).sum();
            exchange(&mut a, 1 + round % 9, 0.3 * (round % 11) as f32);
            let now: f64 = a.iter().map(|v| (*v as f64).powi(2)).sum();
            assert!((now / was - 1.0).abs() < 1e-5, "{round}: {was} → {now}");
        }
        let mut a = [1.0f32, 0.1];
        for _ in 0..20 {
            let was = a;
            exchange(&mut a, 1, 0.05);
            assert!(a[0] < was[0] && a[1] > was[1], "{was:?} → {a:?}");
        }
        // 全部が 0 でも壊れない
        let mut a = [0.0f32; 8];
        exchange(&mut a, 5, 0.5);
        assert_eq!(a, [0.0; 8]);
    }

    /// 定理 11.2: 大きく振れるほど高く、上限を超えず、静かになれば元の高さ
    #[test]
    fn head_tension_only_raises_the_pitch() {
        assert_eq!(tension(0.6, 0.0), 1.0);
        let mut last = 1.0;
        for i in 1..=200 {
            let now = tension(0.6, 0.05 * i as f32);
            assert!(now > last && now < 1.6, "{i}: {now}");
            last = now;
        }
        assert_eq!(tension(0.0, 5.0), 1.0);
    }

    /// 定理 11.3: 隙間の中では触れず、触れた強さは 0〜1
    #[test]
    fn snare_wires_only_touch_past_the_gap() {
        for x in [-0.05f32, -0.02, 0.0, 0.03, 0.05] {
            assert_eq!(snare_contact(0.05, x), 0.0);
        }
        let mut last = 0.0;
        for i in 1..=400 {
            let now = snare_contact(0.05, 0.05 + 0.05 * i as f32);
            assert!(now > last && now < 1.0, "{i}: {now}");
            assert_eq!(now, snare_contact(0.05, -0.05 - 0.05 * i as f32));
            last = now;
        }
    }

    /// 定理 11.4: 触れている力の合計は叩いた強さそのもので、離れたら 0
    #[test]
    fn a_strike_delivers_exactly_its_impulse() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            for secs in [0.0004, 0.0021, 0.009] {
                let mut p = Pulse::new(secs, 0.7, sr);
                let mut sum = 0.0;
                while p.on() {
                    let (f, press) = p.next();
                    assert!(f >= 0.0 && (0.0..=1.0).contains(&press));
                    sum += f;
                }
                assert!((sum - 0.7).abs() < 0.02, "{sr} {secs}: {sum}");
                assert_eq!(p.next(), (0.0, 0.0));
            }
        }
    }

    /// 強く叩いた太鼓は高く始まって下りる。弱い音・つまみ 0 ではほとんど動かない
    #[test]
    fn hard_hits_start_sharp_and_settle() {
        // 基音のそばの、短い窓での高さの重心
        let glide = |model: &str, key: u8, f: f32, vel: f32, drop: f64| {
            let p = knobs(
                model,
                &[
                    ("tension_drop", drop),
                    ("strike_pos", 0.0),
                    ("snare_buzz", 0.0),
                    ("noise_detail", 0.0),
                ],
            );
            let x = Play::new(&p, key, vel).dry();
            let at = |a: f32| {
                let x = cut(&x, a, a + 0.05);
                (0..160)
                    .map(|i| f * (0.85 + 0.005 * i as f32))
                    .max_by(|a, b| partial(x, *a, 1).total_cmp(&partial(x, *b, 1)))
                    .unwrap()
            };
            1200.0 * (at(0.005) / at(0.22)).log2()
        };
        for (model, key, f) in [("kick_tom", 45, hz(45)), ("snare_drum", 38, 186.0)] {
            let (soft, hard) = (
                glide(model, key, f, 0.2, 0.8),
                glide(model, key, f, 1.0, 0.8),
            );
            let off = glide(model, key, f, 1.0, 0.0);
            assert!(hard > soft + 60.0, "{model}: 弱 {soft} / 強 {hard} セント");
            assert!(off.abs() < 25.0, "{model}: 切ったとき {off} セント");
        }
    }

    /// 響き線を締めると、高い音が大きく増える。縁を叩くと明るい
    #[test]
    fn wires_and_the_rim_brighten_the_snare() {
        let x = |list: &[(&str, f64)]| {
            Play {
                secs: 0.4,
                ..Play::new(&knobs("snare_drum", list), 38, 0.8)
            }
            .dry()
        };
        let (off, on) = (x(&[("snare_buzz", 0.0)]), x(&[("snare_buzz", 0.8)]));
        let share = |x: &[f32]| above(cut(x, 0.02, 0.2), 2000.0);
        assert!(
            share(&on) > share(&off) + 10.0,
            "{:.1} → {:.1} dB",
            share(&off),
            share(&on)
        );
        let place = |v| {
            let x = x(&[("snare_buzz", 0.0), ("strike_pos", v)]);
            above(cut(&x, 0.0, 0.12), 700.0)
        };
        let (center, rim) = (place(0.0), place(1.0));
        assert!(rim > center + 6.0, "まんなか {center:.1} / 縁 {rim:.1} dB");
    }

    /// シンバルは、叩いた直後よりも少し後に高い音が開く。きらめき 0 では開かない
    #[test]
    fn the_cymbal_opens_up_after_the_strike() {
        let opens = |v: f64| {
            let p = knobs(
                "cymbal",
                &[
                    ("shimmer", v),
                    ("noise_detail", 0.0),
                    ("mallet_hardness", 0.3),
                ],
            );
            let x = Play::new(&p, 49, 0.8).dry();
            above(cut(&x, 0.03, 0.12), 4000.0) - above(cut(&x, 0.0, 0.015), 4000.0)
        };
        let (still, normal) = (opens(0.0), opens(0.5));
        assert!(normal > 3.0, "{normal:.1} dB");
        assert!(normal > still + 3.0, "{still:.1} / {normal:.1} dB");
    }

    /// 定理 11.1 のとおり、シンバルは叩き終わってから大きくならない(渡しすぎない)
    #[test]
    fn shimmer_never_adds_energy() {
        let p = knobs("cymbal", &[("shimmer", 1.0), ("noise_detail", 0.0)]);
        let mut v = voice(&p, 49, 1.0, 5);
        let (mut m, mut s) = ([0.0; 96], [0.0; 96]);
        let mut last = f64::INFINITY;
        for block in 0..1500 {
            v.render_block(inner(&p), &mut m, &mut s, false);
            if block < 4 {
                continue;
            }
            // はっきりした鳴りだけ(幅の広い鳴りは、その大きさの雑音)
            let n = v.clear as usize;
            let e: f64 = (0..n)
                .map(|i| {
                    let (g, k) = (i / LANES, i % LANES);
                    (v.bank.re[g][k] as f64).powi(2) + (v.bank.im[g][k] as f64).powi(2)
                })
                .sum();
            assert!(e <= last * 1.000_1, "{block}: {last} → {e}");
            last = e;
        }
    }

    /// 止める奏法と、離したときの手
    #[test]
    fn a_grabbed_cymbal_stops() {
        let left = |knob: f64, art: Articulation| {
            let p = knobs("cymbal", &[("damping", knob)]);
            let x = Play {
                art,
                hold: 0.3,
                secs: 1.2,
                ..Play::new(&p, 49, 0.8)
            }
            .dry();
            db(rms(cut(&x, 0.7, 0.9)) / rms(cut(&x, 0.2, 0.3)))
        };
        let ring = left(0.2, Articulation::Normal);
        assert!(ring > -20.0, "{ring:.1}");
        assert!(left(0.2, Articulation::Staccato) < ring - 30.0);
        assert!(left(0.8, Articulation::Normal) < ring - 30.0);
        assert!(left(0.2, Articulation::PalmMute) < ring - 20.0);
    }

    /// ティンパニとマリンバは狙いの高さから 5 セント以内で、鳴りの比もそろう
    #[test]
    fn tuned_percussion_is_in_tune() {
        for (model, material, keys) in [
            ("timpani", 0.0, [38, 43, 48, 53, 60]),
            ("marimba_vibe", 0.0, [45, 53, 65, 77, 89]),
            ("marimba_vibe", 1.0, [53, 60, 67, 77, 89]),
        ] {
            let p = knobs(model, &[("material", material)]);
            for key in keys {
                for vel in [0.3, 0.7, 1.0] {
                    let x = Play {
                        secs: 1.2,
                        ..Play::new(&p, key, vel)
                    }
                    .dry();
                    let off = cents(cut(&x, 0.1, 1.1), hz(key));
                    assert!(
                        off.abs() <= 5.0,
                        "{model} {key} 強さ {vel}: {off:+.1} セント"
                    );
                }
            }
        }
        let ratio = |model: &str, key: u8, r: f32, from: f32| {
            let p = knobs(model, &[]);
            let x = Play::new(&p, key, 0.6).dry();
            cents(cut(&x, from, from + 0.4), hz(key) * r)
        };
        for r in [1.503, 1.997, 2.49] {
            assert!(ratio("timpani", 43, r, 0.2).abs() < 10.0, "{r}");
        }
        for r in [4.0, 10.0] {
            assert!(ratio("marimba_vibe", 53, r, 0.02).abs() < 6.0, "{r}");
        }
    }

    /// 木 → 石 → ガラス → 金属の順に長く伸びる。マリンバ → ビブラフォンも
    #[test]
    fn material_moves_from_wood_to_metal() {
        let long = |model: &str, material: f64, key: u8| {
            let p = knobs(model, &[("material", material), ("snare_buzz", 0.0)]);
            ring_time(
                &Play {
                    secs: 5.0,
                    ..Play::new(&p, key, 0.7)
                }
                .dry(),
            )
        };
        let t = [0.0, 0.33, 0.66, 1.0].map(|m| long("wood_metal_hit", m, 60));
        assert!(t.windows(2).all(|w| w[1] > 1.4 * w[0]), "{t:?}");
        assert!(t[0] < 0.3 && t[3] > 1.5, "{t:?}");
        let (marimba, vibe) = (long("marimba_vibe", 0.0, 60), long("marimba_vibe", 1.0, 60));
        assert!(vibe > 2.5 * marimba, "{marimba} / {vibe}");
    }

    /// 足音は踵と爪先の 2 段。砂利の擦れは伸ばしている間だけ続く
    #[test]
    fn a_footstep_lands_twice_and_scrapes_while_held() {
        let x = Play {
            hold: 0.1,
            secs: 0.5,
            ..Play::new(&knobs("footstep_scrape", &[("snare_buzz", 0.0)]), 48, 0.6)
        }
        .dry();
        let (heel, gap, toe) = (
            rms(cut(&x, 0.0, 0.03)),
            rms(cut(&x, 0.07, 0.1)),
            rms(cut(&x, 0.1, 0.16)),
        );
        assert!(toe > 1.3 * gap && heel > toe, "{heel} {gap} {toe}");
        let p = knobs(
            "footstep_scrape",
            &[("snare_buzz", 0.8), ("material", 0.33)],
        );
        let x = Play {
            hold: 1.0,
            secs: 1.6,
            ..Play::new(&p, 48, 0.7)
        }
        .dry();
        let (held, after) = (rms(cut(&x, 0.5, 0.95)), rms(cut(&x, 1.3, 1.6)));
        assert!(held > 100.0 * after.max(1e-7), "{held} / {after}");
    }

    /// 機械は、伸ばしている間だけ歯が回る
    #[test]
    fn a_ratchet_turns_while_held() {
        let p = knobs("mechanical_foley", &[("snare_buzz", 0.7)]);
        let x = Play {
            hold: 1.0,
            secs: 1.8,
            ..Play::new(&p, 60, 0.7)
        }
        .dry();
        // 5ms ごとの大きさの山を数える
        let e: Vec<f32> = cut(&x, 0.4, 1.0).chunks(240).map(peak).collect();
        let mean = e.iter().sum::<f32>() / e.len() as f32;
        let clicks = e
            .windows(3)
            .filter(|w| w[1] > w[0] && w[1] >= w[2] && w[1] > mean)
            .count();
        assert!((7..=30).contains(&clicks), "{clicks}");
        assert!(rms(cut(&x, 1.5, 1.8)) < 0.02 * rms(cut(&x, 0.4, 1.0)));
    }

    /// シンバルに、鐘のような低い音の高さが残らない(録った音で、1.2kHz より下は全体の 8% 未満)
    #[test]
    fn the_cymbal_has_no_bell_tone() {
        for key in [42, 49, 54, 58] {
            let p = knobs("cymbal", &[]);
            let (l, r) = Play::new(&p, key, 0.8).wet();
            let x: Vec<f32> = l.iter().zip(&r).map(|(l, r)| 0.5 * (l + r)).collect();
            for (a, b) in [(0.02, 0.12), (0.3, 0.5), (0.8, 1.2)] {
                let low = 1.0 - 10.0_f32.powf(0.1 * above(cut(&x, a, b), 1200.0));
                assert!(low < 0.08, "{key} {a}〜{b} 秒: {low}");
            }
        }
    }

    /// ティンパニは基音がいちばん強く、弦のような上の倍音はすぐ消える
    #[test]
    fn timpani_ring_on_the_fundamental_not_on_string_overtones() {
        let p = knobs("timpani", &[]);
        for key in [38, 43, 48, 53, 58] {
            let x = Play::new(&p, key, 0.8).dry();
            let f = hz(key);
            let late = cut(&x, 0.2, 0.8);
            let base = partial(late, f, 1);
            for (r, under) in [(1.503, 2.0), (1.997, 6.0), (2.49, 20.0), (2.97, 25.0)] {
                let gap = db(base / partial(late, f * r, 1));
                assert!(gap > under, "{key} の {r} 倍: 基音より {gap:.1} dB 下");
            }
            let high = above(late, 2.4 * f);
            assert!(high < -25.0, "{key}: {high:.1} dB");
        }
    }

    /// 砂利・破片の粒は、1 サンプルで跳ぶ針ではなく、なめらかに立ち上がって消える
    #[test]
    fn grains_are_smooth_bursts_not_spikes() {
        for (model, key, material) in [
            ("footstep_scrape", 48, 0.33),
            ("wood_metal_hit", 60, 0.0),
            ("wood_metal_hit", 60, 0.66),
        ] {
            let p = knobs(model, &[("snare_buzz", 0.9), ("material", material)]);
            let mut v = voice(&p, key, 0.9, 3);
            let (mut last, mut top, mut jump) = (0.0f32, 0.0f32, 0.0f32);
            for _ in 0..24_000 {
                v.next_stereo(inner(&p));
                jump = jump.max((v.grain[1] - last).abs());
                top = top.max(v.grain[1]);
                last = v.grain[1];
            }
            assert!(top > 0.0, "{model}: 粒が無い");
            assert!(jump < 0.08 * top, "{model} {material}: {jump} / {top}");
        }
    }

    /// 機械の歯と歯の間は静か(伸ばしている間に「シャー」と鳴り続ける雑音が無い)
    #[test]
    fn a_ratchet_is_quiet_between_the_teeth() {
        for material in [0.0, 0.6, 1.0] {
            let p = knobs("mechanical_foley", &[("material", material)]);
            let x = Play {
                hold: 1.4,
                secs: 1.4,
                ..Play::new(&p, 60, 0.7)
            }
            .dry();
            // 差を取って高い音だけにし、1ms ごとの大きさを並べる
            let y: Vec<f32> = cut(&x, 0.4, 1.4).windows(2).map(|w| w[1] - w[0]).collect();
            let mut e: Vec<f32> = y.chunks(48).map(rms).collect();
            e.sort_by(f32::total_cmp);
            let top = e[e.len() - 1];
            let (quiet, half) = (db(e[e.len() / 10] / top), db(e[e.len() / 2] / top));
            assert!(
                quiet < -35.0 && half < -20.0,
                "{material}: {quiet:.1} / {half:.1} dB"
            );
        }
    }

    /// 定理 11.5: 同じ高さを連打しても前の打の響きは切れず、1 打ごとに波形が違う
    #[test]
    fn repeated_strikes_overlap_and_never_repeat() {
        let p = knobs("timpani", &[]);
        let n = (0.25 * SR) as usize;
        let hit = |seed: u32| {
            let mut v = voice(&p, 43, 0.8, seed);
            let (mut m, mut s) = (vec![0.0; 2 * n], vec![0.0; 2 * n]);
            v.render_block(inner(&p), &mut m, &mut s, false);
            m
        };
        let (a, b) = (hit(1), hit(2));
        // 2 打目が鳴る間も、1 打目が残っている
        assert!(rms(&a[n..]) > 0.05 * rms(&b[..n]));
        for (model, keys) in RANGE {
            let p = knobs(model, &[]);
            let x = |seed| {
                let (mut m, mut s) = (vec![0.0; 6000], vec![0.0; 6000]);
                voice(&p, keys[1], 0.7, seed).render_block(inner(&p), &mut m, &mut s, false);
                m
            };
            let (a, b) = (x(1), x(2));
            let diff: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a - b).collect();
            let share = rms(&diff) / rms(&a);
            assert!(share > 0.05, "{model}: 1 打目と 2 打目の差 {share}");
            let gap = db(rms(&a) / rms(&b));
            assert!(gap.abs() < 6.0, "{model}: 大きさの差 {gap} dB");
        }
    }

    /// 同じ種なら、同じ音(決定的)。ブロックの切り方にもよらない
    #[test]
    fn the_same_seed_gives_the_same_sound_in_any_block_size() {
        for (model, keys) in RANGE {
            let p = knobs(model, &[("tension_drop", 0.9), ("shimmer", 0.9)]);
            let run = |block: usize| {
                let mut v = voice(&p, keys[1], 0.9, 7);
                let (mut m, mut s) = (vec![0.0; 9600], vec![0.0; 9600]);
                for (m, s) in m.chunks_mut(block).zip(s.chunks_mut(block)) {
                    v.render_block(inner(&p), m, s, false);
                }
                (m, s)
            };
            assert_eq!(run(480), run(37), "{model}");
        }
    }

    #[test]
    fn harder_hits_are_louder_and_harder_mallets_are_brighter() {
        for (model, keys) in RANGE {
            let p = knobs(model, &[]);
            let x = |vel| {
                Play {
                    secs: 0.3,
                    ..Play::new(&p, keys[1], vel)
                }
                .dry()
            };
            let (soft, hard) = (x(0.25), x(1.0));
            assert!(rms(&hard) > 3.0 * rms(&soft), "{model}");
            let felt = |v| {
                // 響き線は何で叩いても鳴るので、外して比べる
                let p = knobs(model, &[("mallet_hardness", v), ("snare_buzz", 0.0)]);
                // 窓の端で消えないよう、頭に無音を足して、叩いた瞬間をまんなかに置く
                let mut x = vec![0.0; (0.04 * SR) as usize];
                x.extend(Play::new(&p, keys[1], 0.7).dry());
                above(cut(&x, 0.0, 0.08), 6.0 * hz(keys[1]).max(150.0))
            };
            let (felt, wood) = (felt(0.0), felt(1.0));
            assert!(wood > felt + 2.0, "{model}: {felt:.1} → {wood:.1} dB");
        }
    }

    /// 離した後はいつか鳴り終わる
    #[test]
    fn every_hit_ends() {
        for (model, keys) in RANGE {
            for material in [0.0, 1.0] {
                let p = knobs(model, &[("material", material), ("damping", 0.3)]);
                let mut v = Play::new(&p, keys[1], 0.8).voice();
                let (mut m, mut s) = ([0.0; 256], [0.0; 256]);
                for _ in 0..20 {
                    v.render_block(&p, &mut m, &mut s, false);
                }
                v.note_off();
                let mut blocks = 0;
                while !v.finished(&p) && blocks < 4000 {
                    v.render_block(&p, &mut m, &mut s, true);
                    blocks += 1;
                }
                let secs = blocks as f32 * 256.0 / SR;
                assert!(secs < 15.0, "{model} {material}: {secs} 秒");
            }
        }
    }

    /// 段を通した音は小さすぎず、割れず、直流も無い
    #[test]
    fn recorded_levels_are_usable_and_do_not_clip() {
        for (model, keys) in RANGE {
            let p = knobs(model, &[]);
            for key in keys {
                let (l, r) = Play::new(&p, key, 0.8).wet();
                let top = peak(&l).max(peak(&r));
                assert!((0.03..0.75).contains(&top), "{model} {key}: {top}");
                let dc = l.iter().sum::<f32>().abs() / l.len() as f32;
                assert!(dc < 2e-3, "{model} {key}: 直流 {dc}");
            }
        }
    }

    /// どんなつまみ・高さでも、10 秒叩き続けて発散しない
    #[test]
    fn ten_seconds_of_abuse_never_blow_up() {
        for (i, (model, _)) in RANGE.into_iter().enumerate() {
            let (dry, wet) = torture(PERC, model, 71 + i as u32);
            assert!(dry < 6.0 && wet < 10.0, "{model}: 声 {dry} / 録音 {wet}");
        }
    }

    /// 端に振り切ったつまみで、32 声を重ねて 10 秒連打し続ける(前の声は切らない)
    #[test]
    fn ten_seconds_of_overlapping_rolls_never_blow_up() {
        const N: usize = 128;
        for (model, keys) in RANGE {
            for edge in [0.0, 1.0] {
                let mut list: Vec<(&str, f64)> = [
                    "material",
                    "mallet_hardness",
                    "strike_pos",
                    "tension_drop",
                    "snare_buzz",
                    "shimmer",
                    "size",
                    "noise_detail",
                    "room_mic",
                ]
                .map(|k| (k, edge))
                .to_vec();
                list.push(("damping", 0.0));
                let p = knobs(model, &list);
                let mut voices: Vec<Option<AcousticPercVoice>> = vec![None; 32];
                let mut stage = AcousticStage::new(SR);
                let mut top = 0.0f32;
                let blocks = (10.0 * SR) as usize / N;
                for block in 0..blocks {
                    // 53ms ごとに 1 打
                    if block % 20 == 0 {
                        let i = block / 20;
                        voices[i % 32] = Some(voice(&p, keys[i % 3], 1.0, i as u32));
                    }
                    let (mut m, mut s) = ([0.0f32; N], [0.0f32; N]);
                    for v in voices.iter_mut().flatten() {
                        let (mut a, mut b) = ([0.0f32; N], [0.0f32; N]);
                        v.render_block(inner(&p), &mut a, &mut b, false);
                        for k in 0..N {
                            m[k] += a[k];
                            s[k] += b[k];
                        }
                    }
                    if let Some(p) = AcousticPatch::of(&p) {
                        stage.follow(p, 0.0, 0);
                    }
                    stage.process_block(&mut m, &mut s);
                    assert!(m.iter().chain(&s).all(|x| x.is_finite()), "{model} {edge}");
                    top = top.max(peak(&m)).max(peak(&s));
                }
                assert!(top < 20.0, "{model} {edge}: {top}");
            }
        }
    }

    /// 数でない入力・音域の外・低いサンプルレートでも壊れない
    #[test]
    fn odd_inputs_stay_finite() {
        for (model, _) in RANGE {
            let p = knobs(model, &[]);
            for (f, vel, sr) in [
                (f32::NAN, 1.0, SR),
                (0.0, 0.0, SR),
                (30_000.0, 2.0, 192_000.0),
                (12_000.0, 1.0, 8000.0),
            ] {
                let mut v =
                    AcousticPercVoice::start(inner(&p), f, vel, Articulation::Bend, sr, u32::MAX);
                for i in 0..20_000 {
                    if i == 9000 {
                        v.note_off();
                    }
                    let (m, s) = v.next_stereo(inner(&p));
                    assert!(m.is_finite() && s.is_finite(), "{model} {f} {vel} {sr}");
                    assert!(m.abs() < 6.0 && s.abs() < 6.0, "{model} {f}: {m} {s}");
                }
            }
        }
    }

    #[test]
    fn new_perc_articulations_roll_rimshot_ghost() {
        let p = knobs("snare_drum", &[]);
        let run = |art: Articulation, hold: usize, total: usize| {
            let mut v = AcousticPercVoice::start(inner(&p), hz(38), 0.8, art, SR, 7);
            let mut out = Vec::with_capacity(total);
            for i in 0..total {
                if i == hold {
                    v.note_off();
                }
                let (m, _) = v.next_stereo(inner(&p));
                out.push(m);
            }
            out
        };
        let norm = run(Articulation::Normal, 12_000, 32_000);
        let ghost = run(Articulation::GhostNote, 12_000, 32_000);
        let rim = run(Articulation::Slap, 12_000, 32_000);
        let roll = run(Articulation::Tremolo, 24_000, 48_000);

        for xs in [&ghost, &rim, &roll] {
            assert!(xs.iter().all(|x| x.is_finite() && x.abs() < 6.0));
        }
        // GhostNote は通常打より明確に弱い
        assert!(peak(&ghost) < peak(&norm) * 0.45);
        // Rimshot (Slap) は通常打より強いアタック
        assert!(peak(&rim) > peak(&norm) * 1.05);
        // Roll (Tremolo) は押さえている 0.25〜0.45 秒でも連打エネルギーを保ち、離すと終わる
        assert!(rms(&roll[12_000..22_000]) > rms(&norm[12_000..22_000]) * 3.0);
        assert!(rms(&roll[42_000..48_000]) < rms(&roll[12_000..22_000]) * 0.25);
    }
}
