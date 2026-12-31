//! 選び直した音符を、トラック(同じ音色のまとまり)へ振り分ける(曲から起こす機能。調査文書 13.29 節)。
//!
//! 入力は曲全体の音(と、左右の差)だけ。[`crate::phase_carrier`]・[`crate::inverse_render`] が残した音符から始める。
//!
//! [`transcribe`] が、曲全体の音から音符とトラックまでの本番の経路。既定は、音符を選ぶ手がかりが [`Evidence::Combined`]、
//! 振り分けが [`Splitter::Folded`]、終わりが [`Ends::AfterSplit`]。決め方と、ほかの組み合わせとの比べは調査文書 13.33 節。
//!
//! 振り分けの処理は `proofs/GlauxTheory/TrackPartition.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 4.1 | 打楽器の層を正しく差し引くと、調波の割合は必ず上がる | 評価だけ(良くならなかったので使わない。下記) |
//! | 4.2 | 同じトラックの音符は、音の大きさによらず同じ倍音の比を持つ | [`traits_of`] |
//! | 4.3 | 代表と割り当てを交互に決め直すと、必ず有限回で止まる | [`alternate`] |
//! | 4.4 | 1 本増やす罰則が適度なら、トラックの数は本当の数で最小になる | [`Partition::levels`] |
//! | 4.5 | どの段を通っても、音符は壊れず、増えない | [`Partition::tracks`] |
//!
//! 折り畳み([`crate::tensor_fold`])の振り分けは、手がかりごとに決め打ちの物差しで距離を測っていた。ここでは、
//! 「同じトラックの中での散り方」と「トラックどうしの離れ方」を答えの分かる曲から学び([`PartitionModel`])、
//! さらに散り方を曲の中で決め直しながら([`alternate`])、割り当てを直す([`Splitter::Learned`])。
//! 7 曲では折り畳みの振り分けより良かったが、学習に使っていない自動生成の 48 曲では差がばらつきに埋もれたので、
//! 既定は折り畳みの振り分け([`Splitter::Folded`])のまま。ほかの曲の答えを使わない振り分け([`Splitter::SelfMetric`])も
//! 選べるが、普通の曲で良くならなかった(調査文書 13.31 節)。
//!
//! 定理 4.4 は、違うトラックを 1 つに潰すと必ず罰則より大きく悪くなる、という仮定の中の性質。同じ音域・同じ位置・
//! 同じ音色のトラックは、音だけからは分けられない。
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::homomorphic_pitch as hp;
use crate::inverse_render::{note_spectrum, rescore, RescoreOptions};
use crate::notefit::Note;
use crate::offset_knee as ok;
use crate::phase_carrier::{self as pc, PhaseField, PitchPrior, BINS, LO};
use crate::self_metric as sm;
use crate::tensor_fold::{self as tf, BarGrid, NoteCue};

/// 同時に使うスレッドの上限
const THREADS: usize = 8;
/// 倍音の並びを見る、基音からの半音(第 1〜6・8 倍音)
const PARTIALS: [usize; 7] = [0, 12, 19, 24, 28, 31, 36];
/// 立ち上がりの後の動きを見るフレーム(1 フレーム約 10.7ms)
const SHAPE_AT: [usize; 6] = [2, 8, 12, 18, 28, 40];
/// 同時に始まったとみなす差(秒)
const TOGETHER: f64 = 0.03;
/// 距離を測る前にまとめる、細かいまとまりの数
const MICRO: usize = 64;

/// 特徴の数([`traits_of`] の並び)
pub const TRAITS: usize = 37;

// ---- 音符の特徴 ------------------------------------------------------------

/// 音符ごとの特徴(音域・長さ・左右・声部の位置・繰り返し・倍音の並び・減り方)。どれも、
/// 1 つのトラックの中で普通に散る幅が 1 くらいになる物差しで割ってある
pub fn traits_of(field: &PhaseField, cues: &[NoteCue]) -> Vec<Vec<f32>> {
    let starts: Vec<f64> = cues.iter().map(|c| c.note.start).collect();
    let db = |x: f32| 10.0 * (x + 1e-9).log10();
    budget::par_map(cues.len(), THREADS, |i| {
        let c = &cues[i];
        let (n, p) = (&c.note, c.note.pitch as usize);
        let from = starts.partition_point(|s| *s <= n.start - TOGETHER);
        let to = starts.partition_point(|s| *s < n.start + TOGETHER);
        let mut v = vec![
            p as f32 / 9.0,
            ((n.end - n.start).max(0.02) as f32).log2() / 1.5,
            c.pan / 0.2,
            c.width / 0.12,
            (1.0 - c.coherence) / 0.24,
            c.brightness.clamp(-30.0, 30.0) / 12.0,
            c.height / 0.5,
            c.chord.min(6) as f32 / 2.0,
            c.repetition / 0.5,
            n.vel as f32 / 20.0,
            to.saturating_sub(from + 1).min(8) as f32 / 3.0,
        ];
        if field.frames < 16 {
            v.resize(TRAITS, 0.0);
            return v;
        }
        // 倍音の並び(定理 4.2): 立ち上がりの直後・増えた分・音符の長さの平均
        let partials = |at: &dyn Fn(usize) -> f32| PARTIALS.map(|h| db(at(p + h)));
        let mut push = |x: [f32; 7], level: bool| {
            v.extend(x[1..].iter().map(|y| (y - x[0]).clamp(-40.0, 20.0) / 12.0));
            if level {
                v.push(x[0] / 12.0);
            }
        };
        let cell = |s: &[f32], m: usize| match m.checked_sub(LO) {
            Some(i) if i < BINS => s[i],
            _ => 0.0,
        };
        let after = note_spectrum(field, n, false);
        push(partials(&|m| cell(&after, m)), true);
        let rise = note_spectrum(field, n, true);
        push(partials(&|m| cell(&rise, m)), false);
        let a = field.frame(n.start + 0.02);
        let b = field.frame(n.end.min(n.start + 0.6)).max(a + 2);
        push(partials(&|m| field.mean(&(a..b), m) / field.top), true);
        // 減り方: 立ち上がりの山からの大きさ
        let head = field.frame(n.start);
        let level = |k: usize| -> f32 {
            PARTIALS[..4]
                .iter()
                .map(|h| 10f32.powf(field.db(head + k, p + h) / 10.0))
                .sum()
        };
        let peak = (3..8).map(level).fold(0.0, f32::max) + 1e-12;
        v.extend(SHAPE_AT.map(|k| db(level(k) / peak).clamp(-30.0, 6.0) / 10.0));
        v
    })
}

