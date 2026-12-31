//! 起こした音符の終わり(鍵を離した時刻)を、音の減り方の折れ点・位相の揃い具合・譜起こしのモデルの活性から決め直す
//! (曲から起こす機能。調査文書 13.32・13.33 節)。
//!
//! 入力は曲全体の音(と、左右の差)だけ。候補の音符の終わりは余韻まで伸びているので、
//! 「まだ鳴らしている」区間と「離した後」の区間に分ける時刻を音符ごとに探す。
//!
//! 処理は `proofs/GlauxTheory/OffsetKnee.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 7.1 | 2 本の直線の当てはめの残りが 0 になる分け方は、離した時刻だけ | [`release_knee`] |
//! | 7.2 | 直接音 → 余韻の揃い具合の段差も 1 つに決まる | [`coherence_step`] |
//! | 7.3 | 次の同じ高さの音符・範囲の終わりを超えず、必ず正の長さが残る | [`safe_clamp`] |
//! | 7.4 | 余韻を除けば、短い音が長い音に化けた「長短」の組は消える | [`refine_offsets`](評価は `recon_eval --offsets`) |
//! | 7.5 | 選ぶ → 決め直す → 分けるのどれを通っても、音符は壊れず、増えない | [`crate::track_partition::transcribe`] |
//!
//! 7.1・7.2 は、音が 1 つだけのときの性質。曲ではほかの音が重なり、離しても減り方の変わらない音(撥弦など)もあるので、
//! どちらの分け方も**単独では、普通の曲で今までの決め方に及ばなかった**。そこで、フレームごとに「まだ鳴らしている」確率を、
//! 2 つの当てはめの結果とそのほかの手がかりから出し([`OffsetModel`])、
//! 「前は鳴っている・後は離した」の対数尤度の和がいちばん大きい分け方を採る([`Rule::Evidence`])。
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::notefit::Note;
use crate::phase_carrier::{EvidenceModel, PhaseField, PitchPrior};
use std::ops::Range;

/// 同時に使うスレッドの上限
const THREADS: usize = 8;
/// 終わりを探す範囲(フレーム。1 フレーム約 10.7ms で、約 3.2 秒)
const WINDOW: usize = 300;
/// 音符の最短の長さ(秒)
pub const MIN_SECS: f64 = 0.03;

// ---- 定理 7.1: 折れ点 ------------------------------------------------------

/// 2 本の直線の折れ点
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Knee {
    /// 折れ点の番号(前後の両方の区間に入れる)
    pub at: usize,
    /// 前・後の傾き(1 点あたり)
    pub before: f32,
    pub after: f32,
    /// 当てはめの残り(2 乗和)
    pub error: f32,
}

/// 番号 0, 1, … の値の、区間ごとの直線の当てはめを O(1) で出すための累積和
struct Line {
    sum: Vec<[f64; 4]>,
}

impl Line {
    fn new(y: &[f32]) -> Line {
        let mut s = [0f64; 4];
        let mut sum = vec![s];
        for (i, y) in y.iter().enumerate() {
            let (x, y) = (i as f64, *y as f64);
            for (a, b) in s.iter_mut().zip([x * x, y, x * y, y * y]) {
                *a += b;
            }
            sum.push(s);
        }
        Line { sum }
    }

    /// 区間 `r` の (残りの 2 乗和, 傾き)
    fn fit(&self, r: Range<usize>) -> (f64, f64) {
        let n = r.len() as f64;
        let d: [f64; 4] = std::array::from_fn(|i| self.sum[r.end][i] - self.sum[r.start][i]);
        let mx = 0.5 * (r.start + r.end - 1) as f64;
        let my = d[1] / n;
        let xx = d[0] - n * mx * mx;
        let xy = d[2] - n * mx * my;
        let yy = d[3] - n * my * my;
        let slope = if xx > 1e-9 { xy / xx } else { 0.0 };
        ((yy - slope * xy).max(0.0), slope)
    }
}

