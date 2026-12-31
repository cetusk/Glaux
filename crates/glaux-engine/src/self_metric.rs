//! 曲の中の「同じトラックの組」「違うトラックの組」だけから特徴の重みを決め、音符をトラックへ振り分ける
//! (曲から起こす機能の試作。調査文書 13.31 節)。
//!
//! ほかの曲の答えも、学習済みの重みも使わない。入力は曲全体の音から測った音符の手がかりだけ。
//!
//! 処理は `proofs/GlauxTheory/SelfMetricPartition.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 6.1 | 仮定が成り立つ間、組は正しく、つないだ先まで正しい | [`extract_song_constraints`]・[`atoms`] |
//! | 6.2 | 同じトラックで動かず、違うトラックで離れる特徴ほど重い | [`learn_song_metric`] |
//! | 6.3 | 曲の中の尺度で割れば、単位や音量によらない | [`learn_song_metric`] の散り方と離れ方の比(距離には決まった物差しを使う) |
//! | 6.4 | 費用が一定以上下がる直しだけを採れば、有限回で止まる | [`settle`] |
//! | 6.5 | 複製は当たりを減らさないが、出力も増やす | [`expand_layered_notes`] |
//!
//! 6.1 の仮定は、実際の曲ではそのままでは成り立たない。聞こえた音の長さは余韻まで伸び、左右の位置はほかの音の倍音で動くので、
//! 「長い音と短い音」「左右の離れた音」だけでは、半分ほどが実は同じトラックだった。**1 オクターブより離れている**ことを
//! 条件に足すと、ほとんどが正しい組になる([`ConstraintOptions::apart`])。
//!
//! 1 回だけまとめると、音符が少し変わるだけで分け方が大きく動く。そこで、重みと使う特徴を替えて何通りもまとめ、
//! その合意をもう一度まとめる([`partition_with_self_metric`])。
//!
//! 自分の曲とウォブルの曲ではわずかに良くなったが、学習にも調整にも使っていない普通の曲では下がる向きだったので、
//! 既定の振り分けにはしていない([`crate::track_partition::Splitter::SelfMetric`] として選べる)。
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::tensor_fold::{NoteCue, TensorAnalysis};
use std::collections::BTreeMap;

/// 同時に使うスレッドの上限
const THREADS: usize = 8;

/// 音符の、小節の格子の中の場所
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    pub bar: usize,
    /// 小節の中の位置(テンソルの刻み)
    pub slot: usize,
    /// 小節が入るセクションのまとまり
    pub section: usize,
}

/// 音符ごとの、格子の中の場所(格子の外なら None)
pub fn places(x: &TensorAnalysis, cues: &[NoteCue]) -> Vec<Option<Place>> {
    cues.iter()
        .map(|c| {
            let (bar, slot) = x.grid.slot(c.note.start, x.tensor.slots)?;
            let section = x.sections.group_of(bar)?;
            Some(Place { bar, slot, section })
        })
        .collect()
}

/// 1 曲分の音符と手がかり。`cues` は始まりの順で、`traits`([`crate::track_partition::traits_of`])・`places` と同じ並び
#[derive(Clone, Copy)]
pub struct SongInput<'a> {
    pub cues: &'a [NoteCue],
    pub traits: &'a [Vec<f32>],
    pub places: &'a [Option<Place>],
}

// ---- 定理 6.1: 曲の中の組 --------------------------------------------------

/// 音符の番号の組
pub type Pairs = Vec<(usize, usize)>;

/// 同じトラックの組の種類([`SongConstraints::must`] の並び)
pub const MUST_KINDS: [&str; 3] = ["繰り返し", "和音", "分散和音・旋律"];
/// 違うトラックの組の種類([`SongConstraints::cannot`] の並び)
pub const CANNOT_KINDS: [&str; 4] = ["長い音と短い音", "左右の位置", "音域", "セクション"];

/// 組の取り方
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConstraintOptions {
    /// 「長い音と短い音」「左右の位置」の組に求める、音の高さの差の下限(半音)
    pub apart: u8,
    /// 「音域」の組にする、音の高さの差の下限(半音)
    pub register: u8,
}

impl Default for ConstraintOptions {
    fn default() -> Self {
        // 自分の曲 7 曲と種 1・101 で、同じトラックの組が混ざる割合を見て決めた(調査文書 13.31 節)
        ConstraintOptions {
            apart: 13,
            register: 24,
        }
    }
}

/// 曲の中の組
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SongConstraints {
    /// 同じトラックとみなす組([`MUST_KINDS`])
    pub must: [Pairs; 3],
    /// 違うトラックとみなす組([`CANNOT_KINDS`])
    pub cannot: [Pairs; 4],
}

/// 同時に始まったとみなす差(秒)
const TOGETHER: f64 = 0.02;
/// 左右の位置・広がりが同じとみなす差
const SAME_PAN: f32 = 0.12;
const SAME_WIDTH: f32 = 0.1;
/// 左右の位置が違うとみなす差
const FAR_PAN: f32 = 0.3;
/// 長い音・短い音(秒)
const LONG: f64 = 1.0;
const SHORT: f64 = 0.3;
/// 1 つの音符から見る、重なる音符の数の上限
const NEIGHBORS: usize = 40;
/// セクションの組の数の上限(まとまりの組ごと)
const SECTION_PAIRS: usize = 2000;

