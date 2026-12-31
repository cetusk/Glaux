//! 起こした音符を合成して元の音から差し引き、残りを見て音符を選び直す(曲から起こす機能の試作。調査文書 13.28 節)。
//!
//! 入力は曲全体の音(と、左右の差)だけ。[`crate::phase_carrier`] が出した候補と、音符ごとの確率から始める。
//!
//! 処理は `proofs/GlauxTheory/InverseRender.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 3.1 | 一定以上良くなる手だけを採れば、必ず有限回で止まる | [`descend`]・[`fit_gains`] |
//! | 3.2 | 親の音を正しく差し引いた残りに倍音の偽の音を足すと、必ず悪くなる | [`unexplained`] |
//! | 3.3 | 本物のオクターブの和音は、親の音だけではどう大きさを選んでも説明できない | [`unexplained`] |
//! | 3.4 | サブオシレータ付きの音と 1 オクターブ下の音は、基音の 1.5 倍の帯域で見分けられる | [`octave_losses`] |
//! | 3.5 | 負にならない最良の大きさで差し引けば、残りは増えない | [`best_gain`]・[`fit_gains`] |
//!
//! 定理は、倍音の並び(音色)が分かっていて、スペクトルが足し算になるときの性質。実際には音色が分からないので、
//! 曲の中の確かな音符から学ぶ([`Templates`])。型が合わない分だけ残りも外れるため、残りだけで切らずに、
//! 元の確率へ足す証拠の 1 つにする([`rescore`])。
//!
//! 低い音は、選び直した音符と、低い音の経路(変調の軌道つき)の両方を Glaux のエンジンで実際に鳴らし、
//! 元の曲に近い方を採る([`choose_low_voice`])。
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::notefit::Note;
use crate::phase_carrier::{
    hann, refine_scored, select, solve, track_wobble_carriers, ModulatedNote, ModulationTrajectory,
    PhaseField, BINS, HI, LO, TOP_PITCH,
};
use glaux_core::{
    AutomationLane, AutomationPoint, Clip, ClipContent, ClipId, Curve, Device, NoteId, ParamPath,
    ParamValue, Project, Tick, Track, TrackId, TrackKind,
};
use rustfft::{num_complex::Complex, FftPlanner};
use std::ops::Range;

/// 同時に使うスレッドの上限
const THREADS: usize = 8;

// ---- 定理 3.1: 必ず止まる探索 -----------------------------------------------

/// 目的関数が `min_gain` 以上下がる手だけを、順に採る(定理 3.1)。返すのは、採った手の番号(無ければ None)と、そのときの値
pub fn descend(start: f32, moves: &[f32], min_gain: f32) -> (Option<usize>, f32) {
    let mut best = (None, start);
    for (i, x) in moves.iter().enumerate() {
        if x + min_gain <= best.1 {
            best = (Some(i), *x);
        }
    }
    best
}

// ---- 定理 3.5: 負にならない最良の大きさ ------------------------------------

/// 残り `r` に型 `v` を当てる、負にならない最良の大きさ `max(0, ⟨r, v⟩ / ‖v‖²)`(定理 3.5)
pub fn best_gain(r: &[f32], v: &[f32]) -> f32 {
    let (mut p, mut n) = (0.0, 0.0);
    for (r, v) in r.iter().zip(v) {
        p += r * v;
        n += v * v;
    }
    if p > 0.0 && n > 0.0 {
        p / n
    } else {
        0.0
    }
}

/// 型の組を観測に当てた結果
#[derive(Clone, Debug, Default)]
pub struct GainFit {
    pub gains: Vec<f32>,
    /// 残りの 2 乗の和
    pub loss: f32,
}

/// 型 `templates` の、負にならない大きさの組を求める。型を 1 つずつ、ほかの型を引いた残りに
/// 最良の大きさで当て直すことを繰り返す(1 回ごとに残りは増えない。定理 3.5)。
/// 残りの減り方が元の大きさの 10 万分の 1 を下回ったら止める(必ず有限回で止まる。定理 3.1)
pub fn fit_gains(templates: &[&[f32]], y: &[f32]) -> GainFit {
    let k = templates.len();
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    let gram: Vec<f32> = (0..k * k)
        .map(|i| dot(templates[i / k], templates[i % k]))
        .collect();
    let b: Vec<f32> = templates.iter().map(|t| dot(t, y)).collect();
    let total = dot(y, y);
    let mut g = vec![0f32; k];
    for _ in 0..200 {
        let mut gained = 0.0;
        for i in 0..k {
            let n = gram[i * k + i];
            if n <= 0.0 {
                continue;
            }
            let others: f32 = (0..k)
                .filter(|j| *j != i)
                .map(|j| gram[i * k + j] * g[j])
                .sum();
            let x = ((b[i] - others) / n).max(0.0);
            gained += n * (x - g[i]) * (x - g[i]);
            g[i] = x;
        }
        if gained <= 1e-5 * total {
            break;
        }
    }
    let mut r = y.to_vec();
    for (t, g) in templates.iter().zip(&g) {
        r.iter_mut().zip(*t).for_each(|(r, t)| *r -= g * t);
    }
    GainFit {
        gains: g,
        loss: dot(&r, &r),
    }
}

// ---- 曲の中で学ぶ倍音の並び ------------------------------------------------

const ZONES: usize = 7;
/// 型が覆う、基音からの半音(下は窓の漏れの分)
const BELOW: usize = 3;
const SPAN: usize = 64;

/// 高さごとの倍音の並び(基音 = 1 のパワーの比)
pub struct Templates {
    /// 高さ(`LO..=TOP_PITCH`)× セル
    bank: Vec<f32>,
}

impl Templates {
    /// 確かな音符の、立ち上がりの後のスペクトルから学ぶ。1 オクターブごとに、基音に対する比の下側 35% の値を取る。
    /// 同時に鳴るほかの音は比を上げる方にだけ働くので、中央より下を取れば、その音だけの倍音に近い
    pub fn learn(spectra: &[Vec<f32>], pitches: &[u8], keep: &[bool]) -> Templates {
        const QUANTILE: f32 = 0.35;
        let mut zone = vec![[0f32; SPAN]; ZONES];
        for z in 0..ZONES {
            let center = (LO + 12 * z + 6) as i32;
            let near: Vec<usize> = (0..pitches.len())
                .filter(|i| keep[*i] && pitches[*i] as usize >= LO)
                .filter(|i| (pitches[*i] as i32 - center).abs() <= 9)
                .collect();
            // 音符の少ない高さは、1 つ下のオクターブの型を引き継ぐ
            let mut row = if z > 0 { zone[z - 1] } else { [0f32; SPAN] };
            for (o, r) in row.iter_mut().enumerate() {
                let mut v: Vec<f32> = near
                    .iter()
                    .filter_map(|&i| {
                        let q = pitches[i] as usize - LO;
                        let c = (q + o).checked_sub(BELOW).filter(|c| *c < BINS)?;
                        Some(spectra[i][c] / spectra[i][q].max(1e-12))
                    })
                    .collect();
                if v.len() >= 8 {
                    v.sort_by(f32::total_cmp);
                    *r = v[((v.len() - 1) as f32 * QUANTILE) as usize].min(16.0);
                }
            }
            row[BELOW] = 1.0;
            zone[z] = row;
        }
        let mut bank = vec![0f32; (TOP_PITCH - LO + 1) * BINS];
        for (i, row) in bank.chunks_mut(BINS).enumerate() {
            let x = (i as f32 / 12.0 - 0.5).clamp(0.0, (ZONES - 1) as f32);
            let a = (x as usize).min(ZONES - 2);
            let w = x - a as f32;
            for (o, (low, high)) in zone[a].iter().zip(&zone[a + 1]).enumerate() {
                if let Some(c) = (i + o).checked_sub(BELOW).filter(|c| *c < BINS) {
                    row[c] = low * (1.0 - w) + high * w;
                }
            }
        }
        Templates { bank }
    }