/// 大きさ(dB)の列を 2 本の直線で説明する分け方のうち、後ろの方が急に減り、残りがいちばん小さいもの(定理 7.1)。
/// 後ろの方が急に減る分け方が無ければ None
pub fn release_knee(y: &[f32]) -> Option<Knee> {
    let line = Line::new(y);
    (2..y.len().saturating_sub(2))
        .filter_map(|k| {
            let (e1, before) = line.fit(0..k + 1);
            let (e2, after) = line.fit(k..y.len());
            (after < before - 1e-6).then_some((e1 + e2, k, before, after))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(e, at, before, after)| Knee {
            at,
            before: before as f32,
            after: after as f32,
            error: e as f32,
        })
}

// ---- 定理 7.2: 直接音 → 余韻の段差 -----------------------------------------

/// 2 つの平らな値の段差
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// 後ろの区間の頭の番号
    pub at: usize,
    pub before: f32,
    pub after: f32,
}

/// 揃い具合の列を、前より後ろが低い 2 つの平均で説明する分け方のうち、残りの 2 乗和がいちばん小さいもの(定理 7.2)。
/// 下がる所が無ければ None
pub fn coherence_step(x: &[f32]) -> Option<Step> {
    let n = x.len();
    let total: f64 = x.iter().map(|v| *v as f64).sum();
    let mut head = 0f64;
    let mut best: Option<(f64, Step)> = None;
    for k in 1..n {
        head += x[k - 1] as f64;
        let (a, b) = (head / k as f64, (total - head) / (n - k) as f64);
        // 残りの減り方(全体を 1 つの平均で説明したときから)。大きいほど残りが小さい
        let gain = (k * (n - k)) as f64 / n as f64 * (a - b) * (a - b);
        if a > b + 1e-9 && best.is_none_or(|x| gain > x.0) {
            let step = Step {
                at: k,
                before: a as f32,
                after: b as f32,
            };
            best = Some((gain, step));
        }
    }
    best.map(|x| x.1)
}

// ---- 定理 7.3: 安全な収め方 ------------------------------------------------

/// 見積もった終わりを `[start + min_dur, limit]` に収める。`limit` は、同じ高さの次の音符の頭と探す範囲の終わりの早い方。
/// 最短の長さを取れないほど次の音符が近ければ `limit` で切り、`limit` が始まりより後でなければ最短の長さにする
pub fn safe_clamp(start: f64, raw: f64, min_dur: f64, limit: f64) -> f64 {
    if start + min_dur <= limit {
        if raw.is_nan() {
            return limit;
        }
        raw.min(limit).max(start + min_dur)
    } else if start < limit {
        limit
    } else {
        start + min_dur
    }
}

// ---- 音符ごとの曲線と手がかり ----------------------------------------------

/// 終わりを探す材料(曲全体の音から求めたものだけ)
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// 譜起こしのモデルの活性。無ければ、その手がかりを使わない重みで決める
    pub prior: Option<&'a PitchPrior>,
    /// 譜起こしのモデルが普通の設定で起こした音符(終わりは減り方で決め直したもの)
    pub heard: &'a [Note],
}

/// フレームごとの手がかりの数([`FEATURES`])
pub const CUES: usize = 18;
/// フレームごとの手がかりの名前
pub const FEATURES: [&str; CUES] = [
    "これまでの最大からの減り",
    "立ち上がりの山からの減り",
    "傾き",
    "傾きの折れ",
    "位相の揃い具合",
    "左右の揃い具合",
    "モデルの続き",
    "モデルの続きの、最大からの減り",
    "モデルの続きの傾き",
    "基音の、最大からの減り",
    "高さ",
    "始まりからの時間",
    "普通の設定で起こした音符の終わり",
    "次の音符の頭",
    "1 オクターブ以内の次の音符の頭",
    "2 直線の折れ点(定理 7.1)",
    "位相の揃い具合の段差(定理 7.2)",
    "モデルの続きの段差",
];
/// 譜起こしのモデルの活性から求める手がかりの番号
const PRIOR_CUES: [usize; 4] = [6, 7, 8, 17];