/// 入力の曲の手がかりだけから、同じトラックの組と違うトラックの組を集める
pub fn extract_song_constraints(x: &SongInput, opts: &ConstraintOptions) -> SongConstraints {
    let c = x.cues;
    let n = c.len();
    let secs = |i: usize| c[i].note.end - c[i].note.start;
    let len = |i: usize| secs(i).max(0.02).log2();
    let gap = |i: usize, j: usize| c[i].note.pitch.abs_diff(c[j].note.pitch);
    // 同じ位置・同じ広がりの音か
    let beside = |i: usize, j: usize| {
        (c[i].pan - c[j].pan).abs() <= SAME_PAN && (c[i].width - c[j].width).abs() <= SAME_WIDTH
    };
    let mut out = SongConstraints::default();

    // 繰り返し: 同じセクションの別の小節の、同じ位置・同じ高さ
    let mut last: BTreeMap<(usize, usize, u8), (usize, usize)> = BTreeMap::new();
    for (i, p) in x.places.iter().enumerate() {
        if let Some(p) = p {
            let key = (p.section, p.slot, c[i].note.pitch);
            if let Some((bar, j)) = last.insert(key, (p.bar, i)) {
                if bar != p.bar && (len(i) - len(j)).abs() <= 1.0 {
                    out.must[0].push((j, i));
                }
            }
        }
    }
    // 和音: 同時に始まり、長さと左右の位置が揃う近い高さ
    for i in 0..n {
        for j in i + 1..n {
            if c[j].note.start - c[i].note.start > TOGETHER {
                break;
            }
            if (1..=9).contains(&gap(i, j)) && (len(i) - len(j)).abs() <= 0.32 && beside(i, j) {
                out.must[1].push((i, j));
            }
        }
    }
    // 分散和音・旋律: 等しい間隔で続く、長さと左右の位置の揃う 3 音
    let next: Vec<Option<usize>> = (0..n)
        .map(|i| {
            let start = c[i].note.start;
            let from = c.partition_point(|m| m.note.start < start + 0.05);
            let far = |j: usize| (c[j].note.start - start) / 0.1 + gap(i, j) as f64 / 3.0;
            (from..n)
                .take_while(|j| c[*j].note.start - start <= 0.4)
                .filter(|j| (1..=7).contains(&gap(i, *j)))
                .filter(|j| (len(i) - len(*j)).abs() <= 0.4 && beside(i, *j))
                .min_by(|a, b| far(*a).total_cmp(&far(*b)))
        })
        .collect();
    for i in 0..n {
        if let Some((j, k)) = next[i].and_then(|j| next[j].map(|k| (j, k))) {
            let step = |a: usize, b: usize| c[b].note.start - c[a].note.start;
            if (step(i, j) - step(j, k)).abs() <= TOGETHER {
                out.must[2].extend([(i, j), (j, k)]);
            }
        }
    }
    out.must[2].sort_unstable();
    out.must[2].dedup();

    // 同時に鳴る、離れた高さの音
    for i in 0..n {
        let near = (i + 1..n.min(i + 1 + NEIGHBORS))
            .take_while(|j| c[*j].note.start < c[i].note.end - 0.05);
        for j in near {
            if gap(i, j) >= opts.apart {
                let (a, b) = (secs(i).min(secs(j)), secs(i).max(secs(j)));
                if b > LONG && a < SHORT {
                    out.cannot[0].push((i, j));
                }
                let together = c[j].note.start - c[i].note.start <= 1.5 * TOGETHER;
                if together && (c[i].pan - c[j].pan).abs() > FAR_PAN {
                    out.cannot[1].push((i, j));
                }
            }
            if gap(i, j) >= opts.register {
                out.cannot[2].push((i, j));
            }
        }
    }
    // 片方のセクションでしか鳴らない音どうし
    let groups = c.iter().map(|c| c.activity.len()).min().unwrap_or(0);
    let only = |a: usize, b: usize| -> Vec<usize> {
        (0..n)
            .filter(|i| x.places[*i].is_some_and(|p| p.section == a))
            .filter(|i| c[*i].activity[a] >= 0.8 && c[*i].activity[b] <= 0.2)
            .collect()
    };
    for a in 0..groups {
        for b in a + 1..groups {
            let (p, q) = (only(a, b), only(b, a));
            if !p.is_empty() && !q.is_empty() {
                let m = p.len().max(q.len()).min(SECTION_PAIRS);
                out.cannot[3].extend((0..m).map(|k| (p[k * p.len() / m], q[k * q.len() / m])));
            }
        }
    }
    out
}

/// 同じトラックの組をたどって、音符を小さなまとまりにする(定理 6.1 の連結)。まとめると違うトラックの組が同じまとまりに
/// 入ってしまう組は使わない。返すのは音符ごとのまとまりの番号
pub fn atoms(n: usize, constraints: &SongConstraints) -> Vec<usize> {
    let mut apart = vec![Vec::new(); n];
    for &(a, b) in constraints.cannot.iter().flatten() {
        apart[a].push(b);
        apart[b].push(a);
    }
    let mut group: Vec<usize> = (0..n).collect();
    let mut members: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    for &(a, b) in constraints.must.iter().flatten() {
        let (mut a, mut b) = (group[a], group[b]);
        if a == b {
            continue;
        }
        if members[a].len() < members[b].len() {
            std::mem::swap(&mut a, &mut b);
        }
        let clash = |i: &usize| apart[*i].iter().any(|j| group[*j] == a);
        if members[b].iter().any(clash) {
            continue;
        }
        let moved = std::mem::take(&mut members[b]);
        moved.iter().for_each(|i| group[*i] = a);
        members[a].extend(moved);
    }
    // 初めて出てくる順に番号を詰める
    let mut number = BTreeMap::new();
    group
        .iter()
        .map(|g| {
            let next = number.len();
            *number.entry(*g).or_insert(next)
        })
        .collect()
}

// ---- 定理 6.2・6.3: 曲の中の重み --------------------------------------------

/// 重みを決める特徴のまとまり
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Axis {
    /// 音域
    Register,
    /// 長さ
    Length,
    /// 倍音の大きさ
    Brightness,
    /// 左右の位置
    Pan,
    /// 左右の広がりと揃い具合
    Width,
    /// 重なる音の中での位置と、同時に始まる音の数
    Voice,
    /// セクションごとの出入り
    Section,
    /// ループの繰り返し
    Repetition,
    /// 倍音の並び
    Harmonics,
    /// 立ち上がりの後の減り方
    Decay,
}

