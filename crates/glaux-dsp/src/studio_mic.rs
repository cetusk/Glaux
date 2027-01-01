//! 録音スタジオとマイク(`studio_mic`)。プロのスタジオの部屋で、マイクを立てて録った音にする。
//!
//! 音は次の順に通る(どれも物理の式から係数を決める):
//!
//! 1. **部屋**: 直方体の部屋の鏡像(1 次の壁・床・天井と、2 次の 16 本)を、マイクごとに実際の距離の遅れで足す。
//!    壁の材質ごとの 1 次ローパス(吸音)を通す。その後ろに、部屋の残響時間(RT60)に合わせた短い残り(8 本の遅延線)を付ける
//! 2. **立て方**: 音源からカプセルまでの距離(遅れ・大きさ)と、カプセルの向き(指向性)を 1 本ずつ計算する
//! 3. **カプセル**: 近接効果(近いほど低域が増える。無指向では起きない)・軸外れの高域の減り・マイクの種類の色付け
//! 4. **プリアンプ**: `x / (1 + |x|)` をわずかにずらした飽和(2 次・3 次の倍音)。小さい音の大きさは変えない
//! 5. 真ん中と左右の差に分けて幅を決め、部屋のマイク(約 1.8m 後ろ)を足す
//!
//! 使い方は 2 つある:
//!
//! - エフェクト([`StudioMicState`]): ステレオの音の「左右の和」を 1 点の楽器として録る。元の左右の差は、
//!   カプセルとプリアンプを通して左右に残す
//! - 物理楽器の収音([`StudioMicStage::process_multi_source`]): 楽器の中の 2〜3 個の放射点(ギターの 12 フレットと胴、
//!   ピアノの低音側と高音側)の音を別々に受け取り、点ごとの距離・時刻の差・向きで録る
//!
//! 直接音は、いちばん近いマイクに届く時刻を 0 とする(エフェクトとしての遅れは 0)。大きさは正面の楽器が
//! 元の大きさになるようにそろえるので、距離は「部屋の響きとの割合」と「近接効果」に効く。
//!
//! 壁の吸音・指向性・近接効果・モノラル互換・飽和の式は `proofs/GlauxTheory/StudioAcoustics.lean` の
//! 定理 8.1〜8.5 に対応する。オーディオスレッドではアロケーションしない([`StudioMicStage::new`] を除く)。

use crate::effects::{run_svf_chain, smooth_coef, SvfCoeffs, SvfLanes, SvfState};
use crate::modfx::{choice, e, f, fs, get};
use crate::zerobuf::ZeroBuf;
use glaux_core::{ParamMap, ParamSpec};

/// 同時に録れる放射点の数
pub const MAX_SOURCES: usize = 3;
/// 鏡像の数(1 次 6 + 2 次 10)
const TAPS: usize = 16;
/// 部屋のマイクに届く道(直接 1 + 1 次 6)
const ROOM_TAPS: usize = 7;
/// 1 つの放射点から出る道の数。並びは [直接 L, R][鏡像 L × 16][R × 16][部屋 L × 7][R × 7]
const PATHS: usize = 2 + 2 * TAPS + 2 * ROOM_TAPS;
/// 部屋の残り(拡散した響き)の遅延線の数
const LATE: usize = 8;

/// 音速(m/s、20℃)
const SOUND: f32 = 343.0;
/// 放射点とマイクの高さ(m)
const HEIGHT: f32 = 1.1;
/// 演奏者の後ろの壁までの距離(m)
const BACK: f32 = 0.9;
/// 部屋のマイクは、手前のマイクのさらにこれだけ後ろ(m)。左右の間隔の半分(m)
const ROOM_BACK: f32 = 1.8;
const ROOM_HALF: f32 = 0.6;
/// 近接効果の強さと、距離 0 で割らないための定数(m)
const PROX: f32 = 0.4;
const PROX_R0: f32 = 0.05;
/// 遅延線に入れる最も長い差(秒)と、部屋の残りの線の最も長い長さ(秒)
const MAX_DELAY_SECS: f32 = 0.065;
const MAX_LATE_SECS: f32 = 0.0205;
/// つまみを動かしたとき、距離・大きさをこの時間をかけて動かす(秒)
const GLIDE_SECS: f32 = 0.03;
/// 直流を取る 1 次のハイパス(Hz)。プリアンプの曲線のずれから出る直流を消す
const DC_HZ: f32 = 5.0;
/// 入力の上限(壊れた値が来ても、式の中であふれないように)
const INPUT_LIMIT: f32 = 1.0e4;
/// まとめて計算する長さ(サンプル)
const CHUNK: usize = 64;
type Chunk = [f32; CHUNK];

pub static STUDIO_MIC_SPECS: &[ParamSpec] = &[
    e("room", "部屋", &["dead_booth", "wood_room", "drum_room", "dry_close"], "wood_room", "録る部屋。dead_booth は吸音したブース(響き約 0.2 秒。声・ナレーション・近くで録るアコギに)、wood_room は木の部屋(約 0.4 秒。ピアノ・アコギ・弦に自然な空気)、drum_room は天井の高い部屋(約 0.5 秒。ドラム・打楽器に迫力)、dry_close は部屋の響き無し(マイクの色だけ付ける)。"),
    e("miking", "立て方", &["mono_close", "xy", "ortf", "ab_spaced", "ms"], "xy", "マイクの立て方。mono_close は 1 本(まんなかに芯。ベース・スネア・重ねるギターに)、xy は同じ場所で 90°に開いた 2 本(モノラルにしても痩せない。迷ったらこれ)、ortf は 17cm・110°の 2 本(人の耳に近い自然な広がり。アコギ・弦)、ab_spaced は 40cm 離した 2 本(広く包まれる。ピアノ・合奏。モノラルにすると少し音色が変わる)、ms は正面と横の 2 本(広さを width で後から決められ、モノラルにすると正面の音そのもの)。"),
    e("mic", "マイク", &["condenser", "ribbon", "dynamic", "small_diaphragm"], "condenser", "マイクの種類。condenser は大口径コンデンサー(明るく艶があり、息づかいまで。声・アコギ・ピアノ)、ribbon はリボン(高域が丸く温かい。金管・弦・刺さるギターを落ち着かせる)、dynamic はダイナミック(中高域が前に出て低域が締まる。スネア・ギターアンプ・タム)、small_diaphragm は小口径コンデンサー(癖が無く細部と立ち上がりが速い。アコギ・ハット・弦)。"),
    e("polar", "指向性", &["omni", "cardioid", "figure8"], "cardioid", "拾う向き。cardioid は前だけ(部屋の響きが少なく近づくと低音が太る)、omni は全方向(近づいても低音が増えず、部屋の空気がたっぷり入る。xy では 2 本が同じ音になりモノラルに近い)、figure8 は前と後ろ(横はまったく拾わない。近接の低音が最も太い)。"),
    fs("distance_m", "距離", Some("m"), 0.08, 2.5, 0.5, 0.5, "楽器からマイクまでの距離。0.1〜0.25 で耳元のように近く低音が太い、0.4〜0.8 で楽器全体が自然に、1.5 以上で部屋の響きが前に出て奥に引っ込む。大きさはほぼ変わらず、近さと響きの割合が変わる。"),
    f("angle_deg", "角度", Some("°"), -90.0, 90.0, 0.0, "マイクの正面から見た楽器の向き。+ で楽器が右寄り、- で左寄り。外すほど高域が落ちて丸くなる(ギターの穴の前のこもり・ピッキングの耳障りな音を避けるのに 20〜45)。cardioid の 90 は半分の大きさ、figure8 の 90 は直接の音が消えて部屋の響きだけになる。"),
    f("room_mic", "部屋のマイク", None, 0.0, 1.0, 0.15, "約 1.8m 後ろに立てた、広い 2 本の部屋のマイクを混ぜる量。0.1〜0.25 で奥行きと一体感、0.4 以上でドラムが大きな部屋で鳴る迫力。低音楽器は少なめに。dry_close では効かない。"),
    f("width", "広さ", None, 0.0, 2.0, 1.0, "左右の広がり。0 で中央だけ、1 でそのまま、1.3〜1.6 で広い。ms では横のマイクの量になる。mono_close では部屋のマイクの広がりだけが変わる。"),
    f("preamp", "プリアンプ", None, 0.0, 1.0, 0.2, "マイクプリの色(トランス・真空管のわずかな歪み)。0.1〜0.3 で艶と密度、0.5〜0.8 で太く押し出し、山がなめらかに丸まる。0 で色付け無し。大きい音で入れるほどよく効く。"),
    f("mix", "ミックス", None, 0.0, 1.0, 1.0, "原音と録った音の割合。普通は 1(録り直した音に置き換える)。打ち込みの芯を残したいときに 0.4〜0.7。"),
];

pub fn catalog() -> crate::params::InstrumentInfo {
    crate::params::InstrumentInfo {
        name: "studio_mic",
        description: "録音スタジオとマイク。打ち込みの音を、プロのスタジオの部屋でマイクを立てて録ったような音にする\
            (部屋・立て方・マイクの種類・距離・部屋のマイク・プリアンプ)。生楽器(ピアノ・アコギ・弦・管・ドラム)の\
            「直接つないだだけの乾いた音」を、空気と奥行きのある音に。ホールの長い残響ではなく短い部屋の響きなので、\
            全部のトラックに同じ room で薄く掛けると同じ部屋で録ったようにまとまる。長い残響は reverb を後ろに足す。",
        params: STUDIO_MIC_SPECS,
        articulations: &[],
    }
}

// ============================== 設定 ====================================

/// 部屋
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomKind {
    /// 吸音したブース
    DeadBooth,
    /// 木の部屋
    WoodRoom,
    /// 天井の高いドラムの部屋
    DrumRoom,
    /// 部屋の響き無し
    DryClose,
}

/// マイクの立て方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Miking {
    MonoClose,
    /// 同じ場所で 90°
    Xy,
    /// 17cm・110°
    Ortf,
    /// 40cm 離して平行
    AbSpaced,
    /// 正面 + 横向きの双指向
    Ms,
}

/// マイクの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicKind {
    Condenser,
    Ribbon,
    Dynamic,
    SmallDiaphragm,
}

/// 指向性
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polar {
    Omni,
    Cardioid,
    Figure8,
    /// 単一指向より狭く、後ろを逆の極性でわずかに拾う(物理楽器のつまみだけにある)
    Supercardioid,
}

impl Polar {
    /// つまみの選択肢から。`auto`・知らない名前は None
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "omni" => Some(Polar::Omni),
            "cardioid" => Some(Polar::Cardioid),
            "figure8" => Some(Polar::Figure8),
            "supercardioid" => Some(Polar::Supercardioid),
            _ => None,
        }
    }

    /// 指向性の係数 α(定理 8.2)
    fn alpha(self) -> f32 {
        match self {
            Polar::Omni => 0.0,
            Polar::Cardioid => 0.5,
            Polar::Figure8 => 1.0,
            // 前後の比がいちばん大きい、1 - α = (√3 - 1) / 2
            Polar::Supercardioid => 0.634,
        }
    }
}