/// 音符 1 つの、始まりからの曲線
struct Curves {
    /// 6 つの部分音を合わせた大きさ・基音の大きさ(dB)
    level: Vec<f32>,
    fundamental: Vec<f32>,
    coherence: Vec<f32>,
    spatial: Vec<f32>,
    prior: Vec<f32>,
    /// 探す範囲の終わり(同じ高さの次の音符まで)
    end: usize,
}

/// 音符の周り(同じ高さの次の音符・ほかの音符の頭・普通の設定で起こした終わり)。始まりからの秒
#[derive(Clone, Copy, Debug)]
struct Around {
    same: f64,
    any: f64,
    octave: f64,
    heard: Option<f64>,
}

/// 音符ごとの周りを求める
fn surroundings(notes: &[Note], heard: &[Note]) -> Vec<Around> {
    const FAR: f64 = 99.0;
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|a, b| notes[*a].start.total_cmp(&notes[*b].start));
    let starts: Vec<f64> = order.iter().map(|i| notes[*i].start).collect();
    let mut same: Vec<Vec<f64>> = vec![Vec::new(); 256];
    order
        .iter()
        .for_each(|i| same[notes[*i].pitch as usize].push(notes[*i].start));
    let mut by_pitch: Vec<Vec<&Note>> = vec![Vec::new(); 256];
    heard
        .iter()
        .for_each(|n| by_pitch[n.pitch as usize].push(n));
    notes
        .iter()
        .map(|n| {
            let from = starts.partition_point(|s| *s < n.start + 0.05);
            let later = |j: usize| starts[j] - n.start;
            let gap = |m: &&&Note| (m.start - n.start).abs();
            let same = &same[n.pitch as usize];
            let next = same.partition_point(|s| *s <= n.start + 1e-9);
            Around {
                same: same.get(next).map_or(FAR, |s| s - n.start),
                any: starts.get(from).map_or(FAR, |s| s - n.start),
                octave: (from..order.len())
                    .take_while(|j| later(*j) < 3.2)
                    .find(|j| notes[order[*j]].pitch.abs_diff(n.pitch) <= 12)
                    .map_or(FAR, later),
                heard: by_pitch[n.pitch as usize]
                    .iter()
                    .filter(|m| gap(m) <= 0.05)
                    .min_by(|a, b| gap(a).total_cmp(&gap(b)))
                    .map(|m| m.end - n.start),
            }
        })
        .collect()
}

/// 番号 `t + d` の値(端の外は端の値)
fn near(x: &[f32], t: usize, d: isize) -> f32 {
    let i = (t as isize + d).clamp(0, x.len() as isize - 1);
    x[i as usize]
}

/// 番号ごとの、そこまでの最大からの減り
fn fall(x: &[f32]) -> Vec<f32> {
    let mut top = f32::MIN;
    x.iter()
        .map(|v| {
            top = top.max(*v);
            top - v
        })
        .collect()
}

impl Curves {
    fn new(field: &PhaseField, n: &Note, around: &Around, prior: Option<&PitchPrior>) -> Curves {
        let t0 = field.frame(n.start);
        let p = n.pitch as usize;
        let all = t0..t0 + WINDOW;
        Curves {
            level: all.clone().map(|t| field.harmonic_db(t, p)).collect(),
            fundamental: all.clone().map(|t| field.db(t, p)).collect(),
            coherence: all.clone().map(|t| field.local_coherence(t, p)).collect(),
            spatial: all.map(|t| field.spatial_coherence(t, p)).collect(),
            prior: match prior {
                Some(x) => (0..WINDOW)
                    .map(|k| x.sustain(n.start + k as f64 * field.hop, n.pitch))
                    .collect(),
                None => vec![0.0; WINDOW],
            },
            end: ((around.same / field.hop) as usize).clamp(4, WINDOW),
        }
    }