// ---- 小さな行列の計算 ------------------------------------------------------

/// 対称な行列の下三角のコレスキー分解
fn cholesky(a: &[f64], n: usize) -> Vec<f64> {
    let mut l = vec![0f64; n * n];
    for i in 0..n {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| l[i * n + k] * l[j * n + k]).sum();
            let v = a[i * n + j] - s;
            l[i * n + j] = if i == j {
                v.max(1e-12).sqrt()
            } else {
                v / l[j * n + j]
            };
        }
    }
    l
}

/// 下三角の行列の逆
fn invert_lower(l: &[f64], n: usize) -> Vec<f64> {
    let mut x = vec![0f64; n * n];
    for c in 0..n {
        for i in c..n {
            let s: f64 = (c..i).map(|k| l[i * n + k] * x[k * n + c]).sum();
            x[i * n + c] = (f64::from(u8::from(i == c)) - s) / l[i * n + i];
        }
    }
    x
}

/// 対称な行列の固有値と固有ベクトル(列)。ヤコビ法
fn eigen(mut a: Vec<f64>, n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut v = vec![0f64; n * n];
    (0..n).for_each(|i| v[i * n + i] = 1.0);
    let total: f64 = a.iter().map(|x| x * x).sum();
    for _ in 0..60 {
        let off: f64 = (0..n * n)
            .filter(|i| i / n != i % n)
            .map(|i| a[i] * a[i])
            .sum();
        if off <= 1e-18 * total {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                let apq = a[p * n + q];
                if apq == 0.0 {
                    continue;
                }
                let t = (a[q * n + q] - a[p * n + p]) / (2.0 * apq);
                let t = if t >= 0.0 { 1.0 } else { -1.0 } / (t.abs() + (t * t + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let (x, y) = (a[k * n + p], a[k * n + q]);
                    a[k * n + p] = c * x - s * y;
                    a[k * n + q] = s * x + c * y;
                }
                for k in 0..n {
                    let (x, y) = (a[p * n + k], a[q * n + k]);
                    a[p * n + k] = c * x - s * y;
                    a[q * n + k] = s * x + c * y;
                    let (x, y) = (v[k * n + p], v[k * n + q]);
                    v[k * n + p] = c * x - s * y;
                    v[k * n + q] = s * x + c * y;
                }
            }
        }
    }
    ((0..n).map(|i| a[i * n + i]).collect(), v)
}

// ---- 学んだ散り方 ----------------------------------------------------------

/// 答えの分かる曲 1 つ(学習と評価にだけ使う)。`label` は音符ごとの正解のトラック(余分な音符は None)
pub struct Labeled<'a> {
    pub traits: &'a [Vec<f32>],
    pub label: &'a [Option<usize>],
}

/// 同じトラックの中での特徴の散り方と、トラックどうしの離れ方(どちらも共分散。上三角を行の順に並べたもの)
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PartitionModel {
    within: Vec<f64>,
    between: Vec<f64>,
}

fn full(upper: &[f64], n: usize) -> Vec<f64> {
    let mut m = vec![0f64; n * n];
    let mut it = upper.iter();
    for i in 0..n {
        for j in i..n {
            let x = it.next().copied().unwrap_or(f64::from(u8::from(i == j)));
            m[i * n + j] = x;
            m[j * n + i] = x;
        }
    }
    m
}

impl PartitionModel {
    /// 同梱の散り方(学ばせ方は調査文書 13.29 節)
    pub fn builtin() -> PartitionModel {
        serde_json::from_str(include_str!("../data/track_partition.json")).unwrap_or_default()
    }

    /// 答えの分かる曲から学ぶ。音符の多いトラックに引っ張られないように、1 トラックの重みは 300 音符分までにする
    pub fn fit(songs: &[Labeled]) -> PartitionModel {
        const D: usize = TRAITS;
        let (mut w, mut b) = (vec![0f64; D * D], vec![0f64; D * D]);
        let (mut nw, mut nb) = (0f64, 0f64);
        for s in songs {
            let tracks = s.label.iter().flatten().max().map_or(0, |m| m + 1);
            let mut means: Vec<Vec<f64>> = Vec::new();
            for t in 0..tracks {
                let ids: Vec<usize> = (0..s.label.len())
                    .filter(|i| s.label[*i] == Some(t))
                    .collect();
                if ids.len() < 8 {
                    continue;
                }
                let mean = average(s.traits, &mut ids.iter().map(|i| (*i, 1.0)));
                let k = (300.0 / ids.len() as f64).min(1.0);
                for i in &ids {
                    add_outer(&mut w, &s.traits[*i], &mean, k);
                }
                nw += k * ids.len() as f64;
                means.push(mean);
            }
            if means.len() < 2 {
                continue;
            }
            let center: Vec<f64> = (0..D)
                .map(|j| means.iter().map(|m| m[j]).sum::<f64>() / means.len() as f64)
                .collect();
            for m in &means {
                let m: Vec<f32> = m.iter().map(|x| *x as f32).collect();
                add_outer(&mut b, &m, &center, 1.0);
            }
            nb += (means.len() - 1) as f64;
        }
        if nw <= 0.0 || nb <= 0.0 {
            return PartitionModel::default();
        }
        let upper = |m: &[f64], f: &dyn Fn(usize, usize, f64) -> f64| -> Vec<f64> {
            (0..D)
                .flat_map(|i| (i..D).map(move |j| (i, j)))
                .map(|(i, j)| (f(i, j, m[i * D + j]) * 1e5).round() / 1e5)
                .collect()
        };
        PartitionModel {
            // 特徴どうしの相関は 1 割だけ弱める(曲の数が少ないので)
            within: upper(&w, &|i, j, x| {
                if i == j {
                    x / nw + 1e-3
                } else {
                    0.9 * x / nw
                }
            }),
            between: upper(&b, &|_, _, x| x / nb),
        }
    }