/// 録り方の設定(つまみの値そのまま)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioMicSetup {
    pub room: RoomKind,
    pub miking: Miking,
    pub mic: MicKind,
    pub polar: Polar,
    /// 楽器の中心からマイクまで(m、0.08〜2.5)
    pub distance_m: f32,
    /// マイクの正面から見た楽器の向き(度、+ で右)
    pub angle_deg: f32,
    /// 部屋のマイクの量(0〜1)
    pub room_mic: f32,
    /// 左右の広がり(0〜2)
    pub width: f32,
    /// プリアンプの色(0〜1)
    pub preamp: f32,
    /// 原音と録った音の割合([`StudioMicStage`] では使わない)
    pub mix: f32,
}

impl Default for StudioMicSetup {
    fn default() -> Self {
        Self::from_map(&ParamMap::new())
    }
}

impl StudioMicSetup {
    /// エフェクトのつまみから読む
    pub fn from_map(map: &ParamMap) -> Self {
        let s = STUDIO_MIC_SPECS;
        let g = |name: &str| get(map, s, name);
        StudioMicSetup {
            room: match choice(map, s, "room") {
                "dead_booth" => RoomKind::DeadBooth,
                "drum_room" => RoomKind::DrumRoom,
                "dry_close" => RoomKind::DryClose,
                _ => RoomKind::WoodRoom,
            },
            miking: match choice(map, s, "miking") {
                "mono_close" => Miking::MonoClose,
                "ortf" => Miking::Ortf,
                "ab_spaced" => Miking::AbSpaced,
                "ms" => Miking::Ms,
                _ => Miking::Xy,
            },
            mic: match choice(map, s, "mic") {
                "ribbon" => MicKind::Ribbon,
                "dynamic" => MicKind::Dynamic,
                "small_diaphragm" => MicKind::SmallDiaphragm,
                _ => MicKind::Condenser,
            },
            polar: match choice(map, s, "polar") {
                "omni" => Polar::Omni,
                "figure8" => Polar::Figure8,
                _ => Polar::Cardioid,
            },
            distance_m: g("distance_m"),
            angle_deg: g("angle_deg"),
            room_mic: g("room_mic"),
            width: g("width"),
            preamp: g("preamp"),
            mix: g("mix"),
        }
    }

    /// 範囲に収める(数でない値は既定に)
    fn sane(mut self) -> Self {
        let fit = |v: f32, lo: f32, hi: f32, def: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                def
            }
        };
        self.distance_m = fit(self.distance_m, 0.08, 2.5, 0.5);
        self.angle_deg = fit(self.angle_deg, -90.0, 90.0, 0.0);
        self.room_mic = fit(self.room_mic, 0.0, 1.0, 0.0);
        self.width = fit(self.width, 0.0, 2.0, 1.0);
        self.preamp = fit(self.preamp, 0.0, 1.0, 0.0);
        self.mix = fit(self.mix, 0.0, 1.0, 1.0);
        self
    }
}

/// 楽器の中の、音が出る 1 点
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourcePoint {
    /// 楽器の中心からの位置(m)。`[マイクから見て右, マイクから離れる向き, 上]`
    pub pos: [f32; 3],
    /// 高域の指向性(0 = どの向きにも同じ、1 = 高域は正面〈マイクの側〉にだけ強く出る)
    pub directivity_hf: f32,
}

impl SourcePoint {
    /// 楽器の中心の、ふつうの向きの 1 点(エフェクトが使う)
    pub const CENTER: SourcePoint = SourcePoint {
        pos: [0.0; 3],
        directivity_hf: 0.5,
    };
}

// ============================== 部屋・マイクの表 =========================

/// 部屋の寸法と材質
struct Room {
    /// 幅・奥行き・高さ(m)
    dims: [f32; 3],
    /// 残響時間(秒)
    rt60: f32,
    /// 壁・床・天井の吸音のローパス(Hz。低いほど高い音を吸う)
    cut: [f32; 3],
    /// 壁・床・天井の、反射の強さの違い(平均の吸音に掛ける)
    surface: [f32; 3],
    /// 部屋の残りの高域の減り(Hz)
    late_cut: f32,
}

impl Room {
    fn of(kind: RoomKind) -> Room {
        match kind {
            // dry_close は反射を使わない(寸法は、つまみを動かしている間の計算のためだけ)
            RoomKind::DeadBooth | RoomKind::DryClose => Room {
                dims: [3.2, 3.8, 2.5],
                rt60: 0.18,
                cut: [2500.0, 3500.0, 2200.0],
                surface: [0.7, 0.9, 0.6],
                late_cut: 7000.0,
            },
            RoomKind::WoodRoom => Room {
                dims: [5.2, 6.5, 3.2],
                rt60: 0.38,
                cut: [6500.0, 9000.0, 5000.0],
                surface: [0.8, 0.95, 0.75],
                late_cut: 9500.0,
            },
            RoomKind::DrumRoom => Room {
                dims: [6.5, 8.0, 4.2],
                rt60: 0.48,
                cut: [8500.0, 8000.0, 7000.0],
                surface: [0.85, 0.95, 0.85],
                late_cut: 11_000.0,
            },
        }
    }

    fn volume(&self) -> f32 {
        self.dims[0] * self.dims[1] * self.dims[2]
    }

    fn area(&self) -> f32 {
        let [w, d, h] = self.dims;
        2.0 * (w * d + d * h + h * w)
    }

    /// 壁から壁までの平均の距離(m)
    fn mean_path(&self) -> f32 {
        4.0 * self.volume() / self.area()
    }

    /// 1 回の反射で残る振幅(アイリングの式で RT60 から逆算。1 以下)
    fn reflectance(&self) -> f32 {
        (-0.161 * self.volume() / (2.0 * self.area() * self.rt60)).exp()
    }

    /// 直接音と響きの大きさが等しくなる距離(m)
    fn critical_distance(&self) -> f32 {
        0.057 * (self.volume() / self.rt60).sqrt()
    }
}

/// 鏡像 1 つ分の反射(x・y・z の壁。0 = 反射しない、1 = 0 の側の壁、2 = 反対の壁、3・4 = 両方の壁で 1 回ずつ)
type Image = [u8; 3];

/// 並びは [壁 4][床][天井][2 次 10]([`reflect`] が材質ごとにまとめて通す)
const IMAGES: [Image; TAPS] = [
    [1, 0, 0],
    [2, 0, 0],
    [0, 1, 0],
    [0, 2, 0],
    [0, 0, 1],
    [0, 0, 2],
    [1, 1, 0],
    [1, 2, 0],
    [2, 1, 0],
    [2, 2, 0],
    [1, 0, 2],
    [2, 0, 2],
    [0, 1, 2],
    [0, 2, 2],
    [3, 0, 0],
    [4, 0, 0],
];

/// 鏡像の座標
fn mirror(p: f32, size: f32, wall: u8) -> f32 {
    match wall {
        1 => -p,
        2 => 2.0 * size - p,
        3 => p + 2.0 * size,
        4 => p - 2.0 * size,
        _ => p,
    }
}

/// カプセルの色(ハイパス・山・高域)と、軸から外れたときの高域の減り(真後ろで dB)
fn capsule(mic: MicKind, sr: f32) -> ([SvfCoeffs; 3], f32) {
    match mic {
        MicKind::Condenser => (
            [
                SvfCoeffs::high_pass(sr, 25.0),
                SvfCoeffs::bell(sr, 9000.0, 0.7, 2.5),
                SvfCoeffs::high_shelf(sr, 15_000.0, -1.0),
            ],
            9.0,
        ),
        MicKind::Ribbon => (
            [
                SvfCoeffs::high_pass(sr, 20.0),
                SvfCoeffs::bell(sr, 90.0, 0.7, 1.5),
                SvfCoeffs::high_shelf(sr, 8500.0, -6.0),
            ],
            3.0,
        ),
        MicKind::Dynamic => (
            [
                SvfCoeffs::high_pass(sr, 75.0),
                SvfCoeffs::bell(sr, 5500.0, 0.9, 5.0),
                SvfCoeffs::low_pass(sr, 14_000.0),
            ],
            8.0,
        ),
        MicKind::SmallDiaphragm => (
            [
                SvfCoeffs::high_pass(sr, 40.0),
                SvfCoeffs::bell(sr, 9000.0, 0.8, 1.5),
                SvfCoeffs::high_shelf(sr, 12_000.0, 0.5),
            ],
            5.0,
        ),
    }
}

/// 1 次の指向性の利得(定理 8.2)。`c` は正面からの角度の余弦
#[inline]
fn polar_gain(alpha: f32, c: f32) -> f32 {
    (1.0 - alpha) + alpha * c
}

/// 近接効果の持ち上がり(dB)。定理 8.3 の `α / (r + r₀)` を音圧の比にしたもの
fn proximity_db(alpha: f32, r: f32) -> f32 {
    20.0 * (1.0 + PROX * alpha / (r + PROX_R0)).log10()
}

/// カットオフ(Hz)の 1 次ローパスの係数 a(定理 8.1。0 以上 1 未満)
fn wall_coef(hz: f32, sr: f32) -> f32 {
    (-std::f32::consts::TAU * hz / sr).exp()
}

// ============================== 焼き込み ================================

/// 放射点 1 つの、道ごとの遅れ(サンプル)と大きさ
#[derive(Clone, Copy, Debug, PartialEq)]
struct Paths {
    delay: [f32; PATHS],
    gain: [f32; PATHS],
}

const ZERO_PATHS: Paths = Paths {
    delay: [0.0; PATHS],
    gain: [0.0; PATHS],
};

/// 放射点によらない値。つまみが動いたら、道の遅れ・大きさと一緒になめらかに動かす
#[derive(Clone, Copy, Debug, PartialEq)]
struct Common {
    /// 吸音(壁・床・天井・2 次)
    wall: [f32; 4],
    /// 部屋の残り: 線の長さ・1 周で残る割合・高域の減り・入るまでの遅れ
    late_len: [f32; LATE],
    late_fb: [f32; LATE],
    late_damp: f32,
    late_pre: f32,
    /// 部屋の残りの大きさ(マイク 1 本目・2 本目・部屋のマイク)と、2 本目が 1 本目と同じになる割合
    late_gain: [f32; 3],
    late_same: f32,
    /// プリアンプの効き
    drive: f32,
    width: f32,
    mix: f32,
}

const COMMON_LEN: usize = 4 + 2 * LATE + 2 + 3 + 1 + 3;

impl Common {
    fn to_array(self) -> [f32; COMMON_LEN] {
        let mut a = [0.0; COMMON_LEN];
        let parts: [&[f32]; 6] = [
            &self.wall,
            &self.late_len,
            &self.late_fb,
            &[self.late_damp, self.late_pre],
            &self.late_gain,
            &[self.late_same, self.drive, self.width, self.mix],
        ];
        for (d, s) in a.iter_mut().zip(parts.into_iter().flatten()) {
            *d = *s;
        }
        a
    }

    #[inline]
    fn from_array(a: &[f32; COMMON_LEN]) -> Self {
        let mut c = Common {
            wall: [a[0], a[1], a[2], a[3]],
            late_len: [0.0; LATE],
            late_fb: [0.0; LATE],
            late_damp: a[4 + 2 * LATE],
            late_pre: a[5 + 2 * LATE],
            late_gain: [a[6 + 2 * LATE], a[7 + 2 * LATE], a[8 + 2 * LATE]],
            late_same: a[9 + 2 * LATE],
            drive: a[10 + 2 * LATE],
            width: a[11 + 2 * LATE],
            mix: a[12 + 2 * LATE],
        };
        c.late_len.copy_from_slice(&a[4..4 + LATE]);
        c.late_fb.copy_from_slice(&a[4 + LATE..4 + 2 * LATE]);
        c
    }
}