    /// 大きさがこれまでの最大から `db` 下がるまで(次の音符まで)の長さ
    fn reach(&self, db: f32) -> usize {
        let fall = fall(&self.level);
        let k = (3..WINDOW).find(|t| fall[*t] > db);
        k.map_or(WINDOW, |k| k + 1).min(self.end)
    }

    /// 2 直線の折れ点(定理 7.1)。12dB 下がる所までで探す(その先は、余韻と床の折れ点が混ざる)
    fn knee(&self) -> Option<usize> {
        let hi = self.reach(12.0).max(self.end.min(10));
        release_knee(self.level.get(3..hi)?).map(|k| k.at + 3)
    }

    /// 段差(定理 7.2)。20dB 下がる所までで探す
    fn step(&self, x: &[f32]) -> Option<usize> {
        let hi = self.reach(20.0).max(self.end.min(10));
        coherence_step(x.get(2..hi)?).map(|k| k.at + 2)
    }

    /// フレームごとの手がかり([`FEATURES`] の並び)
    fn cues(&self, n: &Note, around: &Around, hop: f64) -> Vec<[f32; CUES]> {
        let l = &self.level;
        let smooth: Vec<f32> = (0..WINDOW)
            .map(|t| (near(l, t, -1) + l[t] + near(l, t, 1)) / 3.0)
            .collect();
        let peak = l[..9].iter().copied().fold(f32::MIN, f32::max);
        let (drop, low, quiet) = (fall(l), fall(&self.fundamental), fall(&self.prior));
        // 時刻 `at`(始まりからの秒)まで、あと 50ms いくつ分か
        let until = |at: Option<f64>, t: usize, far: f32| -> f32 {
            at.map_or(5.0, |x| {
                (((x - t as f64 * hop) / 0.05) as f32).clamp(-far, 4.0)
            })
        };
        let frames = |k: Option<usize>| k.map(|k| k as f64 * hop);
        let knee = frames(self.knee());
        let step = frames(self.step(&self.coherence));
        let fade = frames(self.step(&self.prior));
        (0..self.end)
            .map(|t| {
                [
                    drop[t],
                    peak - l[t],
                    near(l, t, 3) - near(l, t, -3),
                    (near(&smooth, t, -1)
                        - near(&smooth, t, -6)
                        - (near(&smooth, t, 6) - near(&smooth, t, 1)))
                        / 5.0,
                    self.coherence[t],
                    self.spatial[t],
                    self.prior[t],
                    quiet[t],
                    near(&self.prior, t, 3) - near(&self.prior, t, -3),
                    low[t],
                    n.pitch as f32,
                    (((t + 2) as f64 * hop) as f32).log2(),
                    until(around.heard, t, 4.0),
                    until(Some(around.any), t, 3.0),
                    until(Some(around.octave), t, 3.0),
                    until(knee, t, 4.0),
                    until(step, t, 4.0),
                    until(fade, t, 4.0),
                ]
            })
            .collect()
    }
}

// ---- 重み ------------------------------------------------------------------

/// フレームごとに「まだ鳴らしている」確率を出す重み(手がかりごとの折れ線の和)
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OffsetModel(EvidenceModel);

/// 学習の 1 行: 手がかりと、まだ鳴らしていたか
pub type Example = ([f32; CUES], bool);

impl OffsetModel {
    /// 同梱の重み。譜起こしのモデルの活性がある場合・無い場合の 2 つ(学ばせ方は調査文書 13.32 節)
    pub fn builtin(with_prior: bool) -> OffsetModel {
        let json = include_str!("../data/offset_evidence.json");
        let [with, without]: [OffsetModel; 2] = serde_json::from_str(json).unwrap_or_default();
        if with_prior {
            with
        } else {
            without
        }
    }