    /// 特徴を、トラックの違いが散り方に比べて大きい向き `dims` 本へ写す行列(TRAITS × dims)
    fn projection(&self, dims: usize) -> Vec<f64> {
        const D: usize = TRAITS;
        let li = invert_lower(&cholesky(&full(&self.within, D), D), D);
        let b = full(&self.between, D);
        let mut m = vec![0f64; D * D];
        let lb: Vec<f64> = (0..D * D)
            .map(|x| (0..D).map(|k| li[x / D * D + k] * b[k * D + x % D]).sum())
            .collect();
        for i in 0..D {
            for j in 0..=i {
                let x = (0..D).map(|k| lb[i * D + k] * li[j * D + k]).sum();
                m[i * D + j] = x;
                m[j * D + i] = x;
            }
        }
        let (value, vector) = eigen(m, D);
        let mut order: Vec<usize> = (0..D).collect();
        order.sort_by(|a, b| value[*b].total_cmp(&value[*a]));
        let dims = dims.min(D);
        let mut out = vec![0f64; D * dims];
        for (c, &e) in order[..dims].iter().enumerate() {
            // 離れ方の小さい向きほど信用しない
            let trust = (value[e].max(0.0) / (1.0 + value[e].max(0.0))).sqrt();
            for i in 0..D {
                let x: f64 = (0..D).map(|k| li[k * D + i] * vector[k * D + e]).sum();
                out[i * dims + c] = x * trust;
            }
        }
        out
    }
}

/// 重み付きの平均
fn average(x: &[Vec<f32>], ids: &mut dyn Iterator<Item = (usize, f64)>) -> Vec<f64> {
    let mut m = vec![0f64; x.first().map_or(0, |v| v.len())];
    let mut total = 0f64;
    for (i, w) in ids {
        m.iter_mut()
            .zip(&x[i])
            .for_each(|(a, b)| *a += w * *b as f64);
        total += w;
    }
    m.iter_mut().for_each(|a| *a /= total.max(1e-12));
    m
}

/// `m += k (x − mean)(x − mean)ᵀ`
fn add_outer(m: &mut [f64], x: &[f32], mean: &[f64], k: f64) {
    let r: Vec<f64> = x.iter().zip(mean).map(|(a, b)| *a as f64 - b).collect();
    for (row, a) in m.chunks_mut(r.len()).zip(&r) {
        row.iter_mut().zip(&r).for_each(|(y, b)| *y += k * a * b);
    }
}

// ---- 振り分け --------------------------------------------------------------

/// 振り分けの設定
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PartitionOptions {
    /// 特徴を写す向きの数
    pub dims: usize,
    /// トラックの数の上限
    pub max_tracks: usize,
    /// トラックを 1 本増やす罰則(定理 4.4 の λ。音符 1 つあたりの散り方の減りと釣り合わせる)
    pub track_cost: f64,
    /// 学んだ散り方を、音符いくつ分の重みで信じるか(0 なら曲の中での決め直しをしない)
    pub prior_notes: f64,
    /// 音符の重みを、確率の何乗にするか(0 なら全部同じ重み)
    pub confidence: f64,
    /// 同時に始まる近い高さの音符を、同じトラックへ引き寄せる強さ
    pub cohesion: f64,
}

impl Default for PartitionOptions {
    fn default() -> Self {
        // 自分の曲 7 曲と自動生成 36 曲で決めた(調査文書 13.29 節)。確率の重みと和音の引き寄せは、
        // 曲の集まりごとに向きが揃わなかったので使わない
        PartitionOptions {
            dims: 4,
            max_tracks: 7,
            track_cost: 1.2,
            prior_notes: 1000.0,
            confidence: 0.0,
            cohesion: 0.0,
        }
    }
}

/// トラックの数 1 つ分の振り分け
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub k: usize,
    /// 音符 1 つあたりの、まとまりの中の散り方
    pub spread: f64,
    pub source: Vec<usize>,
}

/// 振り分けの結果
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partition {
    /// 音符ごとのトラックの番号(音符の多いトラックから順)
    pub source: Vec<usize>,
    pub count: usize,
    /// トラックの数ごとの振り分け(1 から。評価で数の選び方を確かめる用)
    pub levels: Vec<Level>,
}

impl Partition {
    /// トラックごとの音符(始まりの順)。始まりが終わりより後の音符・範囲外の高さの音符と、空のトラックは除く(定理 4.5)
    pub fn tracks(&self, notes: &[Note]) -> Vec<Vec<Note>> {
        let mut out = vec![Vec::new(); self.count];
        for (n, &z) in notes.iter().zip(&self.source) {
            if n.start < n.end && n.pitch <= 127 {
                out[z].push(*n);
            }
        }
        out.retain(|t| !t.is_empty());
        for t in &mut out {
            t.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
        }
        out
    }
}