/// 焼き込み済みの値(`N` = 放射点の数)
#[derive(Clone, Copy, Debug, PartialEq)]
struct Baked<const N: usize> {
    setup: StudioMicSetup,
    points: [SourcePoint; N],
    /// 使う放射点の数
    used: u32,
    sample_rate: f32,
    paths: [Paths; N],
    common: Common,
    /// 直接音の [近接効果, 高域の減り](放射点 × マイク)
    direct: [[[SvfCoeffs; 2]; 2]; N],
    capsule: [SvfCoeffs; 3],
    /// 係数を目標へ寄せる 1 サンプルあたりの割合・動かし終えるまでのサンプル数・直流を取る係数
    smooth: f32,
    glide: u32,
    dc: f32,
}

/// 焼き込み済みのエフェクト
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioMicParams(Baked<1>);

impl StudioMicParams {
    pub fn from_map(map: &ParamMap, sample_rate: f32) -> Self {
        Self::new(StudioMicSetup::from_map(map), sample_rate)
    }

    pub fn new(setup: StudioMicSetup, sample_rate: f32) -> Self {
        StudioMicParams(Baked::new(setup, [SourcePoint::CENTER], 1, sample_rate))
    }

    /// 要るバッファの長さ(サンプル)
    pub fn buf_len(&self) -> usize {
        self.0.buf_len()
    }

    /// オートメーション: 連続のつまみを上書き(確保しない)
    pub fn set_continuous(&mut self, name: &str, v: f32, sample_rate: f32) -> bool {
        let mut s = self.0.setup;
        match name {
            "distance_m" => s.distance_m = v,
            "angle_deg" => s.angle_deg = v,
            "room_mic" => s.room_mic = v,
            "width" => s.width = v,
            "preamp" => s.preamp = v,
            "mix" => s.mix = v,
            _ => return false,
        }
        *self = Self::new(s, sample_rate);
        true
    }
}

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: V3) -> f32 {
    dot(a, a).sqrt()
}

/// 1 本のマイク
#[derive(Clone, Copy)]
struct Capsule {
    pos: V3,
    axis: V3,
    alpha: f32,
}

impl Capsule {
    /// `from` の音源の、距離と正面からの角度の余弦
    fn sees(&self, from: V3) -> (f32, f32) {
        let v = sub(from, self.pos);
        let d = norm(v).max(0.05);
        (d, (dot(v, self.axis) / d).clamp(-1.0, 1.0))
    }
}

/// 2 本のマイク。部屋の座標は x = 右、y = 奥(楽器の側)、z = 上
fn rig(s: &StudioMicSetup, center: V3) -> [Capsule; 2] {
    let alpha = s.polar.alpha();
    let turn = s.angle_deg.to_radians();
    // 正面から時計回りに `a` ラジアンの向き
    let dir = |a: f32| [a.sin(), a.cos(), 0.0];
    // 楽器が右に見えるように、全体を左へ回す
    let make = |side: f32, open_deg: f32| {
        let right = dir(std::f32::consts::FRAC_PI_2 - turn);
        Capsule {
            pos: [
                center[0] + right[0] * side,
                center[1] + right[1] * side,
                center[2],
            ],
            axis: dir(open_deg.to_radians() - turn),
            alpha,
        }
    };
    match s.miking {
        Miking::MonoClose => [make(0.0, 0.0); 2],
        Miking::Xy => [make(0.0, -45.0), make(0.0, 45.0)],
        Miking::Ortf => [make(-0.085, -55.0), make(0.085, 55.0)],
        Miking::AbSpaced => [make(-0.2, 0.0), make(0.2, 0.0)],
        // 2 本目は左を向いた双指向
        Miking::Ms => [
            make(0.0, 0.0),
            Capsule {
                alpha: 1.0,
                ..make(0.0, -90.0)
            },
        ],
    }
}

/// 拡散した響き(あらゆる向きから来る音)を 2 本のマイクで拾ったときの、互いの似方(0 = 別々、1 = 同じ)
fn diffuse_coherence(s: &StudioMicSetup, mics: &[Capsule; 2]) -> f32 {
    let (a, b) = (mics[0].alpha, mics[1].alpha);
    let cross = (1.0 - a) * (1.0 - b) + a * b * dot(mics[0].axis, mics[1].axis) / 3.0;
    let own = (diffuse_power(a) * diffuse_power(b)).sqrt();
    let spaced = match s.miking {
        // 離すほど、低い音のほかは別々に聞こえる
        Miking::Ortf => 0.35,
        Miking::AbSpaced => 0.1,
        _ => 1.0,
    };
    (cross / own * spaced).clamp(-1.0, 1.0)
}

/// あらゆる向きから来る音を拾うエネルギー(無指向を 1 とする)
fn diffuse_power(alpha: f32) -> f32 {
    (1.0 - alpha) * (1.0 - alpha) + alpha * alpha / 3.0
}