    /// 高さ `pitch` の型(`LO..=HI` のセルの並び)
    pub fn row(&self, pitch: u8) -> &[f32] {
        let i = (pitch as usize).clamp(LO, TOP_PITCH) - LO;
        &self.bank[i * BINS..(i + 1) * BINS]
    }
}

/// 候補の、立ち上がりの後(約 20〜110ms)のスペクトル(曲の中の最大 = 1 のパワー)。
/// `rise` なら、立ち上がりの直前からの増えた分だけ
pub(crate) fn note_spectrum(field: &PhaseField, n: &Note, rise: bool) -> Vec<f32> {
    let s = field.frame(n.start).min(field.frames.saturating_sub(12));
    let at = |r: Range<usize>, m| field.mean(&r, m) / field.top;
    (LO..=HI)
        .map(|m| {
            let after = at(s + 2..s + 10, m);
            if rise {
                (after - at(s.saturating_sub(8)..s.saturating_sub(3).max(1), m)).max(0.0) + 1e-8
            } else {
                after + 1e-8
            }
        })
        .collect()
}

/// 強い帯域だけで決まらないように、大きさの平方根で割る重み
fn weights(y: &[f32]) -> Vec<f32> {
    let top = y.iter().copied().fold(0.0, f32::max);
    y.iter()
        .map(|y| 1.0 / (y + 0.02 * top + 1e-4).sqrt())
        .collect()
}

/// 高さの組の型を、観測に一緒に当てる
fn fit_pitches(t: &Templates, pitches: &[u8], y: &[f32]) -> GainFit {
    let w = weights(y);
    let scaled = |x: &[f32]| -> Vec<f32> { x.iter().zip(&w).map(|(x, w)| x * w).collect() };
    let rows: Vec<Vec<f32>> = pitches.iter().map(|p| scaled(t.row(*p))).collect();
    let rows: Vec<&[f32]> = rows.iter().map(|r| &r[..]).collect();
    fit_gains(&rows, &scaled(y))
}

// ---- 定理 3.2・3.3: 差し引いた残り ------------------------------------------

/// 同時に鳴る音とみなす、立ち上がりの差(秒)
const TOGETHER: f64 = 0.03;

/// 候補ごとのスペクトルと、確かな音符から学んだ型
struct Scene<'a> {
    notes: &'a [Note],
    spectra: Vec<Vec<f32>>,
    templates: Templates,
    /// 確かな音符の番号(始まりの順)
    order: Vec<usize>,
    longest: f64,
}