    /// 終わりの分かっている音符のフレームから学ぶ
    pub fn fit(rows: &[Example]) -> OffsetModel {
        let rows: Vec<(&[f32], bool)> = rows.iter().map(|r| (&r.0[..], r.1)).collect();
        OffsetModel(EvidenceModel::fit(&rows, &[]))
    }

    /// 譜起こしのモデルの活性を使わない重み
    pub fn fit_without_prior(rows: &[Example]) -> OffsetModel {
        let mut rows = rows.to_vec();
        for r in &mut rows {
            PRIOR_CUES.iter().for_each(|i| r.0[*i] = 0.0);
        }
        OffsetModel::fit(&rows)
    }
}

/// 学習に使うフレームを集める(評価の側で使う)。`secs` は音符ごとの正解の長さ(分からなければ None)。
/// 1 音符から、終わりの前後を中心に最大 24 フレーム
pub fn examples(
    field: &PhaseField,
    notes: &[Note],
    secs: &[Option<f64>],
    cx: &Context,
) -> Vec<Example> {
    if field.frames < 16 {
        return Vec::new();
    }
    let around = surroundings(notes, cx.heard);
    budget::par_map(notes.len(), THREADS, |i| {
        let Some(len) = secs.get(i).copied().flatten() else {
            return Vec::new();
        };
        let c = Curves::new(field, &notes[i], &around[i], cx.prior);
        let x = c.cues(&notes[i], &around[i], field.hop);
        let at = len / field.hop;
        let half = (0.8 * at).max(8.0) + 6.0;
        let pick: Vec<usize> = (3..x.len())
            .filter(|t| (*t as f64 - at).abs() < half)
            .collect();
        let n = pick.len().min(24);
        (0..n)
            .map(|k| pick[k * pick.len() / n])
            .map(|t| (x[t], (t as f64) < at))
            .collect()
    })
    .concat()
}

// ---- 終わりの決め直し ------------------------------------------------------

/// 終わりの決め方
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    /// すべての手がかりから出した確率で、2 つの区間に分ける
    #[default]
    Evidence,
    /// 大きさの 2 直線の折れ点だけ(定理 7.1)
    Knee,
    /// 位相の揃い具合の段差だけ(定理 7.2)
    Coherence,
    /// 大きさがこれまでの最大から 6dB 下がった所
    Drop,
}