/// 特徴のまとまりの数
pub const AXES: usize = 10;
/// 特徴のまとまりの名前([`Axis`] の並び)
pub const AXIS_NAMES: [&str; AXES] = [
    "音域",
    "長さ",
    "明るさ",
    "左右",
    "広がり",
    "声部",
    "区間",
    "繰返",
    "倍音",
    "減衰",
];

/// 音符 × 特徴のまとまり × 値
pub type Features = Vec<[Vec<f64>; AXES]>;

/// 手がかりを、特徴のまとまりごとに並べる。どれも、1 つのトラックの中で普通に散る幅が 1 くらいになる物差しで割ってある
pub fn features_of(x: &SongInput) -> Features {
    let part = |t: &[f32]| -> Vec<f64> { t.iter().map(|v| *v as f64).collect() };
    x.cues
        .iter()
        .zip(x.traits)
        .map(|(c, t)| {
            // まとまりの数によらず、出入りの全部で 1 つ分の重さにする
            let k = (c.activity.len().max(1) as f64).sqrt() * 0.5;
            let one = |i: usize| part(&t[i..=i]);
            [
                one(0),
                one(1),
                one(5),
                one(2),
                part(&t[3..5]),
                part(&t[6..8]),
                c.activity.iter().map(|a| *a as f64 / k).collect(),
                one(8),
                part(&[&t[11..17], &t[18..24]].concat()),
                part(&t[31..37]),
            ]
        })
        .collect()
}

/// 組の種類ごとに、その組からは測らない特徴。組を選ぶのに使った特徴は、選んだせいで必ず揃う(離れる)ので、
/// 重みの根拠にならない(`selected_axis_always_separates`)。音域と長さは、同じトラックの組のどの種類でも使うので、
/// 曲の中では測れず、始めの重みのまま残る
const MUST_BLIND: [&[Axis]; 3] = [
    &[
        Axis::Register,
        Axis::Length,
        Axis::Section,
        Axis::Repetition,
    ],
    &[
        Axis::Register,
        Axis::Length,
        Axis::Pan,
        Axis::Width,
        Axis::Voice,
    ],
    &[Axis::Register, Axis::Length, Axis::Pan, Axis::Width],
];
const CANNOT_BLIND: [&[Axis]; 4] = [
    &[Axis::Register, Axis::Length, Axis::Decay],
    &[Axis::Register, Axis::Pan, Axis::Width],
    &[Axis::Register, Axis::Voice],
    &[Axis::Section, Axis::Repetition],
];

/// 重みの決め方
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MetricOptions {
    /// 始めの重み(組が無いときに使う。[`Axis`] の並び。0 の特徴は使わない)
    pub prior: [f64; AXES],
    /// 散り方に足す値 ε(全体の散り方に対する割合)
    pub epsilon: f64,
    /// 始めの重みを、組いくつ分の重みで信じるか
    pub prior_pairs: f64,
}

impl Default for MetricOptions {
    fn default() -> Self {
        MetricOptions {
            // 倍音の並びと減り方は、足しても良くならなかった(調査文書 13.31 節)
            prior: [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0],
            epsilon: 0.5,
            prior_pairs: 50.0,
        }
    }
}

/// 曲の中で決めた重み
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SongMetric {
    pub weight: [f64; AXES],
    /// 同じトラックの組の散り方・違うトラックの組の離れ方(その特徴の全体の散り方に対する比。測れる組が無ければ None)
    pub within: [Option<f64>; AXES],
    pub between: [Option<f64>; AXES],
}