impl<'a> Scene<'a> {
    fn new(field: &PhaseField, notes: &'a [Note], keep: &[bool], rise: bool) -> Scene<'a> {
        let spectra: Vec<Vec<f32>> = budget::par_map(notes.len(), THREADS, |i| {
            note_spectrum(field, &notes[i], rise)
        });
        let pitches: Vec<u8> = notes.iter().map(|n| n.pitch).collect();
        let mut order: Vec<usize> = (0..notes.len()).filter(|i| keep[*i]).collect();
        order.sort_by(|a, b| notes[*a].start.total_cmp(&notes[*b].start));
        Scene {
            templates: Templates::learn(&spectra, &pitches, keep),
            longest: notes.iter().map(|n| n.end - n.start).fold(0.0, f64::max),
            notes,
            spectra,
            order,
        }
    }

    /// 音符 `i` が始まる所で鳴っている、ほかの確かな音符の高さ。`together` なら、同時に始まるものだけ
    fn around(&self, i: usize, together: bool) -> Vec<u8> {
        let n = &self.notes[i];
        let from = n.start - if together { TOGETHER } else { self.longest };
        let a = self.order.partition_point(|j| self.notes[*j].start < from);
        let mut v: Vec<u8> = self.order[a..]
            .iter()
            .map(|j| &self.notes[*j])
            .take_while(|m| m.start <= n.start + TOGETHER)
            .filter(|m| m.end > n.start + 0.05 && m.pitch != n.pitch)
            .map(|m| m.pitch)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// 候補ごとの、ほかの確かな音符(`keep`)の倍音で説明した後に残る割合。
/// 0 = 全部ほかの音の倍音で説明できる(定理 3.2 の偽の音)、1 前後 = その音が無いと説明できない(定理 3.3 の本物)。
/// `rise` なら、立ち上がりで増えた分だけを、同時に始まる音符で説明する
pub fn unexplained(field: &PhaseField, notes: &[Note], keep: &[bool], rise: bool) -> Vec<f32> {
    let scene = Scene::new(field, notes, keep, rise);
    budget::par_map(notes.len(), THREADS, |i| {
        let (p, y) = (notes[i].pitch, &scene.spectra[i]);
        let mut pitches = scene.around(i, rise);
        pitches.push(p);
        let own = y[(p as usize).clamp(LO, HI) - LO];
        let gain = fit_pitches(&scene.templates, &pitches, y).gains;
        (gain.last().copied().unwrap_or(0.0) / own.max(1e-12)).min(1.5)
    })
}

// ---- 定理 3.4: サブオシレータと 1 オクターブ下 --------------------------------

/// 高さ `upper` と、その 1 オクターブ下の仮説を、ほかの音符 `around` と一緒に当てた残り:
/// (`upper` の音 + サブオシレータの正弦波, 1 オクターブ下の音)。
/// 1 オクターブ下の音だけが、基音の 1.5 倍(下の音の第 3 倍音)にも大きさを持つ
pub fn octave_losses(t: &Templates, around: &[u8], upper: u8, y: &[f32]) -> (f32, f32) {
    let lower = upper.saturating_sub(12).max(LO as u8);
    let others: Vec<u8> = around
        .iter()
        .copied()
        .filter(|p| *p != upper && *p != lower)
        .collect();
    let mut with = others.clone();
    with.push(lower);
    let low = fit_pitches(t, &with, y).loss;
    // サブの正弦波は、基音のセルと窓の漏れだけ
    let mut sine = vec![0f32; BINS];
    let c = lower as usize - LO;
    sine[c] = 1.0;
    sine[c + 1] = 0.1;
    if c > 0 {
        sine[c - 1] = 0.1;
    }
    let w = weights(y);
    let scaled = |x: &[f32]| -> Vec<f32> { x.iter().zip(&w).map(|(x, w)| x * w).collect() };
    let mut rows: Vec<Vec<f32>> = others.iter().map(|p| scaled(t.row(*p))).collect();
    rows.push(scaled(t.row(upper)));
    rows.push(scaled(&sine));
    let rows: Vec<&[f32]> = rows.iter().map(|r| &r[..]).collect();
    (fit_gains(&rows, &scaled(y)).loss, low)
}

/// オクターブ違いの候補と入れ替える、残りの減り方の下限(割合)
const OCTAVE_GAIN: f32 = 0.2;
/// オクターブを確かめる、上の音の高さの上限(MIDI)
const OCTAVE_TOP: u8 = 64;

/// 残した低い音符と、同時に始まる 1 オクターブ違いの候補を比べ、残りがはっきり減れば確率を入れ替える
fn swap_octaves(field: &PhaseField, notes: &[Note], q: &mut [f32], keep: &[bool]) -> usize {
    let scene = Scene::new(field, notes, keep, false);
    let mut swapped = 0;
    for i in (0..notes.len()).filter(|i| keep[*i] && notes[*i].pitch < OCTAVE_TOP) {
        for down in [true, false] {
            let n = &notes[i];
            let other = if down {
                n.pitch.checked_sub(12).filter(|p| *p as usize >= LO)
            } else {
                Some(n.pitch + 12)
            };
            let rival = (0..notes.len())
                .filter(|j| !keep[*j] && Some(notes[*j].pitch) == other)
                .filter(|j| (notes[*j].start - n.start).abs() <= 0.05)
                .max_by(|a, b| q[*a].total_cmp(&q[*b]));
            let Some(j) = rival else { continue };
            let upper = n.pitch.max(notes[j].pitch);
            let around = scene.around(i, false);
            let (sub, low) = octave_losses(&scene.templates, &around, upper, &scene.spectra[i]);
            let (now, new) = if down { (sub, low) } else { (low, sub) };
            if descend(now, &[new], OCTAVE_GAIN * now).0.is_some() {
                q.swap(i, j);
                swapped += 1;
                break;
            }
        }
    }
    swapped
}

// ---- 曲の中で学び直す --------------------------------------------------------

/// 倍音の並びを見る、候補の高さからの半音の範囲
const PROFILE: i32 = 36;

fn logit(p: f32) -> f64 {
    let p = (p as f64).clamp(1e-5, 1.0 - 1e-5);
    (p / (1.0 - p)).ln()
}

fn sigmoid(z: f64) -> f64 {
    1.0 / (1.0 + (-z).exp())
}

/// 確率の和が `total` になるように、対数オッズを一律にずらして確率へ直す。
/// 証拠を足すと全体が一方へ寄るので、残す量の見積もり([`select`])を変えないためにそろえる
fn to_probability(z: &[f64], total: f64) -> Vec<f32> {
    let (mut lo, mut hi) = (-30.0, 30.0);
    for _ in 0..50 {
        let m = 0.5 * (lo + hi);
        if z.iter().map(|z| sigmoid(z + m)).sum::<f64>() > total {
            hi = m;
        } else {
            lo = m;
        }
    }
    z.iter().map(|z| sigmoid(z + lo) as f32).collect()
}

/// その曲の中での音色らしさ: 候補の周りの倍音の並びと手がかり `x` から元の確率 `p` を言い当てる式を、その曲だけで学び直し、
/// その式の対数オッズを返す(正解は使わない)。確かな音符に音色が似た候補は上がり、似ていない候補は下がる
fn song_sound(spectra: &[Vec<f32>], notes: &[Note], x: &[&[f32]], p: &[f32]) -> Vec<f64> {
    const L2: f64 = 30.0;
    let n = notes.len();
    let mut rows: Vec<Vec<f64>> = (0..n)
        .map(|i| {
            let db = |m: i32| {
                let c = usize::try_from(m - LO as i32).ok();
                let v = c.and_then(|c| spectra[i].get(c)).copied();
                10.0 * (v.unwrap_or(1e-8) as f64).log10()
            };
            let own = notes[i].pitch as i32;
            let mut r: Vec<f64> = (-PROFILE..=PROFILE)
                .filter(|o| *o != 0)
                .map(|o| (db(own + o) - db(own)).clamp(-40.0, 40.0))
                .collect();
            r.extend(x[i].iter().map(|v| *v as f64));
            r
        })
        .collect();
    let dim = rows.first().map_or(0, |r| r.len()) + 1;
    for j in 0..dim - 1 {
        let mean = rows.iter().map(|r| r[j]).sum::<f64>() / n as f64;
        let var = rows.iter().map(|r| (r[j] - mean).powi(2)).sum::<f64>() / n as f64;
        let sd = var.sqrt() + 1e-6;
        rows.iter_mut()
            .for_each(|r| r[j] = ((r[j] - mean) / sd).clamp(-8.0, 8.0));
    }
    rows.iter_mut().for_each(|r| r.push(1.0));
    let dot = |r: &[f64], w: &[f64]| r.iter().zip(w).map(|(a, b)| a * b).sum::<f64>();
    let mut w = vec![0f64; dim];
    for _ in 0..15 {
        let parts = budget::par_ranges(n, THREADS, |range| {
            let (mut g, mut h) = (vec![0f64; dim], vec![0f64; dim * dim]);
            for i in range {
                let r = &rows[i];
                let y = sigmoid(dot(r, &w));
                let c = y * (1.0 - y) + 1e-6;
                for a in 0..dim {
                    g[a] += (y - p[i] as f64) * r[a];
                    let ca = c * r[a];
                    h[a * dim..a * dim + a + 1]
                        .iter_mut()
                        .zip(r)
                        .for_each(|(h, b)| *h += ca * b);
                }
            }
            (g, h)
        });
        let (mut g, mut h) = (vec![0f64; dim], vec![0f64; dim * dim]);
        for (a, b) in parts {
            g.iter_mut().zip(a).for_each(|(x, y)| *x += y);
            h.iter_mut().zip(b).for_each(|(x, y)| *x += y);
        }
        for i in 0..dim {
            let l = if i + 1 == dim { 1e-3 } else { L2 };
            g[i] += l * w[i];
            h[i * dim + i] += l;
        }
        let step = solve(h, g);
        w.iter_mut().zip(&step).for_each(|(w, s)| *w -= s);
        if step.iter().all(|s| s.abs() < 1e-3) {
            break;
        }
    }
    rows.iter().map(|r| dot(r, &w)).collect()
}

/// 選び直しの設定
#[derive(Clone, Copy, Debug)]
pub struct RescoreOptions {
    /// 差し引いた残りを証拠に足す(定理 3.2・3.3・3.5)
    pub residual: bool,
    /// 曲の中で音色を学び直す
    pub adapt: bool,
    /// オクターブ違いの候補と入れ替える(定理 3.4)。曲での実測では悪くなったので、既定では使わない
    pub octave: bool,
}

impl Default for RescoreOptions {
    fn default() -> Self {
        RescoreOptions {
            residual: true,
            adapt: true,
            octave: false,
        }
    }
}

/// 見直す候補の、元の確率の下限。これより低い候補は、残りを見ても残す側に入らない
const POOL: f32 = 0.08;

/// 選び直した結果
#[derive(Clone, Debug, Default)]
pub struct Rescored {
    /// 候補ごとの新しい確率([`crate::phase_carrier::refine_scored`] へ渡す)
    pub probability: Vec<f32>,
    /// オクターブ違いと入れ替えた数
    pub swapped: usize,
}

/// 候補の確率 `p` を、その曲の音だけを使って見直す。学んだ重みも、曲ごとに決める値も増やさない:
/// 差し引いた残りの割合([`unexplained`]。鳴っている間の音・立ち上がりで増えた音)を半分ずつの重みで対数オッズに足し、
/// 曲の中で学び直した式([`song_sound`])とは半々に混ぜる。確率の和は変えない
pub fn rescore(
    field: &PhaseField,
    candidates: &[Note],
    x: &[Vec<f32>],
    p: &[f32],
    opts: &RescoreOptions,
) -> Rescored {
    let pool: Vec<usize> = (0..candidates.len()).filter(|i| p[*i] >= POOL).collect();
    let mut out: Vec<f32> = p.to_vec();
    if pool.len() < 16 || field.frames < 16 {
        return Rescored {
            probability: out,
            swapped: 0,
        };
    }
    let floor = select(p, 1.0);
    let notes: Vec<Note> = pool.iter().map(|i| candidates[*i]).collect();
    let before: Vec<f32> = pool.iter().map(|i| p[*i]).collect();
    let keep: Vec<bool> = before.iter().map(|p| *p >= floor).collect();
    let mut z: Vec<f64> = before.iter().map(|p| logit(*p)).collect();
    if opts.adapt {
        let spectra: Vec<Vec<f32>> = budget::par_map(notes.len(), THREADS, |i| {
            note_spectrum(field, &notes[i], false)
        });
        let x: Vec<&[f32]> = pool.iter().map(|i| &x[*i][..]).collect();
        let own = song_sound(&spectra, &notes, &x, &before);
        z.iter_mut().zip(own).for_each(|(z, s)| *z = 0.5 * (*z + s));
    }
    if opts.residual {
        for rise in [false, true] {
            let share = unexplained(field, &notes, &keep, rise);
            z.iter_mut()
                .zip(share)
                .for_each(|(z, s)| *z += 0.5 * s as f64);
        }
    }
    let total = before.iter().map(|p| *p as f64).sum();
    let mut q = to_probability(&z, total);
    let mut swapped = 0;
    if opts.octave {
        pool.iter().zip(&q).for_each(|(i, q)| out[*i] = *q);
        let floor = select(&out, 1.0);
        let keep: Vec<bool> = q.iter().map(|p| *p >= floor).collect();
        swapped = swap_octaves(field, &notes, &mut q, &keep);
    }
    pool.iter().zip(&q).for_each(|(i, q)| out[*i] = *q);
    Rescored {
        probability: out,
        swapped,
    }
}

// ---- 鳴らす ----------------------------------------------------------------

/// 大きさ・明るさの軌道の刻み(位相場のフレームの数。約 43ms)
const STEP: usize = 4;
/// 鳴らす音の大きさの下限(dB)
const SILENT_DB: f32 = -60.0;

/// 音符ごとの大きさと明るさの軌道を、曲全体の音から測る。
/// 同時に鳴る音符の大きさは一緒に決める(倍音の型を使った、負にならない最小 2 乗。定理 3.5)ので、
/// ほかの音の倍音に当たるだけの音符は小さくなる
pub fn measure_voices(field: &PhaseField, notes: &[Note]) -> Vec<ModulatedNote> {
    let spectra: Vec<Vec<f32>> = budget::par_map(notes.len(), THREADS, |i| {
        note_spectrum(field, &notes[i], false)
    });
    let pitches: Vec<u8> = notes.iter().map(|n| n.pitch).collect();
    let t = Templates::learn(&spectra, &pitches, &vec![true; notes.len()]);
    let steps = field.frames.div_ceil(STEP);
    let span = |n: &Note| {
        let a = field.frame(n.start) / STEP;
        a..(field.frame(n.end) / STEP + 1).clamp(a + 1, steps.max(a + 1))
    };
    let mut active: Vec<Vec<usize>> = vec![Vec::new(); steps + 1];
    for (i, n) in notes.iter().enumerate() {
        for s in span(n) {
            if let Some(v) = active.get_mut(s) {
                v.push(i);
            }
        }
    }
    let levels: Vec<Vec<f32>> = budget::par_map(active.len(), THREADS, |s| {
        let who = &active[s];
        if who.is_empty() {
            return Vec::new();
        }
        let r = s * STEP..((s + 1) * STEP).min(field.frames.max(s * STEP + 1));
        let y: Vec<f32> = (LO..=HI)
            .map(|m| field.mean(&r, m) / field.top + 1e-8)
            .collect();
        // 同じ高さが重なっていれば 1 つとして当て、同じ大きさにする
        let mut p: Vec<u8> = who.iter().map(|i| notes[*i].pitch).collect();
        p.sort_unstable();
        p.dedup();
        let g = fit_pitches(&t, &p, &y).gains;
        who.iter()
            .map(|i| p.binary_search(&notes[*i].pitch).map_or(0.0, |k| g[k]))
            .collect()
    });
    notes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let mut m = ModulationTrajectory {
                hop: field.hop * STEP as f64,
                ..Default::default()
            };
            for s in span(n) {
                let g = active
                    .get(s)
                    .and_then(|v| v.iter().position(|j| *j == i))
                    .map_or(0.0, |k| levels[s][k]);
                m.amp_db.push(10.0 * (g + 1e-8).log10());
                let r = s * STEP..(s + 1) * STEP;
                let v: Vec<f32> = [0, 12, 19, 24, 28, 31]
                    .iter()
                    .map(|h| field.mean(&r, n.pitch as usize + h))
                    .collect();
                let sum: f32 = v.iter().sum();
                let c: f32 = v.iter().zip(1..).map(|(x, h)| x * h as f32).sum();
                m.spectral_centroid_ratio
                    .push(if sum > 0.0 { c / sum } else { 1.0 });
            }
            ModulatedNote {
                note: *n,
                modulation: m,
            }
        })
        .collect()
}

/// 部分音の重心(基音の何倍か)から、鋸歯状波のカットオフ(基音の何倍か)を求める
fn cutoff_ratio(centroid: f32) -> f32 {
    let of = |k: f32| {
        let (mut a, mut b) = (0.0, 0.0);
        for h in 1..=6 {
            let h = h as f32;
            let p = 1.0 / (h * h * (1.0 + (h / k).powi(4)));
            a += h * p;
            b += p;
        }
        a / b
    };
    let (mut lo, mut hi) = (0.7f32, 40.0f32);
    for _ in 0..20 {
        let mid = (lo * hi).sqrt();
        if of(mid) < centroid {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

const TICKS_PER_SEC: f64 = glaux_core::time::PPQ as f64 * 2.0;

/// 音符を、Glaux の内蔵シンセ(鋸歯状波 + ローパス)で鳴らす曲にする。重ならない音符ごとに 1 トラックへ分け、
/// 大きさの軌道を音量の、明るさの軌道をカットオフのオートメーションにする
pub fn arrange(notes: &[ModulatedNote]) -> Project {
    let mut order: Vec<&ModulatedNote> = notes.iter().collect();
    order.sort_by(|a, b| a.note.start.total_cmp(&b.note.start));
    let mut lanes: Vec<Vec<&ModulatedNote>> = Vec::new();
    for n in order {
        let free = lanes
            .iter_mut()
            .find(|l| l.last().is_none_or(|m| m.note.end + 0.03 <= n.note.start));
        match free {
            Some(l) => l.push(n),
            None => lanes.push(vec![n]),
        }
    }
    let tick = |s: f64| Tick((s.max(0.0) * TICKS_PER_SEC).round() as u64);
    let mut p = Project::new("inverse");
    for lane in lanes {
        let mut t = Track::new(TrackId::new(), "v", TrackKind::Midi);
        let mut d = Device::builtin("subtractive");
        for (k, v) in [
            ("sustain", 1.0),
            ("attack", 0.002),
            ("release", 0.03),
            ("filter_env", 0.0),
            ("resonance", 0.0),
        ] {
            d.params.insert(k.into(), ParamValue::Float(v));
        }
        t.device = Some(d);
        let end = lane.last().map_or(Tick(0), |n| tick(n.note.end + 1.0));
        let mut clip = Clip::new_midi(ClipId::new(), "v", Tick(0), end);
        let (mut volume, mut cutoff) = (Vec::new(), Vec::new());
        for n in lane {
            let f0 = 440.0 * 2f64.powf((n.note.pitch as f64 - 69.0) / 12.0);
            let from = tick(n.note.start);
            let to = Tick(tick(n.note.end).0.max(from.0 + 20));
            for (i, (db, c)) in n
                .modulation
                .amp_db
                .iter()
                .zip(&n.modulation.spectral_centroid_ratio)
                .enumerate()
            {
                let at = Tick(from.0 + tick(i as f64 * n.modulation.hop).0);
                if at >= to {
                    break;
                }
                let point = |value: f64| AutomationPoint {
                    tick: at,
                    value,
                    curve: Curve::Linear,
                };
                volume.push(point(db.clamp(SILENT_DB, 12.0) as f64));
                cutoff.push(point((f0 * cutoff_ratio(*c) as f64).clamp(40.0, 12_000.0)));
            }
            // 次の音符の値へ滑らないように、終わりの値を保つ
            for v in [&mut volume, &mut cutoff] {
                if let Some(l) = v.last_mut() {
                    l.curve = Curve::Hold;
                }
            }
            if let ClipContent::Midi { notes, .. } = &mut clip.content {
                notes.push(glaux_core::Note {
                    locked: false,
                    id: NoteId::new(),
                    pos: from,
                    dur: Tick(to.0 - from.0),
                    pitch: n.note.pitch,
                    vel: 100,
                    articulation: Default::default(),
                    pitch_curve: vec![],
                    glide_ms: None,
                    vibrato: None,
                    volume_curve: vec![],
                    brightness_curve: vec![],
                    condition: None,
                });
            }
        }
        for (target, points) in [
            (ParamPath::track("volume_db"), volume),
            (ParamPath::device("cutoff"), cutoff),
        ] {
            t.automation.push(AutomationLane { target, points });
        }
        t.clips.push(clip);
        p.tracks.push(t);
    }
    p
}

/// 音符を Glaux のエンジンで鳴らした音(モノラル、`len` サンプル)
pub fn synthesize(notes: &[ModulatedNote], sr: f32, len: usize) -> Vec<f32> {
    let p = arrange(notes);
    let st = crate::export::render_stem(&p, sr as f64, &Default::default()).unwrap_or_default();
    let mut out: Vec<f32> = st.chunks(2).map(|c| 0.5 * (c[0] + c[1])).collect();
    out.resize(len, 0.0);
    out
}

// ---- 響きの差 --------------------------------------------------------------

/// 響きを比べる音の高さの範囲(MIDI。約 31Hz〜5kHz)と、低い音の範囲の上限(約 590Hz)
const CMP_LO: usize = 23;
const CMP_HI: usize = 111;
const CMP_LOW_TOP: usize = 74;
const CMP_BINS: usize = CMP_HI - CMP_LO + 1;
/// 比べる大きさの床(曲の中の最大からの割合。−30dB)。これより小さい音の違いは数えない
const CMP_FLOOR: f32 = 1e-3;

/// 半音ごと・0.05 秒ごとの大きさ(パワー)。元の曲と、鳴らした結果を比べるのに使う
pub struct Spectrum {
    pub frames: usize,
    power: Vec<f32>,
}

/// 響きの差(dB)。全体の音量の差は除く
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gap {
    /// 曲全体の平均のスペクトルの差
    pub average_db: f32,
    /// 時刻ごとの差の平均
    pub frame_db: f32,
    /// 低い音(約 30〜600Hz)だけの、時刻ごとの差の平均
    pub low_db: f32,
}

impl Spectrum {
    /// `tuning_cents` は、音 `x` のチューニングのずれ。Glaux で鳴らした音(0)と、同じ高さの帯域どうしを比べるために合わせる
    pub fn new(x: &[f32], sr: f32, tuning_cents: f64) -> Spectrum {
        let n = ((sr as f64 * 0.17) as usize).next_power_of_two();
        let hop = ((sr * 0.05) as usize).max(1);
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
        let w = hann(n);
        let norm = 1.0 / w.iter().sum::<f32>();
        let edge = |m: f64| {
            let m = m + tuning_cents / 100.0;
            let k = 440.0 * 2f64.powf((m - 69.0) / 12.0) * n as f64 / sr as f64;
            (k.round() as usize).min(n / 2)
        };
        let bins: Vec<Range<usize>> = (CMP_LO..=CMP_HI)
            .map(|m| {
                let a = edge(m as f64 - 0.5);
                a..edge(m as f64 + 0.5).max(a + 1)
            })
            .collect();
        let frames = x.len() / hop;
        let power = budget::par_ranges(frames, THREADS, |r| {
            let mut buf = vec![Complex::new(0.0f32, 0.0); n];
            let mut out = Vec::new();
            for t in r {
                let first = (t * hop) as isize - (n / 2) as isize;
                for (i, c) in buf.iter_mut().enumerate() {
                    let k = usize::try_from(first + i as isize).ok();
                    let v = k.and_then(|k| x.get(k)).copied().unwrap_or(0.0);
                    *c = Complex::new(v * w[i] * norm, 0.0);
                }
                fft.process(&mut buf);
                let band =
                    |b: &Range<usize>| buf[b.clone()].iter().map(|c| c.norm_sqr()).sum::<f32>();
                out.extend(bins.iter().map(band));
            }
            out
        })
        .concat();
        Spectrum { frames, power }
    }

    fn row(&self, t: usize) -> &[f32] {
        &self.power[t * CMP_BINS..(t + 1) * CMP_BINS]
    }

    /// 自分(元の曲)と、鳴らした結果 `other` の差
    pub fn gap(&self, other: &Spectrum) -> Gap {
        let frames = self.frames.min(other.frames);
        if frames == 0 {
            return Gap::default();
        }
        let (a, b) = (
            &self.power[..frames * CMP_BINS],
            &other.power[..frames * CMP_BINS],
        );
        let sum = |v: &[f32]| v.iter().map(|x| *x as f64).sum::<f64>().max(1e-20) as f32;
        let (total, scale) = (sum(a), sum(a) / sum(b));
        let top = a.iter().copied().fold(1e-20, f32::max);
        let db = |x: f32| 10.0 * (x / top + CMP_FLOOR).log10();
        let (mut all, mut low) = (0f64, 0f64);
        let low_bins = CMP_LOW_TOP - CMP_LO + 1;
        for t in 0..frames {
            for (k, (x, y)) in self.row(t).iter().zip(other.row(t)).enumerate() {
                let d = (db(*x) - db(y * scale)).abs() as f64;
                all += d;
                if k < low_bins {
                    low += d;
                }
            }
        }
        // 平均のスペクトルの差は、差の中央値(音量の違い)を除いてから
        let mean = |v: &[f32], k: usize, s: f32| {
            let m: f32 = v.iter().skip(k).step_by(CMP_BINS).sum();
            10.0 * (m * s / total + 1e-7).log10()
        };
        let d: Vec<f32> = (0..CMP_BINS)
            .map(|k| mean(a, k, 1.0) - mean(b, k, scale))
            .collect();
        let mut sorted = d.clone();
        sorted.sort_by(f32::total_cmp);
        let middle = sorted[CMP_BINS / 2];
        Gap {
            average_db: d.iter().map(|x| (x - middle).abs()).sum::<f32>() / CMP_BINS as f32,
            frame_db: (all / (frames * CMP_BINS) as f64) as f32,
            low_db: (low / (frames * low_bins) as f64) as f32,
        }
    }
}

/// 音符を鳴らした結果と、元の曲の響きの差
pub fn resynthesis_gap(
    field: &PhaseField,
    original: &Spectrum,
    notes: &[Note],
    sr: f32,
    len: usize,
) -> Gap {
    let y = synthesize(&measure_voices(field, notes), sr, len);
    original.gap(&Spectrum::new(&y, sr, 0.0))
}

/// 低い音の経路に替える、響きの差の減り方の下限(割合)
const LOW_VOICE_GAIN: f32 = 0.02;

/// 鳴らして比べた結果
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LowVoice {
    /// 低い音の経路の方が元の曲に近い
    pub use_carriers: bool,
    pub notes: Gap,
    pub carriers: Gap,
}

/// 選び直した音符と、低い音の経路([`crate::phase_carrier::track_wobble_carriers`])の両方を Glaux のエンジンで鳴らし、
/// 元の曲の低い音(約 30〜600Hz)に近い方を選ぶ。どちらも同じ音源・同じ決め方の大きさと明るさの軌道で鳴らす。
/// 経路に替えるのは、差が 2% 以上減るときだけ(定理 3.1)。
///
/// 音符の長さは結果を大きく変える: 長いほど、合っていなくても鳴っている所を多く説明できる。`notes` には、
/// 落とした候補をつないで延ばす前の、音の減り方から測った長さの音符を渡す
pub fn choose_low_voice(
    field: &PhaseField,
    original: &Spectrum,
    notes: &[Note],
    carriers: &[Note],
    sr: f32,
    len: usize,
) -> LowVoice {
    let [a, b] = [notes, carriers].map(|v| resynthesis_gap(field, original, v, sr, len));
    let choice = descend(a.low_db, &[b.low_db], LOW_VOICE_GAIN * a.low_db);
    LowVoice {
        use_carriers: !carriers.is_empty() && choice.0.is_some(),
        notes: a,
        carriers: b,
    }
}

// ---- まとめ ----------------------------------------------------------------

/// 逆レンダリングの設定
#[derive(Clone, Copy, Debug)]
pub struct InverseOptions {
    pub rescore: RescoreOptions,
    /// 低い音の経路と鳴らして比べる
    pub low_voice: bool,
}

impl Default for InverseOptions {
    fn default() -> Self {
        InverseOptions {
            rescore: RescoreOptions::default(),
            low_voice: true,
        }
    }
}

/// 逆レンダリングの結果
#[derive(Clone, Debug, Default)]
pub struct Inverse {
    pub notes: Vec<Note>,
    /// 音符ごとの確率(低い音の経路を採ったときは空)
    pub probability: Vec<f32>,
    /// 鳴らして比べた結果(比べたとき)
    pub low_voice: Option<LowVoice>,
    /// オクターブ違いと入れ替えた数
    pub swapped: usize,
}

/// 曲全体の音(モノラル)
#[derive(Clone, Copy)]
pub struct Song<'a> {
    pub field: &'a PhaseField,
    pub audio: &'a [f32],
    pub sample_rate: f32,
    /// `field` を作るときに使った、チューニングのずれ
    pub tuning_cents: f64,
}

/// 候補の音符と、手がかり `x`([`crate::phase_carrier::describe`])・確率 `p` から、残す音符を決め直す
pub fn refine(
    song: &Song,
    candidates: &[Note],
    x: &[Vec<f32>],
    p: &[f32],
    opts: &InverseOptions,
) -> Inverse {
    let r = rescore(song.field, candidates, x, p, &opts.rescore);
    let q = &r.probability;
    let kept = refine_scored(song.field, candidates, x, q, &Default::default());
    let mut out = Inverse {
        notes: kept.notes,
        probability: kept.probability,
        low_voice: None,
        swapped: r.swapped,
    };
    if opts.low_voice && !out.notes.is_empty() {
        let floor = select(q, 1.0);
        let notes: Vec<Note> = candidates
            .iter()
            .zip(q)
            .filter(|(_, q)| **q >= floor)
            .map(|(n, _)| *n)
            .collect();
        let carriers: Vec<Note> = track_wobble_carriers(song.field)
            .iter()
            .map(|n| n.note)
            .collect();
        let choice = choose_low_voice(
            song.field,
            &Spectrum::new(song.audio, song.sample_rate, song.tuning_cents),
            &notes,
            &carriers,
            song.sample_rate,
            song.audio.len(),
        );
        if choice.use_carriers {
            out.notes = carriers;
            out.probability.clear();
        }
        out.low_voice = Some(choice);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase_carrier::FEATURES;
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

    /// 倍音の和の音を足す(`gain(h)` は第 h 倍音の大きさ)
    fn add_tone(out: &mut [f32], n: &Note, gain: impl Fn(u32) -> f64) {
        let f = 440.0 * 2f64.powf((n.pitch as f64 - 69.0) / 12.0);
        let at = |s: f64| ((s * SR as f64) as usize).min(out.len());
        let r = at(n.start)..at(n.end);
        for (i, out) in r.clone().zip(&mut out[r]) {
            let t = i as f64 / SR as f64;
            let edge = ((t - n.start) / 0.004).min((n.end - t) / 0.004).min(1.0);
            let x: f64 = (1..=12)
                .map(|h| gain(h) * (h as f64 * TAU * f * (t - n.start)).sin())
                .sum();
            *out += (0.15 * edge * x) as f32;
        }
    }

    fn saw(h: u32) -> f64 {
        1.0 / h as f64
    }

    /// 決まった並びの数(0〜1)
    fn dice(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64
    }

    /// 定理 3.5: 1 つの型なら閉じた形と同じ。負の内積では何もしない。どの大きさよりも悪くならない
    #[test]
    fn gain_is_the_nonnegative_optimum() {
        let mut seed = 7;
        let energy = |r: &[f32], v: &[f32], g: f32| -> f32 {
            r.iter().zip(v).map(|(r, v)| (r - g * v).powi(2)).sum()
        };
        for _ in 0..50 {
            let r: Vec<f32> = (0..12).map(|_| dice(&mut seed) as f32 - 0.5).collect();
            let v: Vec<f32> = (0..12).map(|_| dice(&mut seed) as f32).collect();
            let g = best_gain(&r, &v);
            let p: f32 = r.iter().zip(&v).map(|(a, b)| a * b).sum();
            assert_eq!(g > 0.0, p > 0.0);
            let best = energy(&r, &v, g);
            assert!(best <= energy(&r, &v, 0.0) + 1e-6);
            if p > 0.0 {
                let n: f32 = v.iter().map(|v| v * v).sum();
                assert!((best - (energy(&r, &v, 0.0) - p * p / n)).abs() < 1e-5);
            }
            for x in [0.1, 0.5, 1.0, 3.0] {
                assert!(best <= energy(&r, &v, x) + 1e-6);
            }
            assert!((fit_gains(&[&v], &r).gains[0] - g).abs() < 1e-5);
        }
        // 型が 2 つでも、混ぜた大きさが元に戻る
        let (a, b) = ([1.0, 0.5, 0.3, 0.0], [0.0, 1.0, 0.0, 0.5]);
        let y: Vec<f32> = a.iter().zip(&b).map(|(a, b)| 2.0 * a + 0.7 * b).collect();
        let fit = fit_gains(&[&a, &b], &y);
        assert!((fit.gains[0] - 2.0).abs() < 0.02 && (fit.gains[1] - 0.7).abs() < 0.02);
        assert!(fit.loss < 1e-3);
        assert_eq!(fit_gains(&[], &y).gains.len(), 0);
    }

    /// 定理 3.1: 下がり方が足りない手は採らない。採った手の数 × 刻みは、最初の値を超えない
    #[test]
    fn descent_takes_only_clear_improvements_and_stops() {
        assert_eq!(descend(10.0, &[9.9, 9.85], 0.2), (None, 10.0));
        assert_eq!(descend(10.0, &[9.0, 9.5, 8.0], 0.2), (Some(2), 8.0));
        let (mut now, mut steps, mut seed) = (5.0f32, 0, 3);
        for _ in 0..10_000 {
            let next = now - dice(&mut seed) as f32 * 0.3;
            if let (Some(_), v) = descend(now, &[next.max(0.0)], 0.1) {
                now = v;
                steps += 1;
            }
        }
        assert!(steps as f32 * 0.1 <= 5.0 + 1e-3 && now >= 0.0, "{steps}");
    }

    /// 鋸歯状波のベースの上で、倍音の位置の偽の音は残りが小さく、本物のオクターブの和音は残りが大きい
    fn bass_and_octaves() -> (PhaseField, Vec<Note>, Vec<Note>, Vec<Note>) {
        let mut x = vec![0f32; (13.0 * SR) as usize];
        let (mut bass, mut octave, mut ghost) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..24 {
            let t = 0.4 + 0.5 * k as f64;
            let n = note(t, t + 0.4, 40 + [0, 3, 5, 7, 2, 8][k % 6]);
            add_tone(&mut x, &n, saw);
            bass.push(n);
            let up = Note {
                pitch: n.pitch + 12,
                ..n
            };
            if k % 3 == 1 {
                add_tone(&mut x, &up, saw);
                octave.push(up);
            } else {
                ghost.push(up);
                ghost.push(Note {
                    pitch: n.pitch + 19,
                    ..n
                });
            }
        }
        (PhaseField::new(&x, None, SR, 0.0), bass, octave, ghost)
    }

    /// 定理 3.2・3.3
    #[test]
    fn ghosts_are_explained_and_true_octaves_are_not() {
        let (field, bass, octave, ghost) = bass_and_octaves();
        let mut notes = bass.clone();
        notes.extend(&octave);
        notes.extend(&ghost);
        // ベースだけが確かな音符。本物のオクターブも偽の倍音も、まだ疑わしい候補
        let keep: Vec<bool> = (0..notes.len()).map(|i| i < bass.len()).collect();
        for rise in [false, true] {
            let share = unexplained(&field, &notes, &keep, rise);
            let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
            let (a, b) = (bass.len(), bass.len() + octave.len());
            let (low, real, fake) = (mean(&share[..a]), mean(&share[a..b]), mean(&share[b..]));
            assert!(low > 0.8, "ベース {low}");
            assert!(real > 0.5, "本物 {real}");
            assert!(fake < 0.3, "偽 {fake}");
        }
    }

    /// 選び直し: 元の確率が同じでも、偽の倍音だけが下がる。確率の和は変わらない
    #[test]
    fn rescoring_lowers_ghosts_only() {
        let (field, bass, octave, ghost) = bass_and_octaves();
        let mut notes = bass.clone();
        notes.extend(&octave);
        notes.extend(&ghost);
        let p: Vec<f32> = (0..notes.len())
            .map(|i| if i < bass.len() { 0.9 } else { 0.4 })
            .collect();
        let x = vec![vec![0.0; FEATURES.len()]; notes.len()];
        let opts = RescoreOptions {
            adapt: false,
            ..Default::default()
        };
        let q = rescore(&field, &notes, &x, &p, &opts).probability;
        let (a, b) = (bass.len(), bass.len() + octave.len());
        let lowest = q[a..b].iter().copied().fold(1.0, f32::min);
        let highest = q[b..].iter().copied().fold(0.0, f32::max);
        assert!(lowest > highest, "本物の最低 {lowest} 偽の最高 {highest}");
        let sum = |v: &[f32]| v.iter().sum::<f32>();
        assert!((sum(&p) - sum(&q)).abs() < 0.05);
        // 候補が少なければ何もしない
        assert_eq!(
            rescore(&field, &notes[..5], &x, &p[..5], &opts).probability,
            p[..5]
        );
    }

    /// 定理 3.4: サブ付きの音は基音の 1.5 倍が鳴らず、1 オクターブ下の音は鳴る
    #[test]
    fn sub_oscillator_differs_from_an_octave_down() {
        // 型は、鋸歯状波だけの曲から学ぶ
        let (field, bass, _, _) = bass_and_octaves();
        let spectra: Vec<Vec<f32>> = bass
            .iter()
            .map(|n| note_spectrum(&field, n, false))
            .collect();
        let pitches: Vec<u8> = bass.iter().map(|n| n.pitch).collect();
        let t = Templates::learn(&spectra, &pitches, &vec![true; bass.len()]);
        let losses = |sub: bool| {
            let mut x = vec![0f32; (2.0 * SR) as usize];
            let (up, down) = (note(0.5, 1.5, 55), note(0.5, 1.5, 43));
            if sub {
                add_tone(&mut x, &up, saw);
                add_tone(&mut x, &down, |h| if h == 1 { 1.0 } else { 0.0 });
            } else {
                add_tone(&mut x, &down, saw);
            }
            let field = PhaseField::new(&x, None, SR, 0.0);
            octave_losses(&t, &[], 55, &note_spectrum(&field, &up, false))
        };
        let (with_sub, low) = losses(true);
        assert!(with_sub < 0.5 * low, "サブ付き: {with_sub} / {low}");
        let (with_sub, low) = losses(false);
        assert!(low < 0.5 * with_sub, "1 オクターブ下: {with_sub} / {low}");
    }

    /// 高さと大きさの軌道どおりに鳴る
    #[test]
    fn rendering_follows_pitch_and_level() {
        let m = ModulatedNote {
            note: note(0.5, 1.5, 57),
            modulation: ModulationTrajectory {
                hop: 0.05,
                amp_db: (0..20)
                    .map(|i| if i < 10 { -10.0 } else { -30.0 })
                    .collect(),
                spectral_centroid_ratio: vec![1.2; 20],
                phase_coherence: Vec::new(),
            },
        };
        let y = synthesize(&[m], SR, (2.0 * SR) as usize);
        let rms = |a: f64, b: f64| {
            let v = &y[(a * SR as f64) as usize..(b * SR as f64) as usize];
            (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
        };
        assert!(rms(0.1, 0.4) < 1e-5);
        let drop = 20.0 * (rms(0.6, 0.9) / rms(1.1, 1.4)).log10();
        assert!((drop - 20.0).abs() < 2.0, "{drop} dB");
        let field = PhaseField::new(&y, None, SR, 0.0);
        let r = field.frame(0.6)..field.frame(0.9);
        let top = (LO..=TOP_PITCH).max_by(|a, b| field.mean(&r, *a).total_cmp(&field.mean(&r, *b)));
        assert_eq!(top, Some(57));
        // チューニングのずれた音は、ずれを渡せば同じ帯域に入る
        let f = |cents: f64| 440.0 * 2f64.powf(cents / 1200.0);
        let sine = |f: f64| -> Vec<f32> {
            (0..SR as usize)
                .map(|i| (TAU * f * i as f64 / SR as f64).sin() as f32)
                .collect()
        };
        let plain = Spectrum::new(&sine(f(0.0)), SR, 0.0);
        let bent = |cents| {
            plain
                .gap(&Spectrum::new(&sine(f(45.0)), SR, cents))
                .frame_db
        };
        assert!(bent(45.0) < 0.3 * bent(0.0), "{} {}", bent(45.0), bent(0.0));
        // 同じ音どうしの差は 0。音量だけの違いも 0
        let a = Spectrum::new(&y, SR, 0.0);
        let half: Vec<f32> = y.iter().map(|x| 0.5 * x).collect();
        let gap = a.gap(&Spectrum::new(&half, SR, 0.0));
        assert!(gap.average_db < 1e-3 && gap.frame_db < 1e-3, "{gap:?}");
    }

    /// ウォブルのベース: 1 拍ごとに高さが変わり、音量とフィルタが速く揺れる音では、
    /// 外れた高さの音符より、低い音の経路を鳴らした方が元の曲に近い。正しい音符なら経路には替えない
    #[test]
    fn wobble_bass_picks_the_carrier_by_rendering() {
        let hop = 0.02;
        let truth: Vec<Note> = (0..8)
            .map(|k| {
                let t = 0.3 + 0.9 * k as f64;
                note(t, t + 0.86, [33, 36, 31, 38][k % 4])
            })
            .collect();
        let wobble: Vec<ModulatedNote> = truth
            .iter()
            .map(|n| {
                let steps = ((n.end - n.start) / hop) as usize;
                let open = |i: usize| 0.5 - 0.5 * (TAU * 4.0 * i as f64 * hop).cos();
                ModulatedNote {
                    note: *n,
                    modulation: ModulationTrajectory {
                        hop,
                        amp_db: (0..steps).map(|i| -14.0 + 10.0 * open(i) as f32).collect(),
                        spectral_centroid_ratio: (0..steps)
                            .map(|i| 1.05 + 0.5 * open(i) as f32)
                            .collect(),
                        phase_coherence: Vec::new(),
                    },
                }
            })
            .collect();
        let x = synthesize(&wobble, SR, (8.0 * SR) as usize);
        let field = PhaseField::new(&x, None, SR, 0.0);
        let carriers: Vec<Note> = track_wobble_carriers(&field)
            .iter()
            .map(|n| n.note)
            .collect();
        let found = truth
            .iter()
            .filter(|t| {
                carriers
                    .iter()
                    .any(|c| c.pitch == t.pitch && (c.start - t.start).abs() < 0.1)
            })
            .count();
        assert!(found >= 7, "{carriers:?}");
        // 開いた所の倍音だけを拾った、よくある外れ方
        let wrong: Vec<Note> = truth
            .iter()
            .flat_map(|n| {
                (0..4).map(|k| {
                    let t = n.start + 0.1 + 0.2 * k as f64;
                    note(t, t + 0.1, n.pitch + 19)
                })
            })
            .collect();
        let original = Spectrum::new(&x, SR, 0.0);
        let choose = |v: &[Note]| choose_low_voice(&field, &original, v, &carriers, SR, x.len());
        let c = choose(&wrong);
        assert!(c.use_carriers, "{c:?}");
        assert!(c.carriers.low_db < 0.5 * c.notes.low_db, "{c:?}");
        let c = choose(&truth);
        assert!(!c.use_carriers, "{c:?}");
    }

    #[test]
    fn empty_input_gives_nothing() {
        for x in [Vec::new(), vec![0f32; 48_000]] {
            let field = PhaseField::new(&x, None, SR, 0.0);
            let song = Song {
                field: &field,
                audio: &x,
                sample_rate: SR,
                tuning_cents: 0.0,
            };
            let out = refine(&song, &[], &[], &[], &InverseOptions::default());
            assert!(out.notes.is_empty() && out.low_voice.is_none());
            assert!(unexplained(&field, &[], &[], false).is_empty());
            assert!(measure_voices(&field, &[]).is_empty());
            assert_eq!(synthesize(&[], SR, x.len()), vec![0.0; x.len()]);
            assert_eq!(
                Spectrum::new(&x, SR, 0.0)
                    .gap(&Spectrum::new(&x, SR, 0.0))
                    .frame_db,
                0.0
            );
        }
    }
}