impl<const N: usize> Baked<N> {
    /// `used` = 使う放射点の数(残りは鳴らない)
    fn new(setup: StudioMicSetup, points: [SourcePoint; N], used: usize, sample_rate: f32) -> Self {
        let s = setup.sane();
        let sr = sample_rate.clamp(8000.0, 384_000.0);
        let room = Room::of(s.room);
        let room_on = s.room != RoomKind::DryClose;
        let [w, d, h] = room.dims;
        // 楽器は奥の壁から BACK、左右はわずかに外す(左右の壁からの反射がそろわないように)
        let origin = [0.43 * w, d - BACK, HEIGHT];
        let mics = rig(&s, [origin[0], origin[1] - s.distance_m, HEIGHT]);
        let far_y = (origin[1] - s.distance_m - ROOM_BACK).max(0.3);
        let room_mics = [-ROOM_HALF, ROOM_HALF].map(|x| Capsule {
            pos: [origin[0] + x, far_y, HEIGHT + 0.4],
            axis: [0.0, 1.0, 0.0],
            alpha: 0.0,
        });
        // 楽器の中心が正面にあるとき、直接音が元の大きさになるように(実際の録音で入力を合わせるのと同じ)
        let trim = {
            let front = rig(
                &StudioMicSetup {
                    angle_deg: 0.0,
                    ..s
                },
                [origin[0], origin[1] - s.distance_m, HEIGHT],
            );
            let (r, c) = front[0].sees(origin);
            let g = polar_gain(front[0].alpha, c) * s.distance_m / r;
            1.0 / g.abs().max(0.25)
        };
        let room_r = norm(sub(origin, room_mics[0].pos));
        let dc_room = room.critical_distance();
        // 部屋のマイクは、響きも含めた大きさをつまみでそろえる
        let room_trim = if room_on {
            s.room_mic / (1.0 + (room_r / dc_room).powi(2)).sqrt()
        } else {
            0.0
        };
        let place = |p: &SourcePoint| -> V3 {
            let mut at = [0.0; 3];
            for (k, a) in at.iter_mut().enumerate() {
                *a = (origin[k] + p.pos[k]).clamp(0.05, room.dims[k] - 0.05);
            }
            at
        };
        let real = |v: f32| if v.is_finite() { v } else { 0.0 };
        let points = points.map(|p| SourcePoint {
            pos: p.pos.map(real),
            directivity_hf: real(p.directivity_hf).clamp(0.0, 1.0),
        });
        let used = used.min(N);
        // いちばん早く届く直接音を時刻 0 に
        let mut nearest = f32::MAX;
        for p in &points[..used] {
            for m in &mics {
                nearest = nearest.min(m.sees(place(p)).0);
            }
        }
        let per_m = sr / SOUND;
        let max_delay = (Self::line_len(sr) - CHUNK - 4) as f32;
        let delay_of = |dist: f32| ((dist - nearest) * per_m).clamp(0.0, max_delay);
        let refl = room.reflectance();
        // 鏡像は、壁の凹凸で散る分だけ弱い(散った分は部屋の残りが持つ)
        let bounce = |img: &Image| {
            let mut g = 1.0;
            let mut n = 0;
            for (axis, wall) in img.iter().enumerate() {
                let count = match wall {
                    0 => 0,
                    1 | 2 => 1,
                    _ => 2,
                };
                let surface = match (axis, wall) {
                    (2, 1) => room.surface[1],
                    (2, _) => room.surface[2],
                    _ => room.surface[0],
                };
                for _ in 0..count {
                    g *= refl * surface;
                }
                n += count;
            }
            debug_assert!(n > 0 && g <= 1.0);
            g
        };
        let (caps, off_db) = capsule(s.mic, sr);
        let mut paths = [ZERO_PATHS; N];
        let mut direct = [[[SvfCoeffs::identity(); 2]; 2]; N];
        for (k, p) in points[..used].iter().enumerate() {
            let src = place(p);
            let out = &mut paths[k];
            for (ch, m) in mics.iter().enumerate() {
                let (r, c) = m.sees(src);
                out.delay[ch] = delay_of(r);
                out.gain[ch] = trim * polar_gain(m.alpha, c) * (s.distance_m / r).min(4.0);
                // 音源の正面(マイクの側)からの角度の余弦
                let front = ((src[1] - m.pos[1]) / r).clamp(-1.0, 1.0);
                let side_mic = s.miking == Miking::Ms && ch == 1;
                let off = if side_mic { 2.0 } else { off_db };
                let db = -off * 0.5 * (1.0 - c) * (0.5 + m.alpha.min(0.5))
                    - 0.2 * r
                    - 8.0 * p.directivity_hf * 0.5 * (1.0 - front);
                direct[k][ch] = [
                    SvfCoeffs::low_shelf(sr, 180.0, proximity_db(m.alpha * c.abs(), r)),
                    SvfCoeffs::high_shelf(sr, 6500.0, db),
                ];
            }
            if !room_on {
                continue;
            }
            let image_at = |img: &Image| {
                [
                    mirror(src[0], w, img[0]),
                    mirror(src[1], d, img[1]),
                    mirror(src[2], h, img[2]),
                ]
            };
            // 楽器の後ろや横へ出た音は、高域の指向性の分だけ弱い
            let leaves = |img: &Image| {
                let back = if img[1] == 2 { 1.0 } else { 0.5 };
                1.0 - 0.3 * p.directivity_hf * back
            };
            for (t, img) in IMAGES.iter().enumerate() {
                let at = image_at(img);
                let g = bounce(img) * leaves(img);
                for (ch, m) in mics.iter().enumerate() {
                    let (r, c) = m.sees(at);
                    let i = 2 + ch * TAPS + t;
                    out.delay[i] = delay_of(r);
                    out.gain[i] = trim * polar_gain(m.alpha, c) * g * (s.distance_m / r).min(1.0);
                }
            }
            for (ch, m) in room_mics.iter().enumerate() {
                for t in 0..ROOM_TAPS {
                    let (at, g) = match t.checked_sub(1) {
                        None => (src, 1.0),
                        Some(t) => (
                            image_at(&IMAGES[t]),
                            bounce(&IMAGES[t]) * leaves(&IMAGES[t]),
                        ),
                    };
                    let (r, _) = m.sees(at);
                    let i = 2 + 2 * TAPS + ch * ROOM_TAPS + t;
                    out.delay[i] = delay_of(r);
                    out.gain[i] = room_trim * g * (room_r / r).min(2.0);
                }
            }
        }
        Baked {
            setup: s,
            points,
            used: used as u32,
            sample_rate: sr,
            paths,
            common: Self::common(&s, &room, &mics, room_on, trim, room_trim, room_r, sr),
            direct,
            capsule: caps,
            smooth: smooth_coef(sr),
            glide: (GLIDE_SECS * sr) as u32,
            dc: 1.0 - std::f32::consts::TAU * DC_HZ / sr,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn common(
        s: &StudioMicSetup,
        room: &Room,
        mics: &[Capsule; 2],
        room_on: bool,
        trim: f32,
        room_trim: f32,
        room_r: f32,
        sr: f32,
    ) -> Common {
        // 線の長さは、平均の壁の間隔のまわりに散らす(鳴りがそろわないように奇数のサンプルに)
        const SPREAD: [f32; LATE] = [0.71, 0.83, 0.97, 1.09, 1.21, 1.37, 1.53, 1.69];
        let mean = room.mean_path() / SOUND * sr;
        let top = (Self::late_line_len(sr) - 3) as f32;
        let late_len = SPREAD.map(|k| {
            let n = (k * mean).round().clamp(3.0, top) as usize;
            (n - 1 + n % 2) as f32
        });
        // 1 周で残る割合: RT60 で -60dB
        let late_fb = late_len.map(|n| 10.0_f32.powf(-3.0 * n / (room.rt60 * sr)));
        let pre_secs = 1.5 * room.mean_path() / SOUND;
        // 線に入れた単位の音が、出口で持つエネルギー
        let g2 = late_fb.iter().map(|g| g * g).sum::<f32>() / LATE as f32;
        let unit = (g2 / (1.0 - g2)).sqrt();
        // 響きの大きさは、直接音に対して (距離 / 臨界距離)。鏡像が受け持つ頭の分は引く
        let rest = 10.0_f32.powf(-3.0 * pre_secs / room.rt60) / unit;
        let dc = room.critical_distance();
        let on = if room_on { 1.0 } else { 0.0 };
        let main =
            mics.map(|m| on * trim * diffuse_power(m.alpha).sqrt() * (s.distance_m / dc) * rest);
        let cut = |hz: f32| wall_coef(hz.min(0.45 * sr), sr);
        Common {
            wall: [
                cut(room.cut[0]),
                cut(room.cut[1]),
                cut(room.cut[2]),
                cut(0.5 * (room.cut[0] + room.cut[2])),
            ],
            late_len,
            late_fb,
            late_damp: cut(room.late_cut),
            late_pre: (pre_secs * sr).round(),
            late_gain: [main[0], main[1], on * room_trim * (room_r / dc) * rest],
            late_same: diffuse_coherence(s, mics),
            drive: 0.5 * s.preamp,
            width: s.width,
            mix: s.mix,
        }
    }

    /// 入力の遅延線 1 本の長さ(2 のべき乗。48kHz で 4096 = 85ms)
    fn line_len(sr: f32) -> usize {
        ((MAX_DELAY_SECS * sr) as usize + CHUNK).next_power_of_two()
    }

    /// 部屋の残りの線 1 本の長さ(2 のべき乗。48kHz で 1024)
    fn late_line_len(sr: f32) -> usize {
        ((MAX_LATE_SECS * sr) as usize).next_power_of_two()
    }

    fn buf_len(&self) -> usize {
        N * Self::line_len(self.sample_rate) + LATE * Self::late_line_len(self.sample_rate)
    }

    fn room_on(&self) -> bool {
        self.setup.room != RoomKind::DryClose
    }
}

// ============================== 処理 ====================================

/// 小数の遅れの読み出し(直線。反射用)。`at` はいま書いた位置(遅れ 0)
#[inline(always)]
fn read(line: &[f32], at: usize, delay: f32) -> f32 {
    let mask = line.len() - 1;
    let i = delay as usize;
    let t = delay - i as f32;
    let a = line[at.wrapping_sub(i) & mask];
    let b = line[at.wrapping_sub(i + 1) & mask];
    a + (b - a) * t
}

/// 小数の遅れの読み出し(直接音用。高い音まで平らに)。遅れ 1 未満は、まだ来ていない音が要らないように
/// 後ろの 3 点の 2 次、それより長ければ前後 4 点の 3 次(Hermite)
#[inline(always)]
fn read_fine(line: &[f32], at: usize, delay: f32) -> f32 {
    let mask = line.len() - 1;
    let i = delay as usize;
    let t = delay - i as f32;
    let y = |k: usize| line[at.wrapping_sub(k) & mask];
    if t == 0.0 {
        return y(i);
    }
    if i == 0 {
        return y(0) * (0.5 * (1.0 - t) * (2.0 - t)) + y(1) * (t * (2.0 - t))
            - y(2) * (0.5 * t * (1.0 - t));
    }
    let (y0, y1, y2, y3) = (y(i - 1), y(i), y(i + 1), y(i + 2));
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

/// 壁の吸音(定理 8.1)
#[inline(always)]
fn absorb(y: &mut f32, a: f32, x: f32) -> f32 {
    *y = (1.0 - a) * x + a * *y;
    *y
}

/// プリアンプの曲線のずれ(ドライブに対する割合)。偶数次の倍音を作る
const BIAS: f32 = 0.08;

/// プリアンプの飽和。`sat(v) = v / (1 + |v|)` と `b = BIAS·d` で `(sat(d·x + b) - sat(b)) / (d·sat'(b))`
/// (定理 8.5。小さい音は元の大きさ、大きさの上限は `2(1 + b)² / d`)を、`d = 0` でも割れない形に整理したもの。
/// `d = 0` では `x` そのもの
#[inline(always)]
fn preamp(d: f32, x: f32) -> f32 {
    let b = BIAS * d;
    let u = d * x + b;
    if u >= 0.0 {
        x * (1.0 + b) / (1.0 + u)
    } else {
        (x + 2.0 * BIAS * u) * (1.0 + b) / (1.0 - u)
    }
}

/// 部屋の残りを取り出す符号(互いに直交する 4 組: マイク 1 本目・2 本目・部屋の左右)
const TAKE: [[f32; LATE]; 4] = [
    [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0],
    [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0],
    [1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0],
];
/// 入れる符号(大きさは 1/√8)
const GIVE: [f32; LATE] = [
    0.353_553_4,
    0.353_553_4,
    -0.353_553_4,
    0.353_553_4,
    -0.353_553_4,
    -0.353_553_4,
    0.353_553_4,
    0.353_553_4,
];

/// いま使っている値と、つまみが動いたときの目標までの差
#[derive(Clone, Debug)]
struct Glide<const N: usize> {
    /// 最後に見た設定(変わったら動かし始める)
    seen: Option<(StudioMicSetup, [SourcePoint; N], u32, f32)>,
    now: ([Paths; N], [f32; COMMON_LEN]),
    diff: ([Paths; N], [f32; COMMON_LEN]),
    /// `now.1` を名前で引ける形にしたもの(毎サンプル使う)
    common: Common,
    /// 残りのサンプル数(0 = 目標に着いた)
    left: u32,
}

/// 状態(遅延線は呼ぶ側が持つ)
#[derive(Clone, Debug)]
struct State<const N: usize> {
    at: usize,
    glide: Glide<N>,
    direct: [[[SvfState; 2]; 2]; N],
    capsule: [[SvfState; 3]; 2],
    /// 吸音の状態(マイク × [壁・床・天井・2 次・2 次の 2 段目])と、部屋のマイク
    walls: [[f32; 5]; 2],
    room_walls: [f32; 2],
    late_lp: [f32; LATE],
    /// 直流を取るハイパス(前の入力・前の出力)
    dc: [[f32; 2]; 2],
}

impl<const N: usize> Default for State<N> {
    fn default() -> Self {
        State {
            at: 0,
            glide: Glide {
                seen: None,
                now: ([ZERO_PATHS; N], [0.0; COMMON_LEN]),
                diff: ([ZERO_PATHS; N], [0.0; COMMON_LEN]),
                common: Common::from_array(&[0.0; COMMON_LEN]),
                left: 0,
            },
            direct: [[[SvfState::default(); 2]; 2]; N],
            capsule: [[SvfState::default(); 3]; 2],
            walls: [[0.0; 5]; 2],
            room_walls: [0.0; 2],
            late_lp: [0.0; LATE],
            dc: [[0.0; 2]; 2],
        }
    }
}

fn each_value<const N: usize>(
    now: &mut ([Paths; N], [f32; COMMON_LEN]),
    diff: &mut ([Paths; N], [f32; COMMON_LEN]),
    goal: (&[Paths; N], &[f32; COMMON_LEN]),
    f: impl Fn(&mut f32, &mut f32, f32),
) {
    for ((n, d), g) in now.0.iter_mut().zip(&mut diff.0).zip(goal.0) {
        for ((n, d), g) in n.delay.iter_mut().zip(&mut d.delay).zip(&g.delay) {
            f(n, d, *g);
        }
        for ((n, d), g) in n.gain.iter_mut().zip(&mut d.gain).zip(&g.gain) {
            f(n, d, *g);
        }
    }
    for ((n, d), g) in now.1.iter_mut().zip(&mut diff.1).zip(goal.1) {
        f(n, d, *g);
    }
}

impl<const N: usize> Glide<N> {
    /// 設定が変わっていれば、今の値から新しい目標へ動かし始める(最初は目標にそろえる)
    fn follow(&mut self, p: &Baked<N>) {
        let key = (p.setup, p.points, p.used, p.sample_rate);
        if self.seen == Some(key) {
            return;
        }
        let goal = p.common.to_array();
        if self.seen.is_some() {
            each_value(
                &mut self.now,
                &mut self.diff,
                (&p.paths, &goal),
                |n, d, g| *d = g - *n,
            );
            self.left = p.glide.max(1);
        } else {
            self.now = (p.paths, goal);
            self.common = p.common;
            self.left = 0;
        }
        self.seen = Some(key);
    }

    /// 1 サンプル進める。ちょうど目標に着いたら true
    fn step(&mut self, p: &Baked<N>) -> bool {
        self.left -= 1;
        let goal = p.common.to_array();
        if self.left == 0 {
            self.now = (p.paths, goal);
            self.common = p.common;
            return true;
        }
        let rest = self.left as f32 / p.glide.max(1) as f32;
        each_value(
            &mut self.now,
            &mut self.diff,
            (&p.paths, &goal),
            |n, d, g| *n = g - *d * rest,
        );
        self.common = Common::from_array(&self.now.1);
        false
    }
}

/// 遅れ `delay` の音を `gain` 倍して、区間に足す(反射用の直線の補間)。`at` は区間の頭を書いた位置
#[inline(always)]
fn add_path(line: &[f32], at: usize, delay: f32, gain: f32, out: &mut [f32]) {
    if gain == 0.0 {
        return;
    }
    let i = delay as usize;
    let t = delay - i as f32;
    let start = at.wrapping_sub(i + 1) & (line.len() - 1);
    if let Some(seg) = line.get(start..start + out.len() + 1) {
        // 折り返さない所は、まとめて計算できる形で([`read`] と同じ式)
        for (o, w) in out.iter_mut().zip(seg.windows(2)) {
            *o += (w[1] + (w[0] - w[1]) * t) * gain;
        }
    } else {
        for (k, o) in out.iter_mut().enumerate() {
            *o += read(line, at.wrapping_add(k), delay) * gain;
        }
    }
}

/// 2 本のマイクの音に、`K` 段のフィルタを順に通す(`mics` = 1 なら 1 本目だけ)。
/// 係数が落ち着いていれば左右同時に計算する(結果は 1 サンプルずつと同じ)
#[inline(always)]
fn filter<const K: usize>(
    st: &mut [[SvfState; K]; 2],
    co: &[[SvfCoeffs; K]; 2],
    smooth: f32,
    mics: usize,
    v: &mut [Chunk; 2],
    n: usize,
) {
    if n > 1 && mics == 2 {
        let settled = st
            .iter()
            .flatten()
            .zip(co.iter().flatten())
            .all(|(s, c)| s.settled_at(c));
        if settled {
            let [a, b] = st;
            let mut chain: [SvfLanes<2>; K] =
                std::array::from_fn(|k| SvfLanes::load([&a[k], &b[k]]));
            let [l, r] = v;
            run_svf_chain(&mut chain, &mut l[..n], &mut r[..n]);
            for (k, lanes) in chain.iter().enumerate() {
                lanes.store([&mut a[k], &mut b[k]]);
            }
            return;
        }
    } else if n > 1 && mics == 1 {
        let settled = st[0].iter().zip(&co[0]).all(|(s, c)| s.settled_at(c));
        if settled {
            for x in &mut v[0][..n] {
                let mut y = *x;
                for s in &mut st[0] {
                    y = s.step_settled(y);
                }
                *x = y;
            }
            return;
        }
    }
    for ((v, st), co) in v.iter_mut().zip(st).zip(co).take(mics) {
        for x in &mut v[..n] {
            for (s, c) in st.iter_mut().zip(co) {
                *x = s.process(c, smooth, *x);
            }
        }
    }
}

impl<const N: usize> State<N> {
    /// 部屋の響きの残りを消す(響きの無い設定に着いたとき。次に響きを足したときに古い音が出ないように)
    fn clear_room(&mut self, late: &mut [f32]) {
        late.fill(0.0);
        self.late_lp = [0.0; LATE];
        self.walls = [[0.0; 5]; 2];
        self.room_walls = [0.0; 2];
    }

    /// 区間を録る。`x` は放射点ごとの音、`side` は元の左右の差(エフェクトのとき)、`l` / `r` は原音で、
    /// 録った音に置き換える。長さは [`Self::chunk_len`] まで
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn chunk(
        &mut self,
        p: &Baked<N>,
        lines: &mut [f32],
        late: &mut [f32],
        x: &[Chunk; N],
        side: &Chunk,
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let n = l.len().min(CHUNK);
        let len = lines.len() / N;
        if self.glide.left > 0 && self.glide.step(p) {
            // 使わなくなった所の古い音を消す(次に使うときに出ないように)
            if !p.room_on() {
                self.clear_room(late);
            }
            lines[p.used as usize * len..].fill(0.0);
        }
        let gliding = self.glide.left > 0;
        let paths = &self.glide.now.0;
        let c = self.glide.common;
        // 響きの無い設定に落ち着いている間は、反射を計算しない
        let room = p.room_on() || gliding;
        let mono = p.setup.miking == Miking::MonoClose;
        let ms = p.setup.miking == Miking::Ms;
        let mics = if mono { 1 } else { 2 };
        let at = self.at;
        let sources = if gliding { N } else { p.used as usize };
        let mut mic = [[0.0; CHUNK]; 2];
        // マイクごとの、壁・床・天井・2 次の反射(定理 8.1 のタップの集まり)
        let mut bounced = [[[0.0; CHUNK]; 4]; 2];
        // 部屋のマイクの直接音と反射
        let mut far = [[[0.0; CHUNK]; 2]; 2];
        let mut late_in = [0.0; CHUNK];
        for (s, line) in lines.chunks_exact_mut(len).take(sources).enumerate() {
            for (k, x) in x[s][..n].iter().enumerate() {
                line[at.wrapping_add(k) & (len - 1)] = *x;
            }
            let (delay, gain) = (&paths[s].delay, &paths[s].gain);
            let mut v = [[0.0; CHUNK]; 2];
            for (ch, v) in v.iter_mut().enumerate().take(mics) {
                // 元の左右の差は、最初の放射点と一緒にカプセルへ
                let side_gain = match (mono, ms, ch) {
                    _ if s > 0 => 0.0,
                    (true, ..) | (_, true, 0) => 0.0,
                    (_, true, _) | (_, _, 0) => 1.0,
                    _ => -1.0,
                };
                for (k, (v, side)) in v[..n].iter_mut().zip(side).enumerate() {
                    *v = read_fine(line, at.wrapping_add(k), delay[ch]) * gain[ch]
                        + side_gain * side;
                }
            }
            filter(&mut self.direct[s], &p.direct[s], p.smooth, mics, &mut v, n);
            for (mic, v) in mic.iter_mut().zip(&v).take(mics) {
                for (m, v) in mic[..n].iter_mut().zip(v) {
                    *m += v;
                }
            }
            if room {
                for (ch, out) in bounced.iter_mut().enumerate().take(mics) {
                    for t in 0..TAPS {
                        let i = 2 + ch * TAPS + t;
                        let group = t.saturating_sub(3).min(3);
                        add_path(line, at, delay[i], gain[i], &mut out[group][..n]);
                    }
                }
                for (ch, far) in far.iter_mut().enumerate() {
                    for t in 0..ROOM_TAPS {
                        let i = 2 + 2 * TAPS + ch * ROOM_TAPS + t;
                        add_path(line, at, delay[i], gain[i], &mut far[t.min(1)][..n]);
                    }
                }
                add_path(line, at, c.late_pre, 1.0, &mut late_in[..n]);
            }
        }
        let mut room_out = [[0.0; CHUNK]; 2];
        let room_mic_on = gliding || c.late_gain[2] != 0.0;
        if room {
            let other = (1.0 - c.late_same * c.late_same).max(0.0).sqrt();
            for (ch, mic) in mic.iter_mut().enumerate().take(mics) {
                let w = &mut self.walls[ch];
                let b = &bounced[ch];
                for k in 0..n {
                    // 2 次の反射は 2 枚の壁を通る
                    let once = absorb(&mut w[3], c.wall[3], b[3][k]);
                    mic[k] += absorb(&mut w[0], c.wall[0], b[0][k])
                        + absorb(&mut w[1], c.wall[1], b[1][k])
                        + absorb(&mut w[2], c.wall[2], b[2][k])
                        + absorb(&mut w[4], c.wall[3], once);
                }
            }
            if !gliding {
                let late_len_i = c.late_len.map(|d| d as usize);
                for k in 0..n {
                    let take = self.late_int(&c, late, at.wrapping_add(k), late_in[k], &late_len_i);
                    mic[0][k] += c.late_gain[0] * take[0];
                    if !mono {
                        mic[1][k] += c.late_gain[1] * (c.late_same * take[0] + other * take[1]);
                    }
                    if room_mic_on {
                        for (ch, out) in room_out.iter_mut().enumerate() {
                            out[k] = far[ch][0][k]
                                + absorb(&mut self.room_walls[ch], c.wall[0], far[ch][1][k])
                                + c.late_gain[2] * take[2 + ch];
                        }
                    }
                }
            } else {
                for k in 0..n {
                    let take = self.late(&c, late, at.wrapping_add(k), late_in[k]);
                    mic[0][k] += c.late_gain[0] * take[0];
                    if !mono {
                        mic[1][k] += c.late_gain[1] * (c.late_same * take[0] + other * take[1]);
                    }
                    for (ch, out) in room_out.iter_mut().enumerate() {
                        out[k] = far[ch][0][k]
                            + absorb(&mut self.room_walls[ch], c.wall[0], far[ch][1][k])
                            + c.late_gain[2] * take[2 + ch];
                    }
                }
            }
        }
        let capsule = [p.capsule; 2];
        filter(&mut self.capsule, &capsule, p.smooth, mics, &mut mic, n);
        for (mic, [px, py]) in mic.iter_mut().zip(&mut self.dc).take(mics) {
            for m in &mut mic[..n] {
                let v = preamp(c.drive, *m);
                *py = v - *px + p.dc * *py;
                *px = v;
                *m = *py;
            }
        }
        self.at = at.wrapping_add(n);
        for (k, (l, r)) in l.iter_mut().zip(r).enumerate().take(n) {
            // 真ん中と左右の差(定理 8.4)
            let (a, b) = (mic[0][k], mic[1][k]);
            let (m, s) = if ms {
                (a, b)
            } else if mono {
                (a, 0.0)
            } else {
                (0.5 * (a + b), 0.5 * (a - b))
            };
            let m = m + 0.5 * (room_out[0][k] + room_out[1][k]);
            let s = c.width * (s + 0.5 * (room_out[0][k] - room_out[1][k]));
            *l += (m + s - *l) * c.mix;
            *r += (m - s - *r) * c.mix;
        }
    }

    /// 次にまとめて計算できる長さ(つまみが動いている間は 1 サンプルずつ)
    fn chunk_len(&self) -> usize {
        if self.glide.left > 0 {
            1
        } else {
            CHUNK
        }
    }

    /// 部屋の残り(整数遅延の高速経路: 定常時)
    #[inline(always)]
    fn late_int(
        &mut self,
        c: &Common,
        late: &mut [f32],
        at: usize,
        x: f32,
        d_int: &[usize; LATE],
    ) -> [f32; 4] {
        let len = late.len() / LATE;
        let mask = len - 1;
        let at = at & mask;
        let damp = c.late_damp;
        let one_m_damp = 1.0 - damp;
        let mut v = [0.0f32; LATE];
        let mut sum = 0.0;
        for (k, line) in late.chunks_exact(len).enumerate() {
            let y = line[at.wrapping_sub(d_int[k]) & mask];
            let lp = one_m_damp * y + damp * self.late_lp[k];
            self.late_lp[k] = lp;
            let vk = lp * c.late_fb[k];
            v[k] = vk;
            sum += vk;
        }
        let mean = sum * (2.0 / LATE as f32);
        for (k, line) in late.chunks_exact_mut(len).enumerate() {
            line[at] = x * GIVE[k] + v[k] - mean;
        }
        [
            v[0] - v[1] + v[2] - v[3] + v[4] - v[5] + v[6] - v[7],
            v[0] + v[1] - v[2] - v[3] + v[4] + v[5] - v[6] - v[7],
            v[0] - v[1] - v[2] + v[3] + v[4] - v[5] - v[6] + v[7],
            v[0] + v[1] + v[2] + v[3] - v[4] - v[5] - v[6] - v[7],
        ]
    }

    /// 部屋の残り: 8 本の線を、エネルギーを変えない混ぜ方(ハウスホルダー)でつなぎ、1 周ごとに減らす
    #[inline(always)]
    fn late(&mut self, c: &Common, late: &mut [f32], at: usize, x: f32) -> [f32; 4] {
        let len = late.len() / LATE;
        let at = at & (len - 1);
        let mut v = [0.0f32; LATE];
        let mut sum = 0.0;
        for (k, line) in late.chunks_exact(len).enumerate() {
            let y = read(line, at, c.late_len[k]);
            v[k] = absorb(&mut self.late_lp[k], c.late_damp, y) * c.late_fb[k];
            sum += v[k];
        }
        let mean = sum * (2.0 / LATE as f32);
        for (k, line) in late.chunks_exact_mut(len).enumerate() {
            line[at] = x * GIVE[k] + v[k] - mean;
        }
        TAKE.map(|signs| signs.iter().zip(&v).map(|(s, v)| s * v).sum())
    }

    /// ブロック末尾の非正規化数フラッシュ
    fn flush_denorm(&mut self) {
        for ch in &mut self.walls {
            for v in ch.iter_mut() {
                if v.abs() < 1e-24 {
                    *v = 0.0;
                }
            }
        }
        for v in &mut self.room_walls {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
        for v in &mut self.late_lp {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
        for pair in &mut self.dc {
            for v in pair.iter_mut() {
                if v.abs() < 1e-24 {
                    *v = 0.0;
                }
            }
        }
        for src in &mut self.direct {
            for ch in src.iter_mut() {
                for s in ch.iter_mut() {
                    s.flush_denorm();
                }
            }
        }
        for ch in &mut self.capsule {
            for s in ch.iter_mut() {
                s.flush_denorm();
            }
        }
    }
}

/// 壊れた値を 0 に、大きすぎる値を上限に
#[inline(always)]
fn clean(x: f32) -> f32 {
    if x.is_nan() {
        0.0
    } else {
        x.clamp(-INPUT_LIMIT, INPUT_LIMIT)
    }
}

/// エフェクトの状態(遅延線は呼ぶ側が持つ。長さは [`StudioMicParams::buf_len`])
#[derive(Clone, Debug, Default)]
pub struct StudioMicState(State<1>);

impl StudioMicState {
    pub fn process(&mut self, p: &StudioMicParams, buf: &mut [f32], l: f32, r: f32) -> (f32, f32) {
        let (mut l, mut r) = ([l], [r]);
        self.process_block(p, buf, &mut l, &mut r);
        (l[0], r[0])
    }

    /// 区間をまとめて処理する([`Self::process`] を 1 つずつ呼ぶのと同じ結果)。`buf` が足りなければ素通し
    pub fn process_block(
        &mut self,
        p: &StudioMicParams,
        buf: &mut [f32],
        l: &mut [f32],
        r: &mut [f32],
    ) {
        let p = &p.0;
        if l.is_empty() {
            return;
        }
        let Some(buf) = buf.get_mut(..p.buf_len()) else {
            return;
        };
        let (lines, late) = buf.split_at_mut(Baked::<1>::line_len(p.sample_rate));
        self.0.glide.follow(p);
        let total = l.len().min(r.len());
        let mut i = 0;
        while i < total {
            let n = self.0.chunk_len().min(total - i);
            let (l, r) = (&mut l[i..i + n], &mut r[i..i + n]);
            let (mut mid, mut side) = ([[0.0; CHUNK]], [0.0; CHUNK]);
            for (k, (l, r)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                (*l, *r) = (clean(*l), clean(*r));
                mid[0][k] = 0.5 * (*l + *r);
                side[k] = 0.5 * (*l - *r);
            }
            self.0.chunk(p, lines, late, &mid, &side, l, r);
            i += n;
        }
        self.0.flush_denorm();
    }
}

/// 物理楽器の収音。楽器の中の 1〜[`MAX_SOURCES`] 個の放射点の音を、同じ部屋・同じマイクで録る。
///
/// [`Self::new`] だけがメモリを確保する。ほかはオーディオスレッドで呼べる。
/// 点の位置・録り方を鳴っている途中で変えると、約 30ms かけてなめらかに動く
pub struct StudioMicStage {
    baked: Baked<MAX_SOURCES>,
    state: State<MAX_SOURCES>,
    buf: ZeroBuf,
}

impl StudioMicStage {
    /// `points` は頭から [`MAX_SOURCES`] 個まで使う
    pub fn new(setup: StudioMicSetup, points: &[SourcePoint], sample_rate: f32) -> Self {
        let buf = ZeroBuf::new(Self::buf_len(sample_rate));
        Self::with_buf(setup, points, sample_rate, buf)
    }

    /// `sample_rate` で使う遅延線の長さ(サンプル)
    pub fn buf_len(sample_rate: f32) -> usize {
        let center = [SourcePoint::CENTER; MAX_SOURCES];
        Baked::new(StudioMicSetup::default(), center, 1, sample_rate).buf_len()
    }

    /// 0 で埋まった `buf`(長さは [`Self::buf_len`] 以上)を遅延線に使って作る。足りなければ確保し直す
    pub fn with_buf(
        setup: StudioMicSetup,
        points: &[SourcePoint],
        sample_rate: f32,
        buf: ZeroBuf,
    ) -> Self {
        let (all, used) = Self::fill(points);
        let baked = Baked::new(StudioMicSetup { mix: 1.0, ..setup }, all, used, sample_rate);
        let need = baked.buf_len();
        StudioMicStage {
            buf: if buf.len() < need {
                ZeroBuf::new(need)
            } else {
                buf
            },
            baked,
            state: State::default(),
        }
    }

    /// サンプルレートを変えて、最初の状態に戻す(確保しない)。遅延線が足りなければ何もせず false
    pub fn set_sample_rate(&mut self, sample_rate: f32) -> bool {
        let b = &self.baked;
        let baked = Baked::new(b.setup, b.points, b.used as usize, sample_rate);
        if baked.buf_len() > self.buf.len() {
            return false;
        }
        self.baked = baked;
        self.reset();
        true
    }

    fn fill(points: &[SourcePoint]) -> ([SourcePoint; MAX_SOURCES], usize) {
        let mut all = [SourcePoint::CENTER; MAX_SOURCES];
        for (a, p) in all.iter_mut().zip(points) {
            *a = *p;
        }
        (all, points.len().min(MAX_SOURCES))
    }

    /// 録り方を変える(確保しない)
    pub fn set_setup(&mut self, setup: StudioMicSetup) {
        let b = &self.baked;
        let setup = StudioMicSetup { mix: 1.0, ..setup };
        self.baked = Baked::new(setup, b.points, b.used as usize, b.sample_rate);
    }

    /// 放射点を動かす・増やす・減らす(確保しない)
    pub fn set_sources(&mut self, points: &[SourcePoint]) {
        let (all, used) = Self::fill(points);
        self.baked = Baked::new(self.baked.setup, all, used, self.baked.sample_rate);
    }

    /// 響きの残りを消して、最初の状態に戻す(確保しない)
    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.state = State::default();
    }

    /// 置き場の大きさ(バイト)
    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.buf.len() * std::mem::size_of::<f32>()
    }

    /// 放射点ごとの音 `sources`(点の順。足りない点・短い所は無音)を録って、`l` / `r` に**上書き**する。
    /// `mix` のつまみは使わない(録った音だけを返す)
    pub fn process_multi_source(&mut self, sources: &[&[f32]], l: &mut [f32], r: &mut [f32]) {
        if l.is_empty() {
            return;
        }
        let p = &self.baked;
        let used = p.buf_len();
        let (lines, late) = self.buf[..used]
            .split_at_mut(MAX_SOURCES * Baked::<MAX_SOURCES>::line_len(p.sample_rate));
        self.state.glide.follow(p);
        let total = l.len().min(r.len());
        let mut i = 0;
        while i < total {
            let n = self.state.chunk_len().min(total - i);
            let mut x = [[0.0; CHUNK]; MAX_SOURCES];
            for (x, s) in x[..p.used as usize].iter_mut().zip(sources) {
                for (x, s) in x[..n].iter_mut().zip(s.get(i..).unwrap_or(&[])) {
                    *x = clean(*s);
                }
            }
            let (l, r) = (&mut l[i..i + n], &mut r[i..i + n]);
            l.fill(0.0);
            r.fill(0.0);
            self.state.chunk(p, lines, late, &x, &[0.0; CHUNK], l, r);
            i += n;
        }
        self.state.flush_denorm();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;
    const ROOMS: [RoomKind; 3] = [RoomKind::DeadBooth, RoomKind::WoodRoom, RoomKind::DrumRoom];
    const MIKINGS: [Miking; 5] = [
        Miking::MonoClose,
        Miking::Xy,
        Miking::Ortf,
        Miking::AbSpaced,
        Miking::Ms,
    ];
    const POLARS: [Polar; 3] = [Polar::Omni, Polar::Cardioid, Polar::Figure8];
    const MICS: [MicKind; 4] = [
        MicKind::Condenser,
        MicKind::Ribbon,
        MicKind::Dynamic,
        MicKind::SmallDiaphragm,
    ];

    /// 部屋・歪み・部屋のマイクを切った、測りやすい設定
    fn plain() -> StudioMicSetup {
        StudioMicSetup {
            room: RoomKind::DryClose,
            room_mic: 0.0,
            preamp: 0.0,
            ..Default::default()
        }
    }

    fn run(
        s: StudioMicSetup,
        n: usize,
        input: impl Fn(usize) -> (f32, f32),
    ) -> (Vec<f32>, Vec<f32>) {
        let p = StudioMicParams::new(s, SR);
        let mut st = StudioMicState::default();
        let mut buf = vec![0.0; p.buf_len()];
        let (mut l, mut r): (Vec<f32>, Vec<f32>) = (0..n).map(input).unzip();
        st.process_block(&p, &mut buf, &mut l, &mut r);
        (l, r)
    }

    fn click(i: usize) -> (f32, f32) {
        let x = if i == 0 { 1.0 } else { 0.0 };
        (x, x)
    }

    fn noise(i: usize) -> f32 {
        let mut x = (i as u32).wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
        x ^= x >> 15;
        x = x.wrapping_mul(0x85eb_ca6b);
        x ^= x >> 13;
        x = x.wrapping_mul(0xc2b2_ae35);
        x ^= x >> 16;
        x as f32 / (1u32 << 31) as f32 - 1.0
    }

    fn energy(x: &[f32]) -> f64 {
        x.iter().map(|v| (*v as f64).powi(2)).sum()
    }

    fn corr(a: &[f32], b: &[f32]) -> f64 {
        let ab: f64 = a.iter().zip(b).map(|(a, b)| *a as f64 * *b as f64).sum();
        ab / (energy(a) * energy(b)).sqrt()
    }

    /// 周波数 `hz` の利得(dB)
    fn gain_db(s: StudioMicSetup, hz: f32) -> f64 {
        let w = std::f32::consts::TAU * hz / SR;
        let (l, _) = run(s, 48_000, |i| {
            let x = (i as f32 * w).sin() * 0.25;
            (x, x)
        });
        10.0 * (energy(&l[24_000..]) / (24_000.0 * 0.25 * 0.25 * 0.5)).log10()
    }

    /// 1kHz の帯域の残響時間(秒)。後ろから足したエネルギーが -5 → -35dB になるまでの時間の 2 倍(T30)
    fn rt60(ir: &[f32]) -> f64 {
        let bp = SvfCoeffs::band_pass_q(SR, 1000.0, 1.4);
        let mut st = SvfState::default();
        let band: Vec<f32> = ir.iter().map(|v| st.process(&bp, 1.0, *v)).collect();
        let mut left = energy(&band);
        let total = left;
        let (mut a, mut b) = (0, 0);
        for (i, v) in band.iter().enumerate() {
            let db = 10.0 * (left / total).max(1e-30).log10();
            if db > -5.0 {
                a = i;
            }
            if db > -35.0 {
                b = i;
            }
            left -= (*v as f64).powi(2);
        }
        (b - a) as f64 * 2.0 / SR as f64
    }

    /// 部屋の響きだけ(無指向で遠くから録り、直接音の後ろ)
    fn tail_of(room: RoomKind) -> Vec<f32> {
        let s = StudioMicSetup {
            room,
            polar: Polar::Omni,
            distance_m: 1.5,
            preamp: 0.0,
            room_mic: 0.0,
            ..Default::default()
        };
        run(s, 72_000, click).0
    }

    #[test]
    fn the_room_dies_away_at_its_own_reverb_time() {
        let mut last = 0.0;
        for room in ROOMS {
            let ir = tail_of(room);
            // 100ms ごとのエネルギーは減り続ける
            let parts: Vec<f64> = ir.chunks(4800).map(energy).collect();
            for w in parts.windows(2) {
                assert!(w[1] <= w[0], "{room:?}: {parts:?}");
            }
            assert!(parts[14] < parts[0] * 1e-9, "{room:?}: 残る {parts:?}");
            // 直接音のすぐ後ろから測る
            let t = rt60(&ir[48..]);
            let want = Room::of(room).rt60 as f64;
            assert!(
                (t / want - 1.0).abs() < 0.12,
                "{room:?}: {t:.3} 秒 / 狙い {want}"
            );
            assert!(t > last, "{room:?} は前の部屋より長い");
            last = t;
        }
        // dry_close には反射が無い(カプセルの鳴りだけ)
        let ir = tail_of(RoomKind::DryClose);
        assert!(energy(&ir[4800..]) < 1e-5 * energy(&ir));
    }

    /// 反射の遅れは、鏡像の幾何の距離どおり
    #[test]
    fn reflections_arrive_when_the_geometry_says() {
        let s = StudioMicSetup {
            miking: Miking::MonoClose,
            polar: Polar::Omni,
            distance_m: 1.0,
            ..plain()
        };
        let p = StudioMicParams::new(
            StudioMicSetup {
                room: RoomKind::WoodRoom,
                ..s
            },
            SR,
        );
        // 床: 高さ 1.1m で 1m 離れた 2 点 → √(1 + 2.2²) m
        let floor = (1.0f32 + 2.2 * 2.2).sqrt();
        let got = p.0.paths[0].delay[2 + 4];
        assert!((got - (floor - 1.0) / SOUND * SR).abs() < 0.01, "{got}");
        for paths in &p.0.paths {
            for (d, g) in paths.delay.iter().zip(&paths.gain) {
                assert!(*d >= 0.0 && *d < 0.06 * SR && g.abs() <= 1.0001, "{d} {g}");
            }
        }
    }

    /// 定理 8.1: 吸音は入力より大きくならず、入力が切れると減り続ける。部屋の残りも 1 周でエネルギーが増えない
    #[test]
    fn walls_and_the_late_field_are_passive() {
        for room in ROOMS {
            for sr in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
                let p = StudioMicParams::new(
                    StudioMicSetup {
                        room,
                        ..Default::default()
                    },
                    sr,
                );
                let c = &p.0.common;
                assert!(c.wall.iter().all(|a| (0.0..1.0).contains(a)));
                assert!((0.0..1.0).contains(&c.late_damp));
                assert!(c.late_fb.iter().all(|g| *g > 0.0 && *g < 1.0));
                let longest = c.late_len.iter().fold(0.0f32, |m, v| m.max(*v));
                assert!(longest < (Baked::<1>::late_line_len(sr) - 2) as f32);
                assert!(p.buf_len() <= crate::EffectState::FULL_BUF, "{sr}");
            }
        }
        let mut y = 0.7;
        for i in 0..1000 {
            assert!(absorb(&mut y, 0.6, noise(i)).abs() <= 1.0);
        }
        for _ in 0..100 {
            let before = y;
            assert!(absorb(&mut y, 0.6, 0.0).abs() <= before.abs());
        }
    }

    /// 定理 8.2
    #[test]
    fn polar_patterns_are_exact() {
        for c in [-1.0, -0.3, 0.0, 0.8, 1.0] {
            assert_eq!(polar_gain(0.0, c), 1.0);
            for a in [0.0, 0.25, 0.5, 0.75, 1.0] {
                assert!(polar_gain(a, c).abs() <= 1.0);
            }
        }
        assert_eq!((polar_gain(0.5, 1.0), polar_gain(0.5, -1.0)), (1.0, 0.0));
        assert_eq!(
            (
                polar_gain(1.0, 1.0),
                polar_gain(1.0, 0.0),
                polar_gain(1.0, -1.0)
            ),
            (1.0, 0.0, -1.0)
        );
        // 横を向けた双指向は、直接の音をほぼ拾わない。単一指向は半分
        let at = |polar, angle_deg| {
            gain_db(
                StudioMicSetup {
                    polar,
                    angle_deg,
                    miking: Miking::MonoClose,
                    distance_m: 1.0,
                    ..plain()
                },
                500.0,
            )
        };
        assert!(at(Polar::Figure8, 90.0) < -90.0);
        let half = at(Polar::Cardioid, 90.0) - at(Polar::Cardioid, 0.0);
        assert!((half + 6.0).abs() < 0.8, "{half}");
        assert!((at(Polar::Omni, 90.0) - at(Polar::Omni, 0.0)).abs() < 0.2);
    }

    /// 定理 8.3
    #[test]
    fn proximity_boosts_the_lows_except_for_omni() {
        let low = |polar, distance_m| {
            let s = StudioMicSetup {
                polar,
                distance_m,
                miking: Miking::MonoClose,
                ..plain()
            };
            gain_db(s, 80.0) - gain_db(s, 1500.0)
        };
        let rise = |polar| low(polar, 0.1) - low(polar, 1.5);
        assert!(rise(Polar::Omni).abs() < 0.05, "{}", rise(Polar::Omni));
        let (card, fig) = (rise(Polar::Cardioid), rise(Polar::Figure8));
        assert!(card > 4.0 && fig > card + 2.0, "{card} {fig}");
        // 距離に対して単調
        for r in [0.08f32, 0.2, 0.5, 1.0, 2.0] {
            assert!(proximity_db(0.5, r) > proximity_db(0.5, r * 1.2));
            assert_eq!(proximity_db(0.0, r), 0.0);
        }
    }

    /// 定理 8.4: 正面の音は XY で左右がちょうど同じ。M/S はどの幅でも、足すと正面のマイクそのもの
    #[test]
    fn coincident_mikings_survive_mono() {
        let mono_in = |i: usize| (noise(i) * 0.3, noise(i) * 0.3);
        let (l, r) = run(plain(), 9600, mono_in);
        assert!(l == r, "XY の正面は左右が同じ");
        // 横にずれた音源でも、足して打ち消し合わない(単一指向まで)
        for angle_deg in [-90.0, -30.0, 60.0] {
            let (l, r) = run(
                StudioMicSetup {
                    angle_deg,
                    ..plain()
                },
                9600,
                mono_in,
            );
            assert!(corr(&l, &r) > 0.9, "{angle_deg}: {}", corr(&l, &r));
            // + は右
            assert_eq!(energy(&r) > energy(&l), angle_deg > 0.0);
        }
        let ms = |width, i: usize| {
            let s = StudioMicSetup {
                width,
                miking: Miking::Ms,
                room: RoomKind::WoodRoom,
                room_mic: 0.0,
                angle_deg: 30.0,
                preamp: 0.5,
                ..Default::default()
            };
            run(s, i, mono_in)
        };
        let narrow = ms(0.0, 9600);
        assert!(narrow.0 == narrow.1);
        for width in [0.5, 1.0, 2.0] {
            let (l, r) = ms(width, 9600);
            assert!(energy(&l) != energy(&r));
            for i in 0..l.len() {
                assert!((0.5 * (l[i] + r[i]) - narrow.0[i]).abs() < 1e-6);
            }
        }
        // 部屋の響きを入れても、XY はモノラルで痩せない
        let s = StudioMicSetup {
            room_mic: 0.0,
            ..Default::default()
        };
        let (l, r) = run(s, 48_000, mono_in);
        assert!(corr(&l, &r) > 0.9, "{}", corr(&l, &r));
        // 立て方は、狭い順に モノラル ≥ XY > ORTF > AB
        let wide = |miking| {
            let s = StudioMicSetup {
                miking,
                distance_m: 1.2,
                room_mic: 0.0,
                ..Default::default()
            };
            let (l, r) = run(s, 48_000, mono_in);
            corr(&l, &r)
        };
        let c = [Miking::MonoClose, Miking::Xy, Miking::Ortf].map(wide);
        assert!(
            c[0] > 0.999_999 && c[0] > c[1] && c[1] > c[2] && c[2] > 0.3,
            "{c:?}"
        );
    }

    /// 定理 8.5: 実装の形は `sat(v) = v / (1 + |v|)` をずらしたものと同じで、収まり、単調で、倍音はわずか
    #[test]
    fn the_preamp_is_bounded_and_adds_low_harmonics() {
        let sat = |v: f64| v / (1.0 + v.abs());
        for d in [0.05f32, 0.2, 0.5] {
            let (dd, b) = (d as f64, (BIAS * d) as f64);
            let mut last = f32::NEG_INFINITY;
            for k in -400..=400 {
                let x = k as f32 * 0.05;
                let want = (sat(dd * x as f64 + b) - sat(b)) * (1.0 + b).powi(2) / dd;
                let got = preamp(d, x);
                assert!(
                    (got as f64 - want).abs() < 1e-4 * (1.0 + want.abs()),
                    "{d} {x}"
                );
                assert!((got as f64).abs() < 2.0 * (1.0 + b).powi(2) / dd);
                assert!(got > last);
                last = got;
            }
            assert_eq!(preamp(d, 0.0), 0.0);
        }
        assert_eq!(preamp(0.0, 0.37), 0.37);
        // 2 次・3 次の倍音が出て、直流は出ない
        let s = StudioMicSetup {
            preamp: 1.0,
            miking: Miking::MonoClose,
            ..plain()
        };
        let w = std::f32::consts::TAU * 480.0 / SR;
        let (l, _) = run(s, 96_000, |i| {
            let x = (i as f32 * w).sin() * 0.5;
            (x, x)
        });
        let l = &l[48_000..];
        let level = |n: f32| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, v) in l.iter().enumerate() {
                let t = (i as f32 * w * n) as f64;
                re += *v as f64 * t.cos();
                im += *v as f64 * t.sin();
            }
            (re * re + im * im).sqrt()
        };
        let h = [1.0, 2.0, 3.0].map(level);
        for k in [1, 2] {
            let pct = 100.0 * h[k] / h[0];
            assert!(pct > 0.3 && pct < 8.0, "{} 次 {pct:.2}%", k + 1);
        }
        let dc = l.iter().sum::<f32>() / l.len() as f32;
        assert!(dc.abs() < 1e-3, "{dc}");
    }

    /// アコギの 12 フレットと胴を、ORTF で録る: 時刻の差は実際の距離どおりで、音像は点の側に寄る
    #[test]
    fn two_points_of_a_guitar_make_a_natural_stereo_image() {
        let neck = SourcePoint {
            pos: [-0.3, 0.0, 0.1],
            directivity_hf: 0.4,
        };
        let body = SourcePoint {
            pos: [0.2, 0.0, 0.0],
            directivity_hf: 0.2,
        };
        let s = StudioMicSetup {
            miking: Miking::Ortf,
            distance_m: 0.5,
            ..plain()
        };
        let mut both = StudioMicStage::new(s, &[neck, body], SR);
        // 左右のマイクは (±0.085, 0.5m 手前)。胴の点から左右への距離の差 → 時刻の差
        let far =
            |x: f32, p: &SourcePoint| ((x - p.pos[0]).powi(2) + 0.25 + p.pos[2].powi(2)).sqrt();
        let itd = |p: &SourcePoint| (far(-0.085, p) - far(0.085, p)) / SOUND;
        assert!(itd(&body) > 1e-4 && itd(&body) < 5e-4 && itd(&neck) < -1e-4);
        for (k, p) in [neck, body].iter().enumerate() {
            let d = &both.baked.paths[k].delay;
            assert!(((d[0] - d[1]) / SR - itd(p)).abs() < 2e-7, "{k}");
        }
        // 音でも確かめる: 低めの雑音を入れ、左右の相互相関の山の位置を測る
        let mut lp = 0.0;
        let x: Vec<f32> = (0..24_000)
            .map(|i| {
                lp += 0.3 * (noise(i) - lp);
                lp
            })
            .collect();
        let silent = vec![0.0f32; x.len()];
        let mut shot = |a: &[f32], b: &[f32]| {
            both.reset();
            let (mut l, mut r) = (vec![0.0; x.len()], vec![0.0; x.len()]);
            both.process_multi_source(&[a, b], &mut l, &mut r);
            (l, r)
        };
        let lag = |l: &[f32], r: &[f32]| {
            (-40i32..=40)
                .max_by(|a, b| {
                    let c = |k: i32| -> f64 {
                        (100..l.len() - 100)
                            .map(|i| l[(i as i32 + k) as usize] as f64 * r[i] as f64)
                            .sum()
                    };
                    c(*a).total_cmp(&c(*b))
                })
                .unwrap() as f32
        };
        let (l, r) = shot(&silent, &x);
        assert!(
            (lag(&l, &r) - itd(&body) * SR).abs() < 1.0,
            "{}",
            lag(&l, &r)
        );
        assert!(energy(&r) > energy(&l) * 1.2, "胴は右寄り");
        let (l, r) = shot(&x, &silent);
        assert!(
            (lag(&l, &r) - itd(&neck) * SR).abs() < 1.0,
            "{}",
            lag(&l, &r)
        );
        assert!(energy(&l) > energy(&r) * 1.2, "ネックは左寄り");
        // 別々の音なら広がり、それでも逆相にはならない
        let other: Vec<f32> = (0..x.len()).map(|i| noise(i + 77_777) * 0.4).collect();
        let (l, r) = shot(&x, &other);
        let c = corr(&l, &r);
        assert!((-0.1..0.9).contains(&c), "{c}");
        // 低い音(500Hz より下)は左右でそろい、モノラルにしても痩せない
        let dull = |x: &[f32]| -> Vec<f32> {
            let (mut a, mut b) = (0.0, 0.0);
            x.iter()
                .map(|v| {
                    a += 0.05 * (v - a);
                    b += 0.05 * (a - b);
                    b
                })
                .collect()
        };
        let c = corr(&dull(&l), &dull(&r));
        assert!(c > 0.6, "{c}");
    }

    /// 真ん中の 1 点を録るのは、エフェクトでモノラルの音を通すのと同じ音
    #[test]
    fn one_centered_point_equals_the_effect() {
        let s = StudioMicSetup {
            miking: Miking::Ortf,
            angle_deg: 25.0,
            ..Default::default()
        };
        let x: Vec<f32> = (0..9600).map(|i| noise(i) * 0.5).collect();
        let want = run(s, x.len(), |i| (x[i], x[i]));
        let mut stage = StudioMicStage::new(s, &[SourcePoint::CENTER], SR);
        let (mut l, mut r) = (vec![0.0; x.len()], vec![0.0; x.len()]);
        for (k, (l, r)) in l.chunks_mut(100).zip(r.chunks_mut(100)).enumerate() {
            stage.process_multi_source(&[&x[k * 100..(k * 100 + l.len())]], l, r);
        }
        let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
        assert!(near(&l, &want.0) && near(&r, &want.1));
        assert!(stage.bytes() < 128 * 1024, "{}", stage.bytes());
    }

    /// 極端なつまみ・急な変更・壊れた入力で 10 秒通しても、数でない値・発散が無い
    #[test]
    fn extremes_never_blow_up() {
        let mut state = 1usize;
        let mut pick = move |n: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(0x3039);
            (state >> 33) % n
        };
        let mut p = StudioMicParams::new(StudioMicSetup::default(), SR);
        let mut st = StudioMicState::default();
        let mut buf = vec![0.0; p.buf_len()];
        let mut peak = 0.0f32;
        for b in 0..3750usize {
            // 全部最小 → 全部最大 → でたらめ
            if b % 5 == 0 {
                let mut v = |lo: f32, hi: f32| match b / 1250 {
                    0 => lo,
                    1 => hi,
                    _ => lo + (hi - lo) * pick(3) as f32 * 0.5,
                };
                let mut s = StudioMicSetup {
                    distance_m: v(0.0, 9.0),
                    angle_deg: v(-90.0, 90.0),
                    room_mic: v(0.0, 1.0),
                    width: v(0.0, 2.0),
                    preamp: v(0.0, 1.0),
                    mix: v(0.0, 1.0).max(0.5),
                    ..Default::default()
                };
                s.room = [ROOMS[0], ROOMS[1], ROOMS[2], RoomKind::DryClose][b / 5 % 4];
                s.miking = MIKINGS[b / 20 % 5];
                s.mic = MICS[b / 35 % 4];
                s.polar = POLARS[b / 45 % 3];
                p = StudioMicParams::new(s, SR);
            }
            let x = |i: usize| ((b * 128 + i) as f32 * 0.01).sin() * 0.5 + noise(b * 128 + i) * 0.5;
            let mut l: Vec<f32> = (0..128).map(x).collect();
            let mut r: Vec<f32> = l.iter().map(|v| -v * 0.7).collect();
            if b % 700 == 3 {
                l[5] = f32::NAN;
                r[9] = f32::INFINITY;
                r[9] = r[9].min(1.0);
            }
            st.process_block(&p, &mut buf, &mut l, &mut r);
            for v in l.iter().chain(&r) {
                assert!(v.is_finite(), "{b}: {:?}", p.0.setup);
                peak = peak.max(v.abs());
            }
        }
        assert!(peak < 12.0, "{peak}");
        // 数でないつまみ・とても大きい入力でも壊れず、止めれば消える
        let s = StudioMicSetup {
            distance_m: f32::NAN,
            width: f32::INFINITY,
            ..Default::default()
        };
        let (l, _) = run(s, 96_000, |i| {
            if i < 4800 {
                (1e30, f32::NAN)
            } else {
                (0.0, 0.0)
            }
        });
        assert!(l.iter().all(|v| v.is_finite()));
        assert!(l[90_000..].iter().all(|v| v.abs() < 1.0), "{}", l[95_000]);
    }