/// 音符の終わりを決め直す(始まり・高さ・数・順は変えない)。同じ高さの次の音符とは重ならない(定理 7.3)。
/// 元の終わりより長くなることもある
pub fn refine_offsets(
    field: &PhaseField,
    notes: &[Note],
    cx: &Context,
    model: &OffsetModel,
    rule: Rule,
) -> Vec<Note> {
    let around = surroundings(notes, cx.heard);
    let song = field.frames as f64 * field.hop;
    budget::par_map(notes.len(), THREADS, |i| {
        let mut n = notes[i];
        let next = n.start + around[i].same;
        if field.frames < 16 {
            n.end = safe_clamp(n.start, n.end, MIN_SECS, next);
            return n;
        }
        let c = Curves::new(field, &n, &around[i], cx.prior);
        let cut = match rule {
            Rule::Evidence => {
                let (mut sum, mut best) = (0f32, (f32::MIN, c.end));
                for (t, x) in c.cues(&n, &around[i], field.hop).iter().enumerate().skip(3) {
                    // ここより前で終える(t = 3 なら、初めの 3 フレームだけ)
                    if sum > best.0 {
                        best = (sum, t);
                    }
                    sum += model.0.score(x);
                }
                if sum > best.0 {
                    best = (sum, c.end);
                }
                best.1
            }
            Rule::Knee => c.knee().unwrap_or(c.reach(12.0)),
            Rule::Coherence => c.step(&c.coherence).unwrap_or(c.reach(20.0)),
            Rule::Drop => c.reach(6.0),
        };
        let raw = n.start + cut as f64 * field.hop;
        // 探す範囲の終わりまで鳴っていれば、その先は候補の終わりのまま
        let raw = if cut >= WINDOW { raw.max(n.end) } else { raw };
        n.end = safe_clamp(
            n.start,
            raw,
            MIN_SECS,
            next.min(song.max(n.start + MIN_SECS)),
        );
        n
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const SR: f64 = 48_000.0;

    fn note(start: f64, end: f64, pitch: u8) -> Note {
        Note {
            start,
            end,
            pitch,
            vel: 90,
        }
    }

    /// 決まった並びの雑音(−1〜1)
    fn noise(seed: u64, n: usize) -> Vec<f32> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 40) as f32 / (1u64 << 23) as f32 - 1.0
            })
            .collect()
    }

    /// 倍音のある音。`decay` は鳴らしている間の、1 秒あたりの減り(dB)
    fn tone(out: &mut [f32], n: &Note, decay: f64) {
        let hz = 440.0 * 2f64.powf((n.pitch as f64 - 69.0) / 12.0);
        let (a, b) = ((n.start * SR) as usize, (n.end * SR) as usize);
        for (i, s) in out.iter_mut().enumerate().take(b).skip(a) {
            let t = (i - a) as f64 / SR;
            let edge = (t / 0.004)
                .min((n.end - n.start - t) / 0.008)
                .clamp(0.0, 1.0);
            let x: f64 = (1..=8)
                .map(|h| (TAU * hz * h as f64 * t).sin() / h as f64)
                .sum();
            *s += (0.2 * edge * 10f64.powf(-decay * t / 20.0) * x) as f32;
        }
    }

    /// 部屋の響きを足す: 届く時刻も符号もばらばらの、音のコピーの和。`rt` は 60dB 減るまでの秒
    fn reverb(dry: &[f32], rt: f64, wet: f32) -> Vec<f32> {
        let mut out = dry.to_vec();
        let taps = 1500;
        let r = noise(7, taps * 2);
        for k in 0..taps {
            let at = 0.012 + (k as f64 + 0.5 * r[2 * k] as f64) / taps as f64 * rt;
            let g = wet * r[2 * k + 1] * 10f32.powf((-3.0 * at / rt) as f32);
            let d = (at * SR) as usize;
            for (o, x) in out[d..].iter_mut().zip(dry) {
                *o += g * x;
            }
        }
        out
    }

    fn silence(secs: f64) -> Vec<f32> {
        vec![0.0; (secs * SR) as usize]
    }

    fn field(x: &[f32]) -> PhaseField {
        PhaseField::new(x, None, SR as f32, 0.0)
    }

    fn refine(f: &PhaseField, notes: &[Note], rule: Rule) -> Vec<Note> {
        let model = OffsetModel::builtin(false);
        refine_offsets(f, notes, &Context::default(), &model, rule)
    }

    #[test]
    fn the_knee_of_two_lines_is_found_exactly() {
        for (at, before, after) in [
            (5usize, -0.1f32, -2.0f32),
            (40, -0.3, -0.9),
            (57, 0.0, -4.0),
        ] {
            let y: Vec<f32> = (0..64)
                .map(|i| {
                    let (i, k) = (i as f32, at as f32);
                    before * i.min(k) + after * (i - k).max(0.0)
                })
                .collect();
            let k = release_knee(&y).expect("折れ点がある");
            assert_eq!(k.at, at);
            assert!((k.before - before).abs() < 1e-3 && (k.after - after).abs() < 1e-3);
            assert!(k.error < 1e-3, "{}", k.error);
        }
    }

    #[test]
    fn a_noisy_knee_is_found_within_two_frames() {
        let r = noise(3, 80);
        let y: Vec<f32> = (0..80)
            .map(|i| -0.05 * i.min(30) as f32 - 1.0 * (i as f32 - 30.0).max(0.0) + 0.5 * r[i])
            .collect();
        let k = release_knee(&y).expect("折れ点がある").at;
        assert!(k.abs_diff(30) <= 2, "{k}");
    }

    #[test]
    fn a_curve_without_a_faster_release_has_no_knee() {
        // まっすぐな減り・だんだん緩くなる減り・短すぎる列には、離した時刻の手がかりが無い
        let straight: Vec<f32> = (0..40).map(|i| -0.5 * i as f32).collect();
        assert_eq!(release_knee(&straight), None);
        let easing: Vec<f32> = (0..40).map(|i| -20.0 * (i as f32).sqrt()).collect();
        assert_eq!(release_knee(&easing), None);
        assert_eq!(release_knee(&[]), None);
        assert_eq!(release_knee(&[0.0, -1.0, -5.0]), None);
    }

    #[test]
    fn the_coherence_step_is_found_exactly() {
        for at in [1usize, 12, 39] {
            let x: Vec<f32> = (0..40).map(|i| if i < at { 0.98 } else { 0.4 }).collect();
            let s = coherence_step(&x).expect("段差がある");
            assert_eq!(s.at, at);
            assert!((s.before - 0.98).abs() < 1e-4 && (s.after - 0.4).abs() < 1e-4);
        }
        // 上がる一方・平ら・空の列には、余韻への段差が無い
        assert_eq!(
            coherence_step(&(0..9).map(|i| i as f32).collect::<Vec<_>>()),
            None
        );
        assert_eq!(coherence_step(&[0.5; 20]), None);
        assert_eq!(coherence_step(&[]), None);
    }

    #[test]
    fn the_clamp_always_leaves_a_positive_length_before_the_next_note() {
        assert_eq!(safe_clamp(1.0, 1.5, 0.03, 2.0), 1.5);
        assert_eq!(safe_clamp(1.0, 5.0, 0.03, 2.0), 2.0);
        assert_eq!(safe_clamp(1.0, 0.2, 0.03, 2.0), 1.03);
        assert_eq!(safe_clamp(1.0, 5.0, 0.03, 1.01), 1.01);
        assert_eq!(safe_clamp(1.0, 5.0, 0.03, 1.0), 1.03);
        for raw in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, 9.0] {
            for limit in [0.5, 1.0, 1.01, 1.03, 4.0] {
                let e = safe_clamp(1.0, raw, 0.03, limit);
                assert!(e > 1.0 && e.is_finite());
                assert!(limit <= 1.0 || e <= limit);
            }
        }
    }

    #[test]
    fn a_short_note_with_reverb_gets_its_true_length_back() {
        let mut dry = silence(6.0);
        let truth = [
            note(0.5, 0.65, 60),
            note(2.0, 2.3, 67),
            note(3.5, 4.3, 64),
            note(5.0, 5.15, 72),
        ];
        truth.iter().for_each(|n| tone(&mut dry, n, 3.0));
        // 鳴らし続けたときの響きは、直接音より約 9dB 小さい
        let f = field(&reverb(&dry, 1.4, 0.06));
        // 候補の終わりは、余韻が消えるまで伸びている
        let candidates = truth.map(|n| note(n.start, n.end + 0.7, n.pitch));
        for (got, want) in refine(&f, &candidates, Rule::Evidence).iter().zip(&truth) {
            assert_eq!((got.start, got.pitch), (want.start, want.pitch));
            let slack = (0.2 * (want.end - want.start)).max(0.05);
            assert!((got.end - want.end).abs() <= slack, "{got:?} {want:?}");
        }
    }

    #[test]
    fn the_phase_step_finds_where_the_reverb_takes_over() {
        // 0.6 秒で鍵を離した後も、同じ大きさのまま、同じ高さの周りの雑音(位相のばらけた響き)が続く
        let mut x = silence(3.0);
        let n = note(0.5, 1.1, 69);
        tone(&mut x, &n, 0.0);
        let (from, r) = ((1.1 * SR) as usize, noise(11, 4000));
        for (i, x) in x[from..(2.4 * SR) as usize].iter_mut().enumerate() {
            let t = i as f64 / SR;
            // 約 5ms ごとに位相が跳ぶ音
            let phase = TAU * r[(t / 0.005) as usize] as f64;
            for h in 1..=8 {
                let h = h as f64;
                *x += (0.2 * (TAU * 440.0 * h * t + h * phase).sin() / h) as f32;
            }
        }
        let f = field(&x);
        let held = [note(0.5, 2.4, 69)];
        let cut = refine(&f, &held, Rule::Coherence)[0].end;
        assert!((cut - 1.1).abs() < 0.06, "{cut}");
    }

    #[test]
    fn repeated_notes_of_the_same_pitch_never_overlap() {
        let mut x = silence(4.0);
        let notes: Vec<Note> = (0..24)
            .map(|k| k as f64 * 0.125 + 0.25)
            .map(|t| note(t, t + 0.12, 57))
            .collect();
        notes.iter().for_each(|n| tone(&mut x, n, 0.0));
        let f = field(&x);
        // 候補はどれも次の音に大きく重なっていて、最短の長さより近い音も混ざっている
        let mut long: Vec<Note> = notes
            .iter()
            .map(|n| note(n.start, n.start + 2.0, 57))
            .collect();
        long.push(note(1.26, 3.0, 57));
        for rule in [Rule::Evidence, Rule::Knee, Rule::Coherence, Rule::Drop] {
            let mut r = refine(&f, &long, rule);
            assert_eq!(r.len(), long.len());
            r.sort_by(|a, b| a.start.total_cmp(&b.start));
            assert!(r.iter().all(|n| n.end > n.start));
            assert!(r.windows(2).all(|w| w[0].end <= w[1].start + 1e-9));
        }
    }

    #[test]
    fn empty_silent_and_out_of_range_input_is_safe() {
        for secs in [0.0, 0.05, 2.0] {
            let f = field(&silence(secs));
            assert!(refine(&f, &[], Rule::Evidence).is_empty());
            let notes = [
                note(0.0, 0.5, 60),
                note(0.0, 0.5, 60),
                note(1.0, 1.0, 0),
                note(1.9, 1.8, 127),
                note(50.0, 51.0, 64),
            ];
            for rule in [Rule::Evidence, Rule::Knee, Rule::Coherence, Rule::Drop] {
                let r = refine(&f, &notes, rule);
                assert_eq!(r.len(), notes.len());
                for (a, b) in r.iter().zip(&notes) {
                    assert_eq!((a.start, a.pitch, a.vel), (b.start, b.pitch, b.vel));
                    assert!(a.end.is_finite() && a.end > a.start, "{a:?}");
                }
            }
            let cx = Context::default();
            assert!(examples(&f, &notes, &[None; 5], &cx).is_empty());
        }
    }

    #[test]
    fn the_bundled_weights_know_a_falling_level_means_released() {
        for with_prior in [true, false] {
            let m = OffsetModel::builtin(with_prior);
            assert_ne!(m, OffsetModel::default());
            // 鳴り始めのまま(減っていない・揃っている)と、20dB 下がって位相のばらけた後
            let mut on = [0f32; CUES];
            on[4] = 0.98;
            on[5] = 0.98;
            on[6] = if with_prior { 0.8 } else { 0.0 };
            on[10] = 64.0;
            on[11] = -3.0;
            on[12..CUES].fill(2.0);
            let mut off = on;
            (off[0], off[1], off[2], off[9]) = (20.0, 20.0, -4.0, 20.0);
            (off[4], off[5], off[6], off[11]) = (0.5, 0.7, 0.0, -0.5);
            off[12..CUES].fill(-3.0);
            assert!(m.0.score(&on) > 0.0 && m.0.score(&off) < 0.0);
        }
    }
}