fn dist2(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// 特徴ごとの重み `B / (W + ε)` を、曲の中の組から決める(定理 6.2)。`W`・`B` は、その特徴の曲全体の散り方で割ってあるので、
/// 特徴の単位によらない(定理 6.3)。組が少なければ始めの重みへ縮める
pub fn learn_song_metric(
    features: &Features,
    constraints: &SongConstraints,
    opts: &MetricOptions,
) -> SongMetric {
    let mut out = SongMetric::default();
    let n = features.len().max(1) as f64;
    let mut spread = [0f64; AXES];
    for (a, spread) in spread.iter_mut().enumerate() {
        if opts.prior[a] <= 0.0 || features.is_empty() {
            continue;
        }
        let mut mean = vec![0f64; features[0][a].len()];
        for f in features {
            mean.iter_mut().zip(&f[a]).for_each(|(m, x)| *m += x / n);
        }
        // 無作為な 2 音の差の 2 乗の平均
        *spread = 2.0 * features.iter().map(|f| dist2(&f[a], &mean)).sum::<f64>() / n;
        // 種類ごとの平均を、組の数の平方根(500 組まで)の重みでまとめる
        let gather = |kinds: &[Pairs], blind: &[&[Axis]]| -> (Option<f64>, f64) {
            let (mut sum, mut mass) = (0f64, 0f64);
            for (pairs, blind) in kinds.iter().zip(blind) {
                if pairs.is_empty() || blind.iter().any(|b| *b as usize == a) {
                    continue;
                }
                let d: f64 = pairs
                    .iter()
                    .map(|(i, j)| dist2(&features[*i][a], &features[*j][a]))
                    .sum();
                let m = (pairs.len().min(500) as f64).sqrt();
                sum += m * d / pairs.len() as f64;
                mass += m;
            }
            // 全部同じ値の特徴(モノラルの曲の左右など)では、何も分からない
            let seen = (mass > 0.0 && *spread > 1e-9).then(|| sum / mass / *spread);
            (seen, mass * mass)
        };
        let (within, nw) = gather(&constraints.must, &MUST_BLIND);
        let (between, nb) = gather(&constraints.cannot, &CANNOT_BLIND);
        out.within[a] = within;
        out.between[a] = between;
        let own = match (within, between) {
            (Some(w), Some(b)) => {
                let trust = nw.min(nb) / (nw.min(nb) + opts.prior_pairs);
                (1.0 - trust) + trust * b / (w + opts.epsilon)
            }
            _ => 1.0,
        };
        out.weight[a] = opts.prior[a] * own;
    }
    // 全体の散り方を、始めの重みのときと同じにする(トラックを 1 本増やす罰則との釣り合いを保つ)
    let total = |w: &[f64; AXES]| -> f64 { w.iter().zip(&spread).map(|(w, s)| w * s).sum() };
    let now = total(&out.weight);
    if now > 0.0 {
        let k = total(&opts.prior) / now;
        out.weight.iter_mut().for_each(|w| *w *= k);
    }
    out
}

// ---- まとめ方 --------------------------------------------------------------

/// 重さ付きの点を、散り方の増え方がいちばん小さい組から併合する(Ward 法。最近隣の鎖)。
/// 返すのは、1〜`most` 個に分けたときの (散り方の和, 点ごとの番号)。乱数は使わない
fn ward(x: &[Vec<f64>], mass: &[f64], most: usize) -> Vec<(f64, Vec<usize>)> {
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    let mut center = x.to_vec();
    let mut size = mass.to_vec();
    let mut alive = vec![true; n];
    let mut merges: Vec<(f64, usize, usize)> = Vec::with_capacity(n);
    let mut chain: Vec<usize> = Vec::new();
    while merges.len() + 1 < n {
        let top = match chain.last() {
            Some(t) => *t,
            None => {
                let first = alive.iter().position(|a| *a).unwrap_or(0);
                chain.push(first);
                first
            }
        };
        let before = chain.len().checked_sub(2).map(|i| chain[i]);
        let cost = |j: usize| {
            size[top] * size[j] / (size[top] + size[j]) * dist2(&center[top], &center[j])
        };
        // 同じ近さなら、鎖の 1 つ前を優先する(鎖が輪にならないように)
        let mut best = before.map_or((f64::INFINITY, usize::MAX), |b| (cost(b), b));
        for j in (0..n).filter(|j| alive[*j] && *j != top) {
            let d = cost(j);
            if d < best.0 {
                best = (d, j);
            }
        }
        if Some(best.1) != before {
            chain.push(best.1);
            continue;
        }
        chain.truncate(chain.len() - 2);
        let (a, b) = (top.min(best.1), top.max(best.1));
        merges.push((best.0, a, b));
        let (wa, wb) = (size[a], size[b]);
        let moved = std::mem::take(&mut center[b]);
        for (p, q) in center[a].iter_mut().zip(&moved) {
            *p = (*p * wa + q * wb) / (wa + wb);
        }
        size[a] += wb;
        alive[b] = false;
    }
    // 併合は費用の順に並べ直せる(Ward 法では、後の併合ほど費用が大きい)
    merges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut out = Vec::new();
    let mut spread = 0.0;
    for step in 0..n {
        if n - step <= most {
            let mut number = BTreeMap::new();
            let z = (0..n)
                .map(|i| {
                    let next = number.len();
                    *number.entry(root(&mut parent, i)).or_insert(next)
                })
                .collect();
            out.push((spread, z));
        }
        if let Some((d, a, b)) = merges.get(step) {
            spread += d;
            let (a, b) = (root(&mut parent, *a), root(&mut parent, *b));
            parent[a.max(b)] = a.min(b);
        }
    }
    out.reverse();
    out
}

/// 振り分けの設定
#[derive(Clone, Debug, PartialEq)]
pub struct SelfMetricOptions {
    pub constraints: ConstraintOptions,
    pub metric: MetricOptions,
    /// トラックの数の上限
    pub max_tracks: usize,
    /// 1 通りの分け方で、トラックを 1 本増やす罰則(値ごとに 1 通りずつ分ける)
    pub track_costs: [f64; 3],
    /// 等しい重みでも分けて、合意に加える
    pub equal: bool,
    /// 曲の中で決めた重みでも分けて、合意に加える
    pub learned: bool,
    /// 特徴を 1 つずつ外した分け方も、合意に加える
    pub drop_axes: bool,
    /// 合意をまとめるときに、トラックを 1 本増やす罰則。合意の散り方(0 = どの分け方も同じ)と釣り合わせる
    pub consensus_cost: f64,
    /// 違うトラックの組が同じトラックに入った割合への罰則
    pub repulsion: f64,
    /// 同じトラックの組を 1 つの点にまとめてから分ける
    pub contract: bool,
}

impl Default for SelfMetricOptions {
    fn default() -> Self {
        SelfMetricOptions {
            constraints: ConstraintOptions::default(),
            metric: MetricOptions::default(),
            max_tracks: 8,
            track_costs: [0.4, 0.6, 0.8],
            equal: true,
            learned: true,
            drop_axes: true,
            consensus_cost: 0.1,
            // 違うトラックの組は、まとめた時点でほとんど分かれている。強くしても良くならず、結果が揺れやすくなった
            repulsion: 0.0,
            contract: true,
        }
    }
}

/// 振り分けの結果
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelfPartition {
    /// 音符ごとのトラックの番号(音符の多いトラックから順)
    pub source: Vec<usize>,
    pub count: usize,
    pub metric: SongMetric,
    pub constraints: SongConstraints,
    /// 合意の費用の移り変わり([`settle`])
    pub trace: Vec<f64>,
}

/// 直しを採る、費用の下がり方の下限(定理 6.4 の δ)
const LEAST_GAIN: f64 = 1e-6;

/// 点を 1 つずつ別のまとまりへ移し、費用(まとまりの中の散り方 + 違うトラックの組が一緒になった割合の罰則)が
/// [`LEAST_GAIN`] 以上下がるときだけ採る(定理 6.4)。点は同じトラックの組をまとめたものなので、その組は離れない。
/// 最後の点は動かさない(まとまりの数を変えない)。返すのは、採るたびの費用
pub fn settle(
    x: &[Vec<f64>],
    mass: &[f64],
    apart: &[(usize, usize)],
    repulsion: f64,
    z: &mut [usize],
) -> Vec<f64> {
    let k = z.iter().max().map_or(0, |m| m + 1);
    let total: f64 = mass.iter().sum::<f64>().max(1e-12);
    let each = repulsion / apart.len().max(1) as f64;
    let mut near = vec![Vec::new(); x.len()];
    for &(a, b) in apart.iter().filter(|p| p.0 != p.1) {
        near[a].push(b);
        near[b].push(a);
    }
    let dim = x.first().map_or(0, Vec::len);
    let mut sum = vec![vec![0f64; dim]; k];
    let mut size = vec![0f64; k];
    let mut members = vec![0usize; k];
    for (i, &c) in z.iter().enumerate() {
        sum[c]
            .iter_mut()
            .zip(&x[i])
            .for_each(|(s, v)| *s += mass[i] * v);
        size[c] += mass[i];
        members[c] += 1;
    }
    let inside: f64 = z
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let d: f64 = x[i]
                .iter()
                .zip(&sum[c])
                .map(|(a, s)| (a - s / size[c]).powi(2))
                .sum();
            mass[i] * d
        })
        .sum();
    let hit = apart.iter().filter(|p| z[p.0] == z[p.1]).count();
    let mut now = inside / total + each * hit as f64;
    let mut trace = vec![now];
    // 費用が毎回 δ 以上下がるので必ず止まるが、時間の上限も置く
    for _ in 0..20 {
        let mut moved = false;
        for i in 0..x.len() {
            let from = z[i];
            if members[from] <= 1 {
                continue;
            }
            // 点を抜いた残りのまとまりへ、その点を足したときの費用の増え方
            let cost = |c: usize| -> f64 {
                let m = mass[i];
                let own = if c == from { m } else { 0.0 };
                let s = size[c] - own;
                let d: f64 = x[i]
                    .iter()
                    .zip(&sum[c])
                    .map(|(v, t)| (v - (t - own * v) / s).powi(2))
                    .sum();
                let hit = near[i].iter().filter(|j| z[**j] == c).count();
                m * s / (m + s) * d / total + each * hit as f64
            };
            let stay = cost(from);
            let to = (0..k)
                .filter(|c| *c != from && members[*c] > 0)
                .map(|c| (cost(c), c))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((go, to)) = to.filter(|t| t.0 + LEAST_GAIN <= stay) {
                for (j, v) in x[i].iter().enumerate() {
                    sum[from][j] -= mass[i] * v;
                    sum[to][j] += mass[i] * v;
                }
                size[from] -= mass[i];
                size[to] += mass[i];
                members[from] -= 1;
                members[to] += 1;
                z[i] = to;
                now -= stay - go;
                trace.push(now);
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    trace
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        0.0
    } else {
        0.5 * (v[(n - 1) / 2] + v[n / 2])
    }
}

/// 音符を、曲の中の組と重みだけを頼りにトラックへ振り分ける。
///
/// 1. 同じトラックの組をたどって小さなまとまりにし、その中央値で測り違いをならす
/// 2. 重み(等しい重み・曲の中で決めた重み)と、使う特徴(1 つずつ外す)と、本数の罰則を替えて、何通りもまとめる
/// 3. どの分け方でも一緒だった音符ほど近い、という距離で、もう一度まとめる。本数もここで決める
///
/// 乱数は使わない(同じ入力なら同じ結果)
pub fn partition_with_self_metric(x: &SongInput, opts: &SelfMetricOptions) -> SelfPartition {
    let n = x.cues.len();
    if n == 0 {
        return SelfPartition::default();
    }
    let constraints = extract_song_constraints(x, &opts.constraints);
    let features = features_of(x);
    let metric = learn_song_metric(&features, &constraints, &opts.metric);
    let atom = if opts.contract {
        atoms(n, &constraints)
    } else {
        (0..n).collect()
    };
    let m = atom.iter().max().map_or(0, |a| a + 1);
    let mut members = vec![Vec::new(); m];
    atom.iter()
        .enumerate()
        .for_each(|(i, a)| members[*a].push(i));
    let mass: Vec<f64> = members.iter().map(|v| v.len() as f64).collect();
    let calm: Features = members
        .iter()
        .map(|ids| {
            std::array::from_fn(|a| {
                (0..features[ids[0]][a].len())
                    .map(|j| {
                        let mut v: Vec<f64> = ids.iter().map(|i| features[*i][a][j]).collect();
                        median(&mut v)
                    })
                    .collect()
            })
        })
        .collect();

    // 何通りもの分け方
    let mut views: Vec<[f64; AXES]> = Vec::new();
    for (used, w) in [
        (opts.equal, opts.metric.prior),
        (opts.learned, metric.weight),
    ] {
        if !used {
            continue;
        }
        views.push(w);
        if opts.drop_axes {
            // 音域だけは外さない(外すとどの曲でも大きく悪くなる)
            for a in (1..AXES).filter(|a| w[*a] > 0.0) {
                let mut w = w;
                w[a] = 0.0;
                views.push(w);
            }
        }
    }
    let width = opts.max_tracks.max(1);
    let votes: Vec<Vec<Vec<usize>>> = budget::par_map(views.len(), THREADS, |v| {
        let w = &views[v];
        let points: Vec<Vec<f64>> = calm
            .iter()
            .map(|f| {
                (0..AXES)
                    .filter(|a| w[*a] > 0.0)
                    .flat_map(|a| f[a].iter().map(move |x| x * w[a].sqrt()))
                    .collect()
            })
            .collect();
        let levels = ward(&points, &mass, width);
        let pick = |cost: &f64| {
            let of = |k: usize| levels[k].0 / n as f64 + cost * (k + 1) as f64;
            (0..levels.len())
                .min_by(|a, b| of(*a).total_cmp(&of(*b)))
                .map_or(vec![0; m], |k| levels[k].1.clone())
        };
        opts.track_costs.iter().map(pick).collect()
    });
    let votes: Vec<Vec<usize>> = votes.into_iter().flatten().collect();

    // 合意: どの分け方でも同じだった点は 1 つにまとめる
    let mut kinds: BTreeMap<Vec<usize>, usize> = BTreeMap::new();
    let kind: Vec<usize> = (0..m)
        .map(|a| {
            let row: Vec<usize> = votes.iter().map(|z| z[a]).collect();
            let next = kinds.len();
            *kinds.entry(row).or_insert(next)
        })
        .collect();
    let share = (votes.len().max(1) as f64).sqrt();
    let mut points = vec![vec![0f64; votes.len() * width]; kinds.len()];
    for (row, k) in &kinds {
        for (v, z) in row.iter().enumerate() {
            points[*k][v * width + z] = 1.0 / share;
        }
    }
    let mut heavy = vec![0f64; kinds.len()];
    kind.iter().zip(&mass).for_each(|(k, m)| heavy[*k] += m);
    let apart: Pairs = constraints
        .cannot
        .iter()
        .flatten()
        .map(|(i, j)| (kind[atom[*i]], kind[atom[*j]]))
        .collect();
    let mut best: Option<(f64, Vec<usize>, Vec<f64>)> = None;
    for (k, (_, mut z)) in ward(&points, &heavy, width).into_iter().enumerate() {
        let trace = settle(&points, &heavy, &apart, opts.repulsion, &mut z);
        let cost = trace.last().copied().unwrap_or(0.0) + opts.consensus_cost * (k + 1) as f64;
        if best.as_ref().is_none_or(|b| cost < b.0) {
            best = Some((cost, z, trace));
        }
    }
    let (_, z, trace) = best.unwrap_or_default();
    let mut source: Vec<usize> = atom.iter().map(|a| z[kind[*a]]).collect();
    let count = crate::track_partition::relabel(&mut source);
    SelfPartition {
        source,
        count,
        metric,
        constraints,
        trace,
    }
}

// ---- 定理 6.5: 重ねた音 ----------------------------------------------------

/// 重ねた音とみなす条件
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerOptions {
    /// 同じ位置・同じ高さの音が、いちばん小さいセクションよりこれだけ(dB)大きい
    pub rise_db: f32,
    /// 同じく、これだけ広い
    pub rise_width: f32,
    /// 同じ位置・同じ高さの音が、2 つのトラックに分かれて繰り返している
    pub grids: bool,
}

impl Default for LayerOptions {
    fn default() -> Self {
        LayerOptions {
            rise_db: 10.0,
            rise_width: 0.1,
            grids: true,
        }
    }
}

/// 重ねて鳴っているとみなす音符の複製先を返す: (音符の番号, 足すトラックの番号)。元のトラックは変えないので、
/// 当たりは減らないが、出力の音符は増える(定理 6.5)。セクションで大きく・広くなった音は、新しいトラック
/// (番号は今のトラックの数)へ入れる。
///
/// **振り分けでは使わない。** 複製のうち当たるのが今の F 値の半分より多くないと得をしないが、
/// 曲ではその割合に届かなかった(調査文書 13.31 節)
pub fn expand_layered_notes(x: &SongInput, source: &[usize], opts: &LayerOptions) -> Pairs {
    let count = source.iter().max().map_or(0, |m| m + 1);
    let mut cells: BTreeMap<(usize, u8), BTreeMap<usize, Vec<usize>>> = BTreeMap::new();
    for (i, p) in x.places.iter().enumerate() {
        if let Some(p) = p {
            let cell = cells.entry((p.slot, x.cues[i].note.pitch)).or_default();
            cell.entry(p.section).or_default().push(i);
        }
    }
    let mut out = Vec::new();
    for cell in cells.values() {
        // 基音の大きさ(dB)と広がりの、セクションごとの中央値
        let level: Vec<(f64, f64)> = cell
            .values()
            .map(|ids| {
                let mid = |f: &dyn Fn(usize) -> f32| {
                    median(&mut ids.iter().map(|i| f(*i) as f64).collect::<Vec<_>>())
                };
                let db = |i: usize| x.traits[i].get(17).map_or(0.0, |v| v * 12.0);
                (mid(&db), mid(&|i| x.cues[i].width))
            })
            .collect();
        let low = level
            .iter()
            .fold((f64::MAX, f64::MAX), |a, b| (a.0.min(b.0), a.1.min(b.1)));
        for (ids, (db, width)) in cell.values().zip(&level) {
            if db - low.0 >= opts.rise_db as f64 || width - low.1 >= opts.rise_width as f64 {
                out.extend(ids.iter().map(|i| (*i, count)));
            }
        }
        if opts.grids {
            let ids: Vec<usize> = cell.values().flatten().copied().collect();
            let mut votes = vec![0usize; count];
            ids.iter().for_each(|i| votes[source[*i]] += 1);
            let strong = |k: &usize| votes[*k] >= 2 && 10 * votes[*k] >= 3 * ids.len();
            let on: Vec<usize> = (0..count).filter(strong).collect();
            if on.len() > 1 {
                for i in &ids {
                    out.extend(on.iter().filter(|k| **k != source[*i]).map(|k| (*i, *k)));
                }
            }
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notefit::Note;
    use crate::track_partition::TRAITS;

    /// 手がかりの元
    #[derive(Clone, Copy)]
    struct Hit {
        start: f64,
        secs: f64,
        pitch: u8,
        pan: f32,
        track: usize,
    }

    struct Fake {
        cues: Vec<NoteCue>,
        traits: Vec<Vec<f32>>,
        places: Vec<Option<Place>>,
        truth: Vec<usize>,
    }

    impl Fake {
        fn input(&self) -> SongInput<'_> {
            SongInput {
                cues: &self.cues,
                traits: &self.traits,
                places: &self.places,
            }
        }
    }

    /// 番号ごとに決まる、−1〜1 の揺れ
    fn wiggle(i: usize) -> f64 {
        let mut h = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (h >> 40) as f64 / (1u64 << 23) as f64 - 1.0
    }

    /// 1 小節 2 秒・16 分割の格子に置いた曲。物差しは `traits_of` と同じ
    fn fake(mut hits: Vec<Hit>) -> Fake {
        hits.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
        let mut out = Fake {
            cues: Vec::new(),
            traits: Vec::new(),
            places: Vec::new(),
            truth: hits.iter().map(|h| h.track).collect(),
        };
        for (i, h) in hits.iter().enumerate() {
            let pan = h.pan + 0.01 * wiggle(i) as f32;
            out.cues.push(NoteCue {
                note: Note {
                    start: h.start,
                    end: h.start + h.secs,
                    pitch: h.pitch,
                    vel: 90,
                },
                pan,
                coherence: 1.0,
                width: 0.1,
                brightness: -6.0,
                activity: vec![1.0],
                height: 0.5,
                chord: 1,
                repetition: 1.0,
            });
            let mut t = vec![0f32; TRAITS];
            t[0] = h.pitch as f32 / 9.0;
            t[1] = (h.secs * (1.0 + 0.05 * wiggle(i + 7))).log2() as f32 / 1.5;
            t[2] = pan / 0.2;
            t[3] = 0.1 / 0.12;
            t[5] = -0.5 + 0.1 * wiggle(i + 3) as f32;
            t[6] = 1.0;
            t[7] = 0.5;
            t[8] = 2.0;
            out.traits.push(t);
            out.places.push(Some(Place {
                bar: (h.start / 2.0) as usize,
                slot: ((h.start % 2.0) * 8.0).round() as usize % 16,
                section: 0,
            }));
        }
        out
    }

    /// 2 つのトラックが、8 分音符ごとに 2 オクターブ離れて鳴る曲。違うのは `low`・`high` の (長さ, 左右)
    fn pair(low: (f64, f32), high: (f64, f32)) -> Fake {
        let mut hits = Vec::new();
        for bar in 0..12 {
            for step in 0..4 {
                let start = bar as f64 * 2.0 + step as f64 * 0.5;
                for (track, (secs, pan), pitch) in [(0, low, 45), (1, high, 72)] {
                    let pitch = pitch + [0, 3, 5, 7][step];
                    hits.push(Hit {
                        start,
                        secs,
                        pitch,
                        pan,
                        track,
                    });
                }
            }
        }
        fake(hits)
    }

    fn metric(x: &Fake) -> SongMetric {
        let c = extract_song_constraints(&x.input(), &Default::default());
        learn_song_metric(&features_of(&x.input()), &c, &Default::default())
    }

    /// 2 つの分け方で、組ごとの「同じ・違う」が一致する割合
    fn agreement(a: &[usize], b: &[usize]) -> f64 {
        let (mut same, mut all) = (0, 0);
        for i in 0..a.len() {
            for j in 0..i {
                same += usize::from((a[i] == a[j]) == (b[i] == b[j]));
                all += 1;
            }
        }
        same as f64 / all.max(1) as f64
    }

    #[test]
    fn the_axis_that_separates_the_tracks_gets_the_weight() {
        let ratio = |m: &SongMetric, a: Axis, b: Axis| m.weight[a as usize] / m.weight[b as usize];
        // 左右だけが違う曲・長さだけが違う曲
        let pan = metric(&pair((0.4, -0.6), (0.4, 0.6)));
        let len = metric(&pair((0.45, 0.0), (0.12, 0.0)));
        assert!(ratio(&pan, Axis::Pan, Axis::Length) > 1.2, "{pan:?}");
        // 長さは組からは測れないので上がらないが、違いの無い左右が下がる
        assert!(ratio(&len, Axis::Length, Axis::Pan) > 1.2, "{len:?}");
        // 選ぶのに使った音域からは測らない
        assert_eq!(pan.within[0], None);
        assert_eq!(pan.weight[Axis::Harmonics as usize], 0.0);
        // 立ち上がりの後の減り方だけが違う曲
        let mut x = pair((0.4, 0.0), (0.4, 0.0));
        for (i, t) in x.traits.iter_mut().enumerate() {
            for (k, t) in t[31..37].iter_mut().enumerate() {
                *t = x.truth[i] as f32 * 2.0 + 0.1 * wiggle(6 * i + k) as f32;
            }
        }
        let c = extract_song_constraints(&x.input(), &Default::default());
        let mut opts = MetricOptions::default();
        opts.prior[Axis::Decay as usize] = 1.0;
        let decay = learn_song_metric(&features_of(&x.input()), &c, &opts);
        for a in [Axis::Pan, Axis::Length, Axis::Brightness] {
            assert!(ratio(&decay, Axis::Decay, a) > 1.3, "{decay:?}");
        }
    }

    #[test]
    fn the_ratio_does_not_depend_on_the_unit() {
        let x = pair((0.4, -0.6), (0.4, 0.6));
        let c = extract_song_constraints(&x.input(), &Default::default());
        let f = features_of(&x.input());
        let a = learn_song_metric(&f, &c, &Default::default());
        let mut g = f.clone();
        g.iter_mut()
            .flat_map(|f| f.iter_mut().flatten())
            .for_each(|v| *v *= 37.0);
        let b = learn_song_metric(&g, &c, &Default::default());
        for k in 0..AXES {
            assert!((a.weight[k] - b.weight[k]).abs() < 1e-6, "{k}");
        }
    }

    #[test]
    fn few_pairs_leave_the_prior() {
        let x = pair((0.4, -0.6), (0.4, 0.6));
        let f = features_of(&x.input());
        let none = learn_song_metric(&f, &SongConstraints::default(), &Default::default());
        assert_eq!(none.weight, MetricOptions::default().prior);
    }

    /// 長いパッド(3 音の和音)と、2 オクターブ上の短い刻み
    fn pad_and_plucks() -> Fake {
        let mut hits = Vec::new();
        for bar in 0..12 {
            let t = bar as f64 * 2.0;
            let mut push = |start, secs, pitch, track| {
                hits.push(Hit {
                    start,
                    secs,
                    pitch,
                    pan: 0.0,
                    track,
                })
            };
            [48, 52, 55].iter().for_each(|p| push(t, 1.9, *p, 0));
            for step in 0..8 {
                push(t + step as f64 * 0.25, 0.12, 76 + [0, 4, 7, 4][step % 4], 1);
            }
        }
        fake(hits)
    }

    #[test]
    fn chords_stay_together_and_long_notes_leave_short_ones() {
        let x = pad_and_plucks();
        let r = partition_with_self_metric(&x.input(), &Default::default());
        assert_eq!(r.count, 2);
        assert!(agreement(&r.source, &x.truth) > 0.999);
        assert!(!r.constraints.must[1].is_empty() && !r.constraints.cannot[0].is_empty());
        for (a, b) in r.constraints.must.iter().flatten() {
            assert_eq!(r.source[*a], r.source[*b]);
        }
        for (a, b) in r.constraints.cannot.iter().flatten() {
            assert_ne!(r.source[*a], r.source[*b]);
        }
    }

    #[test]
    fn a_must_link_never_swallows_a_cannot_link() {
        let c = SongConstraints {
            must: [vec![(0, 1), (1, 2), (2, 3)], vec![], vec![]],
            cannot: [vec![(0, 3)], vec![], vec![], vec![]],
        };
        assert_eq!(atoms(5, &c), [0, 0, 0, 1, 2]);
    }

    #[test]
    fn dropping_a_few_notes_hardly_moves_the_rest() {
        let x = pad_and_plucks();
        let full = partition_with_self_metric(&x.input(), &Default::default());
        for k in 0..4 {
            let keep: Vec<usize> = (0..x.cues.len())
                .filter(|i| (i + 5 * k) % 19 != 0)
                .collect();
            let y = Fake {
                cues: keep.iter().map(|i| x.cues[*i].clone()).collect(),
                traits: keep.iter().map(|i| x.traits[*i].clone()).collect(),
                places: keep.iter().map(|i| x.places[*i]).collect(),
                truth: Vec::new(),
            };
            let r = partition_with_self_metric(&y.input(), &Default::default());
            let before: Vec<usize> = keep.iter().map(|i| full.source[*i]).collect();
            assert!(agreement(&before, &r.source) > 0.99);
        }
        // 同じ入力なら同じ結果
        assert_eq!(
            full,
            partition_with_self_metric(&x.input(), &Default::default())
        );
    }

    #[test]
    fn settling_only_lowers_the_cost() {
        let x: Vec<Vec<f64>> = (0..60)
            .map(|i| vec![(i % 3) as f64 * 4.0 + 0.5 * wiggle(i), wiggle(i + 90)])
            .collect();
        let mass: Vec<f64> = (0..60).map(|i| 1.0 + (i % 4) as f64).collect();
        let apart: Pairs = (0..57).map(|i| (i, i + 1)).collect();
        let mut z: Vec<usize> = (0..60).map(|i| (i / 7) % 3).collect();
        let trace = settle(&x, &mass, &apart, 0.5, &mut z);
        assert!(trace.len() > 1);
        assert!(trace.windows(2).all(|w| w[1] <= w[0] - 0.5 * LEAST_GAIN));
        // 積み上げた費用は、終わりの状態から測り直した費用と同じ
        let again = settle(&x, &mass, &apart, 0.5, &mut z);
        assert_eq!(again.len(), 1);
        assert!((again[0] - trace[trace.len() - 1]).abs() < 1e-9);
        let truth: Vec<usize> = (0..60).map(|i| i % 3).collect();
        assert!(agreement(&z, &truth) > 0.999);
    }

    #[test]
    fn copies_never_remove_a_note() {
        // 後半のセクションだけ、同じ音が 14dB 大きい
        let mut x = pair((0.4, 0.0), (0.4, 0.0));
        for i in 0..x.cues.len() {
            x.cues[i].activity = vec![1.0, 1.0];
            if let Some(p) = &mut x.places[i] {
                p.section = usize::from(p.bar >= 6);
                if p.section == 1 && x.truth[i] == 1 {
                    x.traits[i][17] = 14.0 / 12.0;
                }
            }
        }
        let extra = expand_layered_notes(&x.input(), &x.truth, &Default::default());
        assert_eq!(extra.len(), 6 * 4);
        for (i, k) in &extra {
            assert_eq!((*k, x.truth[*i]), (2, 1));
        }
        let mut unique = extra.clone();
        unique.dedup();
        assert_eq!(unique, extra);
    }

    #[test]
    fn empty_and_single_notes_are_safe() {
        let none = fake(Vec::new());
        let r = partition_with_self_metric(&none.input(), &Default::default());
        assert_eq!((r.count, r.source.len()), (0, 0));
        assert!(expand_layered_notes(&none.input(), &[], &Default::default()).is_empty());
        for n in 1..4 {
            let hit = |i| Hit {
                start: i as f64 * 0.5,
                secs: 0.3,
                pitch: 60,
                pan: 0.0,
                track: 0,
            };
            let mut x = fake((0..n).map(hit).collect());
            let r = partition_with_self_metric(&x.input(), &Default::default());
            assert_eq!((r.count, r.source.len()), (1, n));
            // 格子の外
            x.places.iter_mut().for_each(|p| *p = None);
            let r = partition_with_self_metric(&x.input(), &Default::default());
            assert_eq!(r.source, vec![0; n]);
        }
    }
}