    /// 1 つずつ通しても、まちまちの長さの区間で通しても、つまみが動いていても同じ音
    #[test]
    fn blocks_equal_single_samples() {
        for (k, miking) in MIKINGS.into_iter().enumerate() {
            let a = StudioMicSetup {
                miking,
                room: ROOMS[k % 3],
                ..Default::default()
            };
            let b = StudioMicSetup {
                room: RoomKind::DryClose,
                distance_m: 2.0,
                preamp: 1.0,
                ..a
            };
            let mut states = [StudioMicState::default(), StudioMicState::default()];
            let mut bufs = [0, 1].map(|_| vec![0.0; StudioMicParams::new(a, SR).buf_len()]);
            let mut at = 0;
            for (s, len) in [(a, 300), (b, 1000), (a, 17), (b, 2000), (a, 3000)] {
                let p = StudioMicParams::new(s, SR);
                let x: Vec<(f32, f32)> = (at..at + len).map(|i| (noise(i), noise(i + 9))).collect();
                let (mut l, mut r): (Vec<f32>, Vec<f32>) = x.iter().copied().unzip();
                states[0].process_block(&p, &mut bufs[0], &mut l, &mut r);
                for (i, (a, b)) in x.into_iter().enumerate() {
                    let y = states[1].process(&p, &mut bufs[1], a, b);
                    assert!(y == (l[i], r[i]), "{miking:?} {}", at + i);
                }
                at += len;
            }
        }
    }