fn dist2(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// 番号を、音符の多い順に詰めて付け直す
pub(crate) fn relabel(z: &mut [usize]) -> usize {
    let k = z.iter().max().map_or(0, |m| m + 1);
    let mut count = vec![(0usize, usize::MAX); k];
    for (i, &c) in z.iter().enumerate() {
        count[c].0 += 1;
        count[c].1 = count[c].1.min(i);
    }
    let mut order: Vec<usize> = (0..k).filter(|c| count[*c].0 > 0).collect();
    order.sort_by_key(|c| (std::cmp::Reverse(count[*c].0), count[*c].1));
    let mut new = vec![0usize; k];
    order.iter().enumerate().for_each(|(i, c)| new[*c] = i);
    z.iter_mut().for_each(|c| *c = new[*c]);
    order.len()
}

/// 細かいまとまり(k-means)を作り、散り方の増え方がいちばん小さい組から併合する(Ward 法)。
/// 乱数は使わない(同じ入力なら同じ結果)
fn merge_levels(x: &[Vec<f64>], w: &[f64], most: usize) -> Vec<Level> {
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    let dim = x[0].len();
    let mean = |ids: &mut dyn Iterator<Item = usize>| -> (Vec<f64>, f64) {
        let (mut m, mut c) = (vec![0f64; dim], 0f64);
        for i in ids {
            m.iter_mut().zip(&x[i]).for_each(|(a, b)| *a += w[i] * b);
            c += w[i];
        }
        m.iter_mut().for_each(|a| *a /= c.max(1e-12));
        (m, c)
    };
    // 始めの中心: 全体の平均にいちばん近い点から、今の中心からいちばん遠い点を順に取る
    let (center, _) = mean(&mut (0..n));
    let first = (0..n)
        .min_by(|a, b| dist2(&x[*a], &center).total_cmp(&dist2(&x[*b], &center)))
        .unwrap_or(0);
    let mut centers = vec![x[first].clone()];
    let mut far: Vec<f64> = x.iter().map(|v| dist2(v, &centers[0])).collect();
    while centers.len() < MICRO.min(n) {
        let of = |i: usize| far[i] * w[i].sqrt();
        let i = (0..n)
            .max_by(|a, b| of(*a).total_cmp(&of(*b)).then(b.cmp(a)))
            .unwrap_or(0);
        if far[i] <= 1e-9 {
            break;
        }
        centers.push(x[i].clone());
        for (f, v) in far.iter_mut().zip(x) {
            *f = f.min(dist2(v, &x[i]));
        }
    }
    let mut z = vec![0usize; n];
    for _ in 0..15 {
        z = budget::par_map(n, THREADS, |i| {
            (0..centers.len())
                .min_by(|a, b| dist2(&x[i], &centers[*a]).total_cmp(&dist2(&x[i], &centers[*b])))
                .unwrap_or(0)
        });
        for (k, c) in centers.iter_mut().enumerate() {
            let (m, count) = mean(&mut (0..n).filter(|i| z[*i] == k));
            if count > 0.0 {
                *c = m;
            }
        }
    }
    let mut nodes: Vec<(Vec<f64>, f64, Vec<usize>)> = (0..centers.len())
        .map(|k| {
            let (m, c) = mean(&mut (0..n).filter(|i| z[*i] == k));
            (m, c, vec![k])
        })
        .filter(|x| x.1 > 0.0)
        .collect();
    let total: f64 = w.iter().sum();
    let mut levels = Vec::new();
    loop {
        if nodes.len() <= most.max(1) {
            let mut label = vec![0usize; centers.len()];
            for (new, node) in nodes.iter().enumerate() {
                node.2.iter().for_each(|c| label[*c] = new);
            }
            let mut source: Vec<usize> = z.iter().map(|k| label[*k]).collect();
            let spread = (0..n)
                .map(|i| w[i] * dist2(&x[i], &nodes[source[i]].0))
                .sum::<f64>()
                / total;
            let k = relabel(&mut source);
            levels.push(Level { k, spread, source });
        }
        if nodes.len() <= 1 {
            break;
        }
        let mut best = (f64::MAX, 0, 1);
        for i in 0..nodes.len() {
            for j in i + 1..nodes.len() {
                let (a, b) = (nodes[i].1, nodes[j].1);
                let d = a * b / (a + b) * dist2(&nodes[i].0, &nodes[j].0);
                if d < best.0 {
                    best = (d, i, j);
                }
            }
        }
        let b = nodes.remove(best.2);
        let a = &mut nodes[best.1];
        let (wa, wb) = (a.1, b.1);
        for (p, q) in a.0.iter_mut().zip(&b.0) {
            *p = (*p * wa + q * wb) / (wa + wb);
        }
        a.1 += wb;
        a.2.extend(b.2);
    }
    levels.reverse();
    levels
}

/// 代表(平均・散り方・本数の割合)と割り当てを、交互に決め直す(定理 4.3)。
/// どちらの段も同じ目的関数を下げるだけなので、割り当てが変わらなくなって必ず止まる。返すのは、回ごとの目的関数の値
/// (`cohesion` を使う回は、引き寄せの分だけこの値からずれる)
fn alternate(
    traits: &[Vec<f32>],
    w: &[f64],
    model: &PartitionModel,
    near: &[Vec<usize>],
    opts: &PartitionOptions,
    z: &mut Vec<usize>,
) -> Vec<f64> {
    const D: usize = TRAITS;
    let prior = full(&model.within, D);
    let nu = opts.prior_notes;
    let total: f64 = w.iter().sum();
    let mut trace = Vec::new();
    for _ in 0..8 {
        let k = relabel(z);
        let mut mass = vec![0f64; k];
        z.iter().zip(w).for_each(|(c, w)| mass[*c] += w);
        let means: Vec<Vec<f64>> = (0..k)
            .map(|c| {
                average(
                    traits,
                    &mut (0..z.len()).filter(|i| z[*i] == c).map(|i| (i, w[i])),
                )
            })
            .collect();
        // 散り方: 学んだものを音符 nu 個分として、曲の中のものと合わせる
        let z_now = &z[..];
        let parts = budget::par_ranges(z.len(), THREADS, |r| {
            let mut m = vec![0f64; D * D];
            for i in r {
                add_outer(&mut m, &traits[i], &means[z_now[i]], w[i]);
            }
            m
        });
        let mut cov: Vec<f64> = prior.iter().map(|x| x * nu).collect();
        for p in parts {
            cov.iter_mut().zip(p).for_each(|(a, b)| *a += b);
        }
        cov.iter_mut().for_each(|x| *x /= total + nu);
        let l = cholesky(&cov, D);
        let li = invert_lower(&l, D);
        let log_det: f64 = (0..D).map(|i| 2.0 * l[i * D + i].ln()).sum();
        // 学んだ散り方からの外れ方 tr(cov⁻¹ · prior)
        let drift: f64 = (0..D)
            .map(|i| {
                let r = &li[i * D..(i + 1) * D];
                (0..D)
                    .map(|a| r[a] * (0..D).map(|b| prior[a * D + b] * r[b]).sum::<f64>())
                    .sum::<f64>()
            })
            .sum();
        let white = |x: &dyn Fn(usize) -> f64| -> Vec<f64> {
            (0..D)
                .map(|i| (0..=i).map(|j| li[i * D + j] * x(j)).sum())
                .collect()
        };
        let centers: Vec<Vec<f64>> = means.iter().map(|m| white(&|j| m[j])).collect();
        let cost: Vec<Vec<f64>> = budget::par_map(z.len(), THREADS, |i| {
            let x = white(&|j| traits[i][j] as f64);
            (0..k)
                .map(|c| 0.5 * dist2(&x, &centers[c]) - (mass[c].max(1e-9) / total).ln())
                .collect()
        });
        let pick = |c: &[f64]| {
            (0..k)
                .min_by(|a, b| c[*a].total_cmp(&c[*b]))
                .unwrap_or_default()
        };
        let mut new: Vec<usize> = cost.iter().map(|c| pick(c)).collect();
        if opts.cohesion > 0.0 {
            for _ in 0..2 {
                new = (0..z.len())
                    .map(|i| {
                        let mut c = cost[i].clone();
                        for j in &near[i] {
                            c[new[*j]] -= opts.cohesion / near[i].len() as f64;
                        }
                        pick(&c)
                    })
                    .collect();
            }
        }
        let fit: f64 = (0..z.len()).map(|i| w[i] * cost[i][new[i]]).sum();
        trace.push(fit + 0.5 * (total + nu) * log_det + 0.5 * nu * drift);
        if new == *z {
            break;
        }
        *z = new;
    }
    relabel(z);
    trace
}

/// 音符をトラックへ振り分ける。`traits` は [`traits_of`]、`probability` は音符ごとの確からしさ、
/// `notes` は始まりの順(同時に始まる音符を探すのに使う)
pub fn partition(
    traits: &[Vec<f32>],
    notes: &[Note],
    probability: &[f32],
    model: &PartitionModel,
    opts: &PartitionOptions,
) -> Partition {
    if traits.is_empty() {
        return Partition::default();
    }
    let dims = opts.dims.clamp(1, TRAITS);
    let a = model.projection(dims);
    let x: Vec<Vec<f64>> = traits
        .iter()
        .map(|t| {
            (0..dims)
                .map(|c| (0..TRAITS).map(|i| t[i] as f64 * a[i * dims + c]).sum())
                .collect()
        })
        .collect();
    let w: Vec<f64> = (0..traits.len())
        .map(|i| {
            let p = probability.get(i).copied().unwrap_or(1.0) as f64;
            p.clamp(1e-3, 1.0).powf(opts.confidence)
        })
        .collect();
    let near: Vec<Vec<usize>> = if opts.cohesion > 0.0 {
        let apart = |a: &Note, b: &Note| a.pitch.abs_diff(b.pitch);
        (0..notes.len())
            .map(|i| {
                let n = &notes[i];
                let from = notes.partition_point(|m| m.start <= n.start - TOGETHER);
                let to = notes.partition_point(|m| m.start < n.start + TOGETHER);
                (from..to)
                    .filter(|j| *j != i && n.pitch >= 45 && notes[*j].pitch >= 45)
                    .filter(|j| apart(n, &notes[*j]) <= 16)
                    .collect()
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut levels = merge_levels(&x, &w, opts.max_tracks);
    if opts.prior_notes > 0.0 {
        for l in &mut levels {
            if l.k > 1 {
                alternate(traits, &w, model, &near, opts, &mut l.source);
            }
        }
    }
    let cost = |l: &Level| l.spread + opts.track_cost * l.k as f64;
    let source = levels
        .iter()
        .min_by(|a, b| cost(a).total_cmp(&cost(b)))
        .map(|l| l.source.clone())
        .unwrap_or_default();
    Partition {
        count: source.iter().max().map_or(0, |m| m + 1),
        source,
        levels,
    }
}

// ---- 曲全体の処理 ----------------------------------------------------------

/// 曲全体の音と、骨組み(拍・小節)・候補の音符
pub struct Mix<'a> {
    pub mid: &'a [f32],
    /// (L − R) / 2。モノラルなら None
    pub side: Option<&'a [f32]>,
    pub sample_rate: f32,
    pub tuning_cents: f64,
    pub beats: &'a [f64],
    pub downbeats: &'a [f64],
    pub beats_per_bar: usize,
    /// 譜起こしのモデルが出した、緩い候補
    pub candidates: &'a [Note],
    /// 譜起こしのモデルの活性(曲全体の音・左右の差)
    pub mid_prior: Option<&'a PitchPrior>,
    pub side_prior: Option<&'a PitchPrior>,
    /// 譜起こしのモデルが普通の設定で起こした音符(終わりを決め直す手がかりの 1 つ。無ければ空)
    pub heard: &'a [Note],
}

/// 曲全体の音から起こした音符と、その振り分け
#[derive(Clone, Debug, Default)]
pub struct Transcription {
    /// 残した音符(始まりの順)
    pub notes: Vec<Note>,
    /// 終わりを決め直す前の音符(余韻まで伸びている)。[`Ends::Raw`] なら空。順は問わない
    pub ringing: Vec<Note>,
    /// 音符ごとの確からしさ
    pub probability: Vec<f32>,
    pub partition: Partition,
}

/// 振り分け方
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Splitter {
    /// 折り畳んだテンソルの手がかりを、決め打ちの物差しでまとめる([`crate::tensor_fold`])
    #[default]
    Folded,
    /// 学んだ散り方を、曲の中で決め直しながらまとめる([`partition`])
    Learned,
    /// ほかの曲の答えを使わず、曲の中の組から決めた重みと、何通りもの分け方の合意でまとめる([`crate::self_metric`])
    SelfMetric,
}

/// 音符を選ぶのに使う手がかり
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Evidence {
    /// 位相・倍音・譜起こしのモデルの活性([`crate::phase_carrier`])
    Phase,
    /// それに、フィルタによらない高さの確からしさ([`crate::homomorphic_pitch`])を足し、ウォブルの曲でも学んだ重みを使う。
    /// ウォブルの曲では良くなったが、SoundFont の混ざる普通の曲で悪くなる(調査文書 13.30・13.32 節)
    Homomorphic,
    /// `Homomorphic` と同じ手がかりで、SoundFont で鳴らした曲とベースが正弦波の曲も足して学んだ重み。倍音の無い音は、
    /// `Phase` で残るなら必ず残す([`crate::homomorphic_pitch::guarded_rescore`]、調査文書 13.33 節)
    #[default]
    Combined,
}

/// 音符の終わりの決め方
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ends {
    /// 候補の終わりのまま(余韻まで伸びている)。呼ぶ側で決め直す
    Raw,
    /// 振り分けた後に、鍵を離した時刻を探して決め直す([`crate::offset_knee`]、調査文書 13.32・13.33 節)。振り分けは変わらない
    #[default]
    AfterSplit,
    /// [`Ends::AfterSplit`] と同じだが、ベースのトラックだけは以前の決め方(`Raw` のときと同じ)のまま。どのトラックが
    /// ベースかはパートの割り当ての側で決まるので、戻すのは呼ぶ側(`glaux_mcp::recon::SongNotes::keep_bass`)
    AfterSplitKeepBass,
    /// 振り分ける前に決め直す(振り分けも、決め直した終わりを見る)
    BeforeSplit,
}

/// 候補を選び直し([`crate::phase_carrier`]・[`crate::inverse_render`])、トラックへ振り分ける。
/// 低い音を鳴らして選ぶ段(`inverse_render::choose_low_voice`)は、効き目を 1 曲でしか確かめられていないので通さない
pub fn transcribe(mix: &Mix, evidence: Evidence, ends: Ends, splitter: Splitter) -> Transcription {
    let grid = BarGrid::new(mix.beats, mix.downbeats, mix.beats_per_bar.max(1));
    let (sr, tuning) = (mix.sample_rate, mix.tuning_cents);
    if mix.mid.is_empty() || mix.candidates.is_empty() {
        return Transcription::default();
    }
    let field = PhaseField::new(mix.mid, mix.side, sr, tuning);
    let candidates = pc::propose(&field, mix.candidates);
    let cx = pc::Context {
        beats: mix.beats,
        mid: mix.mid_prior,
        side: mix.side_prior,
    };
    let base = pc::describe(&field, &candidates, &cx);
    let with_prior = mix.mid_prior.is_some();
    let plain = pc::EvidenceModel::builtin(with_prior);
    let mut x = base.clone();
    if evidence != Evidence::Phase {
        let homo = hp::HomomorphicPitchField::new(mix.mid, mix.side, sr, tuning);
        hp::extend_features(&homo, &candidates, &mut x);
    }
    let opts = pc::RefineOptions::default();
    let score = |model: &pc::EvidenceModel| {
        let p: Vec<f32> = x.iter().map(|x| model.probability(x)).collect();
        let q = rescore(&field, &candidates, &x, &p, &RescoreOptions::default()).probability;
        pc::refine_scored(&field, &candidates, &x, &q, &opts)
    };
    let mut kept = match evidence {
        Evidence::Phase => score(&plain),
        Evidence::Homomorphic => score(&hp::evidence_model(with_prior)),
        Evidence::Combined => {
            let full = hp::combined_model(with_prior);
            let (q, keep) = hp::guarded_rescore(&field, &candidates, (&base, &plain), (&x, &full));
            pc::refine_kept(&field, &candidates, &x, &q, &keep, &opts)
        }
    };
    let release = |notes: &[Note]| -> Vec<Note> {
        let cx = ok::Context {
            prior: mix.mid_prior,
            heard: mix.heard,
        };
        let model = ok::OffsetModel::builtin(with_prior);
        ok::refine_offsets(&field, notes, &cx, &model, ok::Rule::default())
    };
    let mut ringing = Vec::new();
    if ends == Ends::BeforeSplit {
        ringing.clone_from(&kept.notes);
        kept.notes = release(&kept.notes);
    }
    let tensor = tf::analyze(mix.mid, mix.side, sr, tuning, grid, &Default::default());
    let (cues, probability) = tf::sorted_cues(&tensor, &kept.notes, &kept.probability);
    let mut notes: Vec<Note> = cues.iter().map(|c| c.note).collect();
    let partition = match splitter {
        Splitter::Folded => {
            // 弾き直しは選び直しの段でつないであるので、ここではつながない(音符の数と順は変わらない)
            let opts = tf::RefineOptions {
                merge: false,
                ..Default::default()
            };
            let r = tf::refine_and_cluster_with_tensor(&tensor, &notes, &opts);
            Partition {
                source: r.source,
                count: r.sources,
                levels: Vec::new(),
            }
        }
        Splitter::Learned => partition(
            &traits_of(&field, &cues),
            &notes,
            &probability,
            &PartitionModel::builtin(),
            &Default::default(),
        ),
        Splitter::SelfMetric => {
            let r = sm::partition_with_self_metric(
                &sm::SongInput {
                    cues: &cues,
                    traits: &traits_of(&field, &cues),
                    places: &sm::places(&tensor, &cues),
                },
                &Default::default(),
            );
            Partition {
                source: r.source,
                count: r.count,
                levels: Vec::new(),
            }
        }
    };
    if matches!(ends, Ends::AfterSplit | Ends::AfterSplitKeepBass) {
        ringing.clone_from(&notes);
        notes = release(&notes);
    }
    Transcription {
        notes,
        ringing,
        probability,
        partition,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const SR: f32 = 48_000.0;

    fn note(start: f64, end: f64, pitch: u8) -> Note {
        Note {
            start,
            end,
            pitch,
            vel: 90,
        }
    }

    /// 倍音の比 `partials` の音を足す。`decay` は 1 秒あたりの減り方、`gain` は (左, 右)
    fn add(out: &mut [Vec<f32>; 2], n: &Note, partials: &[f64], decay: f64, gain: [f64; 2]) {
        let hz = 440.0 * 2f64.powf((n.pitch as f64 - 69.0) / 12.0);
        let (a, b) = ((n.start * SR as f64) as usize, (n.end * SR as f64) as usize);
        for i in a..b.min(out[0].len()) {
            let t = (i - a) as f64 / SR as f64;
            let fade = (t / 0.005).min(1.0) * ((n.end - n.start - t) / 0.01).clamp(0.0, 1.0);
            let env = fade * (-decay * t).exp();
            for (h, p) in partials.iter().enumerate() {
                let f = hz * (h + 1) as f64;
                for (c, g) in gain.iter().enumerate() {
                    // 左右で位相をずらすと、広がりのある音になる(同じ大きさでも)
                    let phase = if g < &0.0 { 1.3 * (h + 1) as f64 } else { 0.0 };
                    out[c][i] += (env * p * g.abs() * (TAU * f * t + phase).sin()) as f32;
                }
            }
        }
    }

    fn mid_side(x: &[Vec<f32>; 2]) -> (Vec<f32>, Vec<f32>) {
        let half = |s: f32| -> Vec<f32> {
            x[0].iter()
                .zip(&x[1])
                .map(|(l, r)| 0.5 * (l + s * r))
                .collect()
        };
        (half(1.0), half(-1.0))
    }

    fn grid(secs: f64) -> (Vec<f64>, Vec<f64>) {
        let beats: Vec<f64> = (0..=(secs / 0.5) as usize)
            .map(|i| i as f64 * 0.5)
            .collect();
        let downbeats = beats.iter().copied().step_by(4).collect();
        (beats, downbeats)
    }

    /// ピアノの和音(同時に鳴る 3 音)・ベース・広いパッド。(音, 音符と本当のトラック)
    fn band() -> ([Vec<f32>; 2], Vec<(Note, usize)>) {
        let secs = 24.0;
        let mut out = [
            vec![0f32; (secs * SR as f64) as usize],
            vec![0f32; (secs * SR as f64) as usize],
        ];
        let mut notes = Vec::new();
        let roots = [36u8, 41, 43, 38];
        for bar in 0..12 {
            let (t, root) = (bar as f64 * 2.0, roots[bar % 4]);
            for b in 0..4 {
                let n = note(t + b as f64 * 0.5, t + b as f64 * 0.5 + 0.4, root);
                add(&mut out, &n, &[0.5, 0.25, 0.12], 1.0, [0.5, 0.5]);
                notes.push((n, 0));
                for iv in [24, 28, 31] {
                    let s = t + b as f64 * 0.5 + 0.25;
                    let n = note(s, s + 0.2, root + iv);
                    let gain = [0.16, 0.05];
                    add(&mut out, &n, &[1.0, 0.7, 0.5, 0.4, 0.3], 8.0, gain);
                    notes.push((n, 1));
                }
            }
            for iv in [43, 48] {
                let n = note(t, t + 1.95, root + iv);
                add(&mut out, &n, &[1.0, 0.1], 0.0, [0.07, -0.07]);
                notes.push((n, 2));
            }
        }
        (out, notes)
    }

    #[test]
    fn piano_chords_bass_and_pad_become_three_tracks() {
        let (audio, truth) = band();
        let (mid, side) = mid_side(&audio);
        let (beats, downbeats) = grid(24.0);
        let g = BarGrid::new(&beats, &downbeats, 4);
        let notes: Vec<Note> = truth.iter().map(|t| t.0).collect();
        let field = PhaseField::new(&mid, Some(&side), SR, 0.0);
        let tensor = tf::analyze(&mid, Some(&side), SR, 0.0, g, &Default::default());
        let (cues, p) = tf::sorted_cues(&tensor, &notes, &vec![0.9; notes.len()]);
        let sorted: Vec<Note> = cues.iter().map(|c| c.note).collect();
        let traits = traits_of(&field, &cues);
        assert!(traits.iter().all(|t| t.len() == TRAITS));
        let r = partition(
            &traits,
            &sorted,
            &p,
            &PartitionModel::builtin(),
            &Default::default(),
        );
        let label = |n: &Note| {
            truth
                .iter()
                .find(|t| t.0.pitch == n.pitch && t.0.start == n.start)
                .map(|t| t.1)
        };
        // 3 本に分けた振り分けは、本当のトラックと完全に同じ(同時に鳴る和音の 3 音も離れない)
        let three = &r.levels[2].source;
        let mut pairs: Vec<_> = sorted.iter().map(label).zip(three).collect();
        pairs.sort_unstable();
        pairs.dedup();
        assert_eq!(pairs.len(), 3, "{pairs:?}");
        // 数を自分で選んでも、違うトラックは混ざらない。和音のいちばん下の音はベースの第 4 倍音と同じ高さで、
        // 倍音の並びが変わって聞こえるので、別の 1 本に割れることがある(数え過ぎは 1 本まで)
        assert!((3..=4).contains(&r.count), "{}", r.count);
        for t in r.tracks(&sorted) {
            assert!(t.iter().all(|n| label(n) == label(&t[0])));
        }
    }

    #[test]
    fn removing_the_percussive_layer_keeps_the_harmonics() {
        let secs = 4.0;
        let mut x = [
            vec![0f32; (secs * SR as f64) as usize],
            vec![0f32; (secs * SR as f64) as usize],
        ];
        let tone = note(0.0, secs, 60);
        add(&mut x, &tone, &[0.4, 0.2, 0.1], 0.0, [0.5, 0.5]);
        let clean = x[0].clone();
        // 拍ごとに、全部の帯域の短い音
        let mut seed = 1u32;
        for k in 0..8 {
            let at = (k as f64 * 0.5 * SR as f64) as usize;
            for i in 0..1200 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let r = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                x[0][at + i] += 0.6 * r * (-(i as f32) / 240.0).exp();
            }
        }
        let layers = crate::separate::hpss_channels(&[&x[0]]);
        let field = |v: &[f32]| PhaseField::new(v, None, SR, 0.0);
        let (mixed, harmonic, clean) = (field(&x[0]), field(&layers[0].harmonic), field(&clean));
        // 打点の直後の調波の割合は上がり(定理 4.1)、打点から離れた所の音の大きさは変わらない
        let hit = mixed.frame(1.0)..mixed.frame(1.03);
        assert!(harmonic.harmonicity(&hit, 60) > mixed.harmonicity(&hit, 60));
        let steady = clean.frame(1.2)..clean.frame(1.4);
        for h in [60, 72, 79] {
            let gap = 10.0 * (harmonic.mean(&steady, h) / clean.mean(&steady, h)).log10();
            assert!(gap.abs() < 1.0, "{h}: {gap}");
        }
    }

    #[test]
    fn the_harmonic_shape_does_not_depend_on_loudness() {
        // 定理 4.2: 同じ音色なら、大きさが違っても倍音の並びの特徴は同じ
        let mut x = [vec![0f32; 96_000], vec![0f32; 96_000]];
        let (a, b) = (note(0.2, 0.7, 60), note(1.2, 1.7, 60));
        add(&mut x, &a, &[0.4, 0.2, 0.1, 0.05], 0.0, [0.5, 0.5]);
        add(&mut x, &b, &[0.4, 0.2, 0.1, 0.05], 0.0, [0.2, 0.2]);
        let (beats, downbeats) = grid(2.0);
        let g = BarGrid::new(&beats, &downbeats, 4);
        let field = PhaseField::new(&x[0], None, SR, 0.0);
        let tensor = tf::analyze(&x[0], None, SR, 0.0, g, &Default::default());
        let (cues, _) = tf::sorted_cues(&tensor, &[b, a], &[0.5, 0.9]);
        assert_eq!(cues[0].note.start, 0.2);
        let t = traits_of(&field, &cues);
        for k in 11..14 {
            assert!((t[0][k] - t[1][k]).abs() < 0.1, "{k}: {:?}", (&t[0], &t[1]));
        }
        // 大きさそのものは違う
        assert!((t[0][17] - t[1][17]).abs() > 0.4);
    }

    /// 違う平均を持つ 3 つのまとまりの、作り物の特徴
    fn clouds(n: usize, apart: f32) -> (Vec<Vec<f32>>, Vec<usize>) {
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed as f32 / u32::MAX as f32 - 0.5
        };
        (0..n)
            .map(|i| {
                let t = i % 3;
                let mut v: Vec<f32> = (0..TRAITS).map(|_| noise()).collect();
                v[t] += apart;
                v[3 + t] += apart;
                (v, t)
            })
            .unzip()
    }

    #[test]
    fn alternating_never_raises_the_objective() {
        // 定理 4.3: どの回も目的関数は上がらず、有限回で止まる
        let (x, truth) = clouds(300, 1.0);
        let label: Vec<Option<usize>> = truth.iter().map(|t| Some(*t)).collect();
        let model = PartitionModel::fit(&[Labeled {
            traits: &x,
            label: &label,
        }]);
        // わざと悪い割り当てから始める
        let mut z: Vec<usize> = (0..300).map(|i| (i / 7) % 3).collect();
        let w = vec![1.0; 300];
        let trace = alternate(&x, &w, &model, &[], &Default::default(), &mut z);
        assert!(trace.len() > 1);
        for p in trace.windows(2) {
            assert!(p[1] <= p[0] + 1e-6 * p[0].abs(), "{trace:?}");
        }
    }

    #[test]
    fn the_number_of_tracks_is_recovered() {
        // 定理 4.4: はっきり離れたまとまりなら、数え過ぎも潰し過ぎもしない
        let (x, truth) = clouds(300, 3.0);
        let label: Vec<Option<usize>> = truth.iter().map(|t| Some(*t)).collect();
        let model = PartitionModel::fit(&[Labeled {
            traits: &x,
            label: &label,
        }]);
        let notes: Vec<Note> = (0..300)
            .map(|i| note(i as f64 * 0.1, i as f64 * 0.1 + 0.1, 60))
            .collect();
        let r = partition(&x, &notes, &[], &model, &Default::default());
        assert_eq!(r.count, 3);
        for (a, b) in [(0, 3), (1, 4), (2, 5)] {
            assert_eq!(r.source[a], r.source[b]);
        }
        assert_eq!(r, partition(&x, &notes, &[], &model, &Default::default()));
        // 重みや結束を使っても壊れない
        let o = PartitionOptions {
            confidence: 1.0,
            cohesion: 1.0,
            ..Default::default()
        };
        assert_eq!(partition(&x, &notes, &vec![0.5; 300], &model, &o).count, 3);
    }

    #[test]
    fn tracks_are_always_sound() {
        // 定理 4.5: 使えない音符・空のトラックは出さず、音符を増やさない
        let notes = [
            note(1.0, 2.0, 60),
            note(0.0, 0.5, 62),
            note(3.0, 3.0, 64),
            note(4.0, 5.0, 200),
        ];
        let p = Partition {
            source: vec![0, 0, 1, 2],
            count: 3,
            levels: Vec::new(),
        };
        let t = p.tracks(&notes);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].len(), 2);
        assert!(t[0][0].start < t[0][1].start);
    }

    #[test]
    fn eigenvectors_rebuild_the_matrix() {
        let n = 6;
        let a: Vec<f64> = (0..n * n)
            .map(|i| {
                let (r, c) = ((i / n) as f64, (i % n) as f64);
                1.0 / (1.0 + r + c) + if r == c { r } else { 0.0 }
            })
            .collect();
        let (w, v) = eigen(a.clone(), n);
        for r in 0..n {
            for c in 0..n {
                let x: f64 = (0..n).map(|k| v[r * n + k] * w[k] * v[c * n + k]).sum();
                assert!((x - a[r * n + c]).abs() < 1e-9);
            }
        }
        let li = invert_lower(&cholesky(&a, n), n);
        for r in 0..n {
            for c in 0..n {
                // L⁻¹ A L⁻ᵀ = I
                let x: f64 = (0..n * n)
                    .map(|k| li[r * n + k / n] * a[k] * li[c * n + k % n])
                    .sum();
                assert!((x - f64::from(u8::from(r == c))).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn the_whole_song_goes_through_in_mono_and_when_empty() {
        let (audio, truth) = band();
        let (mid, side) = mid_side(&audio);
        let (beats, downbeats) = grid(24.0);
        let candidates: Vec<Note> = truth.iter().map(|t| t.0).collect();
        let ways = [
            (Evidence::Combined, Ends::AfterSplit, Splitter::Folded),
            (Evidence::Phase, Ends::Raw, Splitter::Learned),
            (
                Evidence::Combined,
                Ends::AfterSplitKeepBass,
                Splitter::Folded,
            ),
            (Evidence::Homomorphic, Ends::BeforeSplit, Splitter::Folded),
            (Evidence::Phase, Ends::AfterSplit, Splitter::SelfMetric),
        ];
        for (side, how) in [Some(&side[..]), None]
            .into_iter()
            .flat_map(|s| ways.map(|w| (s, w)))
        {
            let mix = Mix {
                mid: &mid,
                side,
                sample_rate: SR,
                tuning_cents: 0.0,
                beats: &beats,
                downbeats: &downbeats,
                beats_per_bar: 4,
                candidates: &candidates,
                mid_prior: None,
                side_prior: None,
                heard: &[],
            };
            let r = transcribe(&mix, how.0, how.1, how.2);
            assert!(!r.notes.is_empty());
            assert_eq!(r.notes.len(), r.partition.source.len());
            assert_eq!(r.notes.len(), r.probability.len());
            let tracks = r.partition.tracks(&r.notes);
            assert_eq!(tracks.iter().map(Vec::len).sum::<usize>(), r.notes.len());
            let empty = Mix {
                candidates: &[],
                ..mix
            };
            assert!(transcribe(&empty, how.0, how.1, how.2).notes.is_empty());
        }
    }
}