    /// 既定の大きさは元の音とそろい、mix 0 は元の音そのもの。元の左右の差も残る
    #[test]
    fn the_level_and_the_stereo_image_are_kept() {
        let tone = |i: usize| {
            let x = noise(i) * 0.2;
            (x, x)
        };
        let input: Vec<f32> = (0..48_000).map(|i| tone(i).0).collect();
        for miking in MIKINGS {
            for distance_m in [0.1, 0.5, 1.5] {
                let s = StudioMicSetup {
                    miking,
                    distance_m,
                    ..Default::default()
                };
                let (l, r) = run(s, input.len(), tone);
                let db = 10.0 * ((energy(&l) + energy(&r)) / (2.0 * energy(&input))).log10();
                assert!(db.abs() < 4.0, "{miking:?} {distance_m}: {db:.1} dB");
            }
        }
        let dry = StudioMicSetup {
            mix: 0.0,
            ..Default::default()
        };
        let (l, r) = run(dry, 4800, |i| (noise(i), noise(i + 5)));
        assert!((0..4800).all(|i| l[i] == noise(i) && r[i] == noise(i + 5)));
        // 左だけの音は左に残る
        let (l, r) = run(plain(), 9600, |i| (noise(i), 0.0));
        assert!(
            energy(&l) > 50.0 * energy(&r),
            "{} {}",
            energy(&l),
            energy(&r)
        );
    }

    /// 鳴っている途中で距離を大きく変えても、段差(プチッという音)が出ない
    #[test]
    fn moving_the_mic_does_not_click() {
        let mut p = StudioMicParams::new(StudioMicSetup::default(), SR);
        let mut st = StudioMicState::default();
        let mut buf = vec![0.0; p.buf_len()];
        let (mut prev, mut step) = (0.0f32, [0.0f32; 2]);
        for i in 0..48_000 {
            if i == 24_000 {
                assert!(p.set_continuous("distance_m", 2.2, SR));
                assert!(p.set_continuous("room_mic", 0.6, SR));
            }
            let x = (i as f32 * 0.0157).sin() * 0.3;
            let y = st.process(&p, &mut buf, x, x).0;
            if i > 12_000 {
                let half = usize::from(i >= 24_000);
                step[half] = step[half].max((y - prev).abs());
            }
            prev = y;
        }
        assert!(step[1] < step[0] * 3.0, "{step:?}");
        assert_eq!(st.0.glide.left, 0);
    }
}
