//! 高品質のタイムストレッチ: 打点をそのまま写し、打点の間を位相ボコーダで伸縮する。
//!
//! 1. 打点(アタック)をスペクトルの急な増えで見つけ、時間波形の立ち上がりまで位置を詰める([`find_onsets`])
//! 2. 打点で素材を区間に切る。各区間の頭 [`COPY_SECS`] は速さ 1 倍で写し(位相を回さないので元の波形のまま)、
//!    残りの長さで帳尻を合わせる。打点が前後へにじまないよう、区間のフレームは隣の区間の音を見ない
//! 3. 区間の中は、出力 1 フレーム前と同じ間隔だけ手前の入力を並べて分析し、その位相の進みを出力に足す
//!    (Puckette の位相固定)。周波数の山の周りのビンは同じだけ回し、和音・声がぼやけないようにする
//! 4. 回転は全チャンネル共通で、全チャンネルのエネルギーから決める(左右の位相の関係 = 定位が変わらない。
//!    左右が逆相で中央〈M〉が空の素材でも働く)
//!
//! オフライン処理(確保する)。オーディオスレッドでは使わない。

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::sync::Arc;

type Spec = Vec<Complex<f32>>;

/// 打点の後、速さ 1 倍で写す長さ(秒)
const COPY_SECS: f32 = 0.030;
/// 写した後のフレームが見てよい、打点からの距離(秒)。これより手前(打った瞬間)は見せない
const GUARD_SECS: f32 = 0.015;
/// 前の区間からのつなぎの長さ(打点の手前、秒)
const JOIN_SECS: f32 = 0.003;
/// 打点どうしの最短の間隔(秒)
const MIN_GAP_SECS: f32 = 0.040;
/// 打点が、決まった時刻で鳴らしたい所(ワープマーカー)のものとみなす近さ(秒)
const ANCHOR_SECS: f32 = 0.010;
/// 1 フレームの窓に対するずらし幅(1/8 = 87.5% 重なり)
const OVERLAP: usize = 8;

/// 打点で切った 1 区間。`t` は出力、`s` は入力の位置(サンプル)
struct Segment {
    t0: usize,
    t1: usize,
    s0: f64,
    s1: f64,
    /// 頭が打点か(曲の頭の区間は違う)
    onset: bool,
}

/// `channels` を `out_len` サンプルに伸縮する。引数の意味は [`crate::stretch::stretch_channels`] と同じ
pub fn hq_channels(
    channels: &[&[f32]],
    sample_rate: f32,
    out_len: usize,
    src_pos: impl Fn(usize) -> f64,
) -> Vec<Vec<f32>> {
    hq_anchored(channels, sample_rate, out_len, src_pos, &[])
}

/// [`hq_channels`] に、決まった時刻で鳴らしたい入力の位置(`anchors`。前から順)を足したもの。すぐそばの打点は、
/// 見つけた頭と `anchors` の間を速さ 1 倍で写し、`anchors` の所がちょうどその時刻になるように置く。空なら同じ
pub fn hq_anchored(
    channels: &[&[f32]],
    sample_rate: f32,
    out_len: usize,
    src_pos: impl Fn(usize) -> f64,
    anchors: &[f64],
) -> Vec<Vec<f32>> {
    let mut outs = vec![vec![0.0f32; out_len]; channels.len()];
    let len = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    if len == 0 || out_len == 0 {
        return outs;
    }
    let secs = |s: f32| ((s * sample_rate) as usize).max(1);
    let join = secs(JOIN_SECS);
    let segs = segments(
        &find_onsets(channels, sample_rate),
        out_len,
        secs(MIN_GAP_SECS),
        &src_pos,
        (anchors, secs(ANCHOR_SECS) as f64),
    );
    // 窓は約 85ms(44.1 / 48kHz で 4096 点)。雑音っぽい区間は短い窓で(長い窓は粒がにじむ)
    let long = ((0.085 * sample_rate) as usize)
        .next_power_of_two()
        .clamp(1024, 16_384);
    let mut engines = [Frames::new(long), Frames::new(long / 4)];
    let mut carry = Carry::default();
    for (i, g) in segs.iter().enumerate() {
        let from = if g.onset {
            g.t0.saturating_sub(join)
        } else {
            g.t0
        };
        let engine = &mut engines[usize::from(is_noisy(channels, g))];
        let job = Job {
            from,
            last: i + 1 == segs.len(),
            sample_rate,
        };
        let part = render_segment(channels, engine, g, &job, &mut carry, &src_pos);
        for (out, p) in outs.iter_mut().zip(&part) {
            for (k, v) in p.iter().enumerate() {
                let t = from + k;
                // 打点の手前だけ、前の区間から入れ替える(両端がなめらかな S 字)
                let w = if t < g.t0 {
                    let x = (k as f32 + 0.5) / (g.t0 - from) as f32;
                    x * x * (3.0 - 2.0 * x)
                } else {
                    1.0
                };
                out[t] = out[t] * (1.0 - w) + v * w;
            }
        }
    }
    outs
}

/// 打点の入力の位置を出力の位置に直して、区間に切る。`anchors` は (時刻を決めた入力の位置, 近さ)
fn segments(
    onsets: &[usize],
    out_len: usize,
    min_gap: usize,
    src_pos: &impl Fn(usize) -> f64,
    (anchors, near): (&[f64], f64),
) -> Vec<Segment> {
    // `src_pos` は単調に増えるので二分探索
    let time_of = |s: f64| {
        let (mut lo, mut hi) = (0usize, out_len);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if src_pos(mid) >= s {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    };
    let mut cuts: Vec<(usize, f64, bool)> = vec![(0, src_pos(0), false)];
    for &s in onsets {
        let i = anchors.partition_point(|&a| a < s as f64 - near);
        let lo = match anchors.get(i).filter(|&&a| a <= s as f64 + near) {
            Some(&a) => (time_of(a) as f64 + s as f64 - a).round().max(0.0) as usize,
            None => time_of(s as f64),
        };
        let (pt, ps, p_onset) = cuts[cuts.len() - 1];
        // 頭のすぐ後ろの打点は、頭そのものを打点とみなす(頭から写し始めれば足りる)
        if !p_onset && lo < min_gap && s as f64 - ps < min_gap as f64 {
            if s as f64 >= ps {
                cuts[0].2 = true;
            }
            continue;
        }
        if lo >= out_len || lo < pt + min_gap / 2 || (s as f64) < ps + min_gap as f64 / 2.0 {
            continue;
        }
        cuts.push((lo, s as f64, true));
    }
    (0..cuts.len())
        .map(|i| {
            let (t0, s0, onset) = cuts[i];
            let (t1, s1) = cuts
                .get(i + 1)
                .map_or((out_len, src_pos(out_len)), |c| (c.0, c.1));
            Segment {
                t0,
                t1,
                s0,
                s1,
                onset,
            }
        })
        .collect()
}

/// 前の区間の終わりのフレームのビンごとの回転と大きさ。打点の前後で鳴り続けている音(打楽器の下の
/// パッドなど)の位相を、区間の境目でつなぐのに使う
#[derive(Default)]
struct Carry {
    rot: Spec,
    mag: Vec<f32>,
}

/// 区間の作り方
struct Job {
    /// 出力の始まり(打点なら、つなぎの分だけ手前)
    from: usize,
    /// 最後の区間(素材の終わりまで見てよい)
    last: bool,
    sample_rate: f32,
}

/// 1 区間を作る。返すのは出力の `job.from`〜`g.t1`
fn render_segment(
    channels: &[&[f32]],
    fr: &mut Frames,
    g: &Segment,
    job: &Job,
    carry: &mut Carry,
    src_pos: &impl Fn(usize) -> f64,
) -> Vec<Vec<f32>> {
    let &Job {
        from,
        last,
        sample_rate,
    } = job;
    let n = fr.n;
    let hop = n / OVERLAP;
    let half = (n / 2) as isize;
    let in_len = channels.iter().map(|c| c.len()).max().unwrap_or(0) as isize;
    let mut outs = vec![vec![0.0f32; g.t1 - from]; channels.len()];
    let mut wsum = vec![0.0f32; g.t1 - from];

    // 打点の後の、速さ 1 倍で写す長さ
    let copy = if g.onset {
        let room = ((g.t1 - g.t0) as f64).min(g.s1 - g.s0).max(0.0) * 0.5;
        (COPY_SECS as f64 * sample_rate as f64).min(room) as usize
    } else {
        0
    };
    let guard = ((GUARD_SECS * sample_rate) as usize).min(copy / 2);
    let head = g.t0 + copy;
    let (p0, p1) = (src_pos(head), src_pos(g.t1));
    let map = |t: usize| -> f64 {
        if t <= head || p1 <= p0 {
            return g.s0 + (t - g.t0) as f64;
        }
        let u = (src_pos(t) - p0) / (p1 - p0);
        let s = g.s0 + copy as f64;
        s + u * (g.s1 - s)
    };
    // 隣の区間の音は見ない(打点が前後にじまないように)
    let s0 = g.s0.round() as isize;
    let right = if last { in_len } else { g.s1.round() as isize };
    let left_head = if g.onset {
        s0 - (g.t0 - from) as isize
    } else {
        0
    };

    let bins = n / 2 + 1;
    let one = Complex::new(1.0f32, 0.0);
    // 前のフレーム: 出力の中心・入力の中心・見てよい左端・各チャンネルのスペクトル・ビンごとの回転
    let mut prev: Option<(usize, isize, isize, Vec<Spec>)> = None;
    let mut rot = vec![one; bins];
    let mut next = vec![one; bins];
    let mut mag = vec![0.0f32; bins];
    let mut peaks: Vec<usize> = Vec::new();
    let mut t = g.t0;
    loop {
        let a = map(t).round() as isize;
        let sustain = copy > 0 && t > head;
        let left = if sustain {
            s0 + guard as isize
        } else {
            left_head
        };
        if a - half >= in_len {
            break; // 素材が尽きた
        }
        let power = |x: &[Spec], k: usize| -> f32 { x.iter().map(|x| x[k].norm_sqr()).sum() };
        let spec = match prev.take() {
            None => {
                let spec = fr.spectra(channels, &[a], left..right).remove(0);
                for (k, m) in mag.iter_mut().enumerate() {
                    *m = power(&spec, k);
                }
                if g.onset && carry.rot.len() == bins {
                    keep_steady(carry, &mag, &mut peaks, &mut rot);
                }
                spec
            }
            // 速さ 1 倍の所: 回転は前のフレームのまま
            Some((pt, pa, pleft, _)) if a - pa == (t - pt) as isize && pleft == left => {
                fr.spectra(channels, &[a], left..right).remove(0)
            }
            Some((pt, pa, pleft, pspec)) => {
                let back = a - (t - pt) as isize;
                let pspec = if pleft == left {
                    pspec
                } else {
                    fr.spectra(channels, &[pa], left..right).remove(0)
                };
                let mut got = fr.spectra(channels, &[a, back], left..right);
                let before = got.remove(1);
                let spec = got.remove(0);
                for (k, m) in mag.iter_mut().enumerate() {
                    *m = power(&spec, k);
                }
                find_peaks(&mag, &mut peaks);
                let mut from_bin = 0;
                for (i, &p) in peaks.iter().enumerate() {
                    // 山の周り(隣の山との間でいちばん低い所まで)は同じだけ回す
                    let to_bin = peaks.get(i + 1).map_or(bins, |&q| valley(&mag, p, q));
                    let mut c = Complex::new(0.0f32, 0.0);
                    for j in p.saturating_sub(1)..=(p + 1).min(bins - 1) {
                        for (x, y) in pspec.iter().zip(&before) {
                            c += x[j] * rot[j] * y[j].conj();
                        }
                    }
                    let l = c.norm();
                    let r = if l > 1e-20 { c / l } else { one };
                    next[from_bin..to_bin].fill(r);
                    from_bin = to_bin;
                }
                std::mem::swap(&mut rot, &mut next);
                spec
            }
        };
        // 合成: 見てよい範囲だけを足し、足した窓の 2 乗の和で割る
        let start = a - half;
        let lo = (left - start).max(0) as usize;
        let hi = (right - start).clamp(0, n as isize) as usize;
        let out_start = t as isize - half;
        let floor = if sustain { g.t0 + guard } else { from } as isize;
        let lo = lo.max((floor - out_start).max(0) as usize);
        let hi = hi.min((g.t1 as isize - out_start).max(0) as usize);
        for (out, x) in outs.iter_mut().zip(&spec) {
            let y = fr.inverse(x, &rot);
            for i in lo..hi {
                out[(out_start + i as isize) as usize - from] += y[i].re;
            }
        }
        for i in lo..hi {
            wsum[(out_start + i as isize) as usize - from] += fr.window[i] * fr.window[i];
        }
        prev = Some((t, a, left, spec));
        if t >= g.t1 {
            // 次の区間の頭は、同じ出力・入力の位置を中心にしたフレームから始まる
            carry.mag.clear();
            if let Some((_, _, _, spec)) = &prev {
                carry.mag.extend((0..bins).map(|k| power(spec, k)));
            }
            carry.rot.clone_from(&rot);
            break;
        }
        // 区間の終わりにも必ず 1 フレーム置く(次の打点の直前まで音が届くように)
        t = (t + hop).min(g.t1);
    }
    for out in outs.iter_mut() {
        for (o, w) in out.iter_mut().zip(&wsum) {
            if *w > 1e-4 {
                *o /= *w;
            } else {
                *o = 0.0;
            }
        }
    }
    outs
}

/// 打点の前後で大きさの変わらない山(鳴り続けている音)だけ、前の区間の回転を引き継ぐ。
/// ほかのビンは回さない(打点は元の波形のまま)。`mag` は打点の後の半分だけを見たフレームの大きさの 2 乗で、
/// `carry.mag` は打点の前の半分だけを見たもの(窓は左右対称なので、鳴り続けている音なら同じ大きさになる)
fn keep_steady(carry: &Carry, mag: &[f32], peaks: &mut Vec<usize>, rot: &mut [Complex<f32>]) {
    let top = carry.mag.iter().copied().fold(0.0f32, f32::max);
    if top <= 0.0 {
        return;
    }
    find_peaks(&carry.mag, peaks);
    let bins = mag.len();
    for &p in peaks.iter() {
        let around = p.saturating_sub(1)..(p + 2).min(bins);
        let before: f32 = carry.mag[around.clone()].iter().sum();
        let after: f32 = mag[around].iter().sum();
        // −50 dB より小さい山は追わない。前後の差が 4 dB までなら鳴り続けているとみなす
        if carry.mag[p] < top * 1e-5 || after > before * 2.5 || before > after * 2.5 {
            continue;
        }
        // 山のすそ(半分の窓は山の幅が広い)まで
        rot[p.saturating_sub(3)..(p + 4).min(bins)].fill(carry.rot[p]);
    }
}

/// 両側 2 ビンより大きい所を山とする(無ければ 0)
fn find_peaks(mag: &[f32], peaks: &mut Vec<usize>) {
    peaks.clear();
    for k in 0..mag.len() {
        let lo = k.saturating_sub(2);
        let hi = (k + 2).min(mag.len() - 1);
        if mag[k] > 0.0
            && (lo..=hi).all(|j| j == k || mag[j] < mag[k] || (j > k && mag[j] == mag[k]))
        {
            peaks.push(k);
        }
    }
    if peaks.is_empty() {
        peaks.push(0);
    }
}

/// 山 `p` と `q` の間でいちばん低い所
fn valley(mag: &[f32], p: usize, q: usize) -> usize {
    (p + 1..=q)
        .min_by(|a, b| mag[*a].total_cmp(&mag[*b]))
        .unwrap_or(q)
}

/// 窓付きの短時間フーリエ変換(行きと帰り)
struct Frames {
    n: usize,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    buf: Spec,
    scratch: Spec,
}

impl Frames {
    fn new(n: usize) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let (fft, ifft) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let zero = Complex::new(0.0, 0.0);
        let scratch = fft
            .get_inplace_scratch_len()
            .max(ifft.get_inplace_scratch_len());
        Frames {
            n,
            window: (0..n)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
                .collect(),
            fft,
            ifft,
            buf: vec![zero; n],
            scratch: vec![zero; scratch],
        }
    }

    /// 各 `centers` を中心にした全チャンネルのスペクトル(`[中心][チャンネル][ビン]`)。
    /// `visible` の外は無音とみなす。実数の波形を 2 本ずつ 1 回の変換で済ませる
    fn spectra(
        &mut self,
        channels: &[&[f32]],
        centers: &[isize],
        visible: std::ops::Range<isize>,
    ) -> Vec<Vec<Spec>> {
        let jobs: Vec<(&[f32], isize)> = centers
            .iter()
            .flat_map(|c| channels.iter().map(move |ch| (*ch, *c)))
            .collect();
        let n = self.n;
        let bins = n / 2 + 1;
        let mut flat: Vec<Spec> = Vec::with_capacity(jobs.len());
        for pair in jobs.chunks(2) {
            let get = |job: Option<&(&[f32], isize)>, i: usize| -> f32 {
                let Some((ch, c)) = job else {
                    return 0.0;
                };
                let j = c - (n / 2) as isize + i as isize;
                if j < 0 || !visible.contains(&j) {
                    return 0.0;
                }
                ch.get(j as usize).copied().unwrap_or(0.0)
            };
            for (i, b) in self.buf.iter_mut().enumerate() {
                let w = self.window[i];
                *b = Complex::new(get(pair.first(), i) * w, get(pair.get(1), i) * w);
            }
            self.fft
                .process_with_scratch(&mut self.buf, &mut self.scratch);
            let z = &self.buf;
            let split = |second: bool| -> Spec {
                (0..bins)
                    .map(|k| {
                        let (a, b) = (z[k], z[(n - k) % n].conj());
                        if second {
                            (a - b) * Complex::new(0.0, -0.5)
                        } else {
                            (a + b) * 0.5
                        }
                    })
                    .collect()
            };
            flat.push(split(false));
            if pair.len() > 1 {
                flat.push(split(true));
            }
        }
        let mut out = Vec::with_capacity(centers.len());
        let mut it = flat.into_iter();
        for _ in centers {
            out.push(it.by_ref().take(channels.len()).collect());
        }
        out
    }

    /// 回転を掛けて波形に戻し、合成の窓を掛ける(実部が波形)
    fn inverse(&mut self, x: &Spec, rot: &[Complex<f32>]) -> &[Complex<f32>] {
        let n = self.n;
        let scale = 1.0 / n as f32;
        for (k, (x, r)) in x.iter().zip(rot).enumerate() {
            let v = x * r * scale;
            self.buf[k] = v;
            if k > 0 && k < n - k {
                self.buf[n - k] = v.conj();
            }
        }
        self.ifft
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        for (b, w) in self.buf.iter_mut().zip(&self.window) {
            b.re *= w;
        }
        &self.buf
    }
}

/// 区間が雑音っぽいか(打楽器の余韻・シンバルなど)。いちばん大きいチャンネルで見る
fn is_noisy(channels: &[&[f32]], g: &Segment) -> bool {
    let cut = |c: &'_ [f32]| {
        let a = (g.s0.max(0.0) as usize).min(c.len());
        let b = (g.s1.max(0.0) as usize).clamp(a, c.len());
        (a, b)
    };
    let energy = |c: &[f32]| {
        let (a, b) = cut(c);
        c[a..b].iter().map(|v| v * v).sum::<f32>()
    };
    let Some(ch) = channels
        .iter()
        .max_by(|a, b| energy(a).total_cmp(&energy(b)))
    else {
        return false;
    };
    let (a, b) = cut(ch);
    // 短すぎて測れない区間は、窓の長い方で扱うより短い方が安全
    crate::stretch::noisiness(&ch[a..b]) > crate::stretch::NOISY
}

/// 打点の位置(サンプル、昇順)。全チャンネルのスペクトルの対数の増え方を、ビンの平均で見る
/// (鳴り続けている和音の上の打楽器も、音量の変化が小さくても高い帯域の増えで見つかる)
pub fn find_onsets(channels: &[&[f32]], sample_rate: f32) -> Vec<usize> {
    let len = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let n = ((0.0213 * sample_rate) as usize)
        .next_power_of_two()
        .clamp(256, 4096);
    let hop = n / 4;
    if len < n {
        return Vec::new();
    }
    let mut fr = Frames::new(n);
    let bins = n / 2 + 1;
    let count = len / hop + 1;
    let power: Vec<Vec<f32>> = (0..count)
        .map(|k| {
            let spec = fr
                .spectra(channels, &[(k * hop) as isize], 0..len as isize)
                .remove(0);
            (0..bins)
                .map(|b| spec.iter().map(|x| x[b].norm_sqr()).sum())
                .collect()
        })
        .collect();
    // 聞こえない小ささ(いちばん大きいビンから −70 dB)の増減は数えない
    let peak = power.iter().flatten().copied().fold(0.0f32, f32::max);
    if peak <= 0.0 {
        return Vec::new();
    }
    let floor = peak * 1e-7;
    let db: Vec<Vec<f32>> = power
        .iter()
        .map(|p| p.iter().map(|v| 10.0 * (v + floor).log10()).collect())
        .collect();
    // 2 フレーム(窓の半分)前からの増えの平均(dB)
    let flux: Vec<f32> = (0..count)
        .map(|k| {
            let Some(before) = k.checked_sub(2) else {
                return 0.0;
            };
            let sum: f32 = db[k]
                .iter()
                .zip(&db[before])
                .map(|(a, b)| (a - b).max(0.0))
                .sum();
            sum / bins as f32
        })
        .collect();
    let mut out: Vec<usize> = Vec::new();
    // 素材の終わりぎわは、途切れることで高い帯域が増えて見えるので見ない
    for k in 0..(len - n / 2) / hop {
        let around = &flux[k.saturating_sub(3)..(k + 4).min(count)];
        if flux[k] < around.iter().copied().fold(0.0, f32::max) {
            continue;
        }
        // 周り 0.2 秒の中央値からの突き出し(雑音は、増減がいつも少しある)
        let mut near: Vec<f32> = flux[k.saturating_sub(20)..(k + 21).min(count)].to_vec();
        near.sort_by(f32::total_cmp);
        if flux[k] < ONSET_DB.max(near[near.len() / 2] * 2.0) {
            continue;
        }
        let at = refine_onset(channels, k * hop, n, sample_rate);
        let gap = (MIN_GAP_SECS * sample_rate) as usize;
        if out.last().map_or(true, |p| at >= p + gap) {
            out.push(at);
        }
    }
    out
}

/// 打点とみなす、ビンの平均の増え(dB)
const ONSET_DB: f32 = 4.0;

/// 打点の位置を、時間波形の立ち上がりの頭まで詰める。差分(高い音ほど強く出る)の 0.5ms ごとの
/// エネルギーが、手前 3ms の平均からいちばん増える所
fn refine_onset(channels: &[&[f32]], center: usize, n: usize, sample_rate: f32) -> usize {
    let block = ((0.0005 * sample_rate) as usize).max(4);
    let len = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let back = 6;
    let from = center.saturating_sub(n / 2 + back * block);
    let to = (center + n / 2).min(len);
    let blocks = to.saturating_sub(from) / block;
    let energy: Vec<f32> = (0..blocks)
        .map(|b| {
            let a = from + b * block;
            channels
                .iter()
                .map(|c| {
                    let w = &c[a.min(c.len())..(a + block + 1).min(c.len())];
                    w.windows(2).map(|p| (p[1] - p[0]).powi(2)).sum::<f32>()
                })
                .sum()
        })
        .collect();
    let peak = energy.iter().copied().fold(0.0f32, f32::max);
    let mut best = (0.0f32, center);
    for b in back..blocks {
        let before = energy[b - back..b].iter().sum::<f32>() / back as f32;
        // 後ろ 1ms も続けて大きいこと(1 点の跳ねでは決めない)
        let after = energy[b].min(energy.get(b + 1).copied().unwrap_or(0.0) * 4.0);
        let rise = (after - before).max(0.0) / (before + peak * 1e-3);
        // 増え方がいちばん急な所のうち、十分に大きくなった所
        let score = rise.min(300.0) * (after / peak.max(1e-20)).sqrt();
        if score > best.0 {
            best = (score, from + b * block);
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stretch::{phase_vocoder_channels, wsola_channels};

    const SR: f32 = 48_000.0;
    const TAU: f32 = std::f32::consts::TAU;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// 倍音のある和音(持続音。うなりが起きないよう、近い倍音の重ならない音の組)
    fn chord(secs: f32) -> Vec<f32> {
        (0..(SR * secs) as usize)
            .map(|i| {
                let t = i as f32 / SR;
                PARTIALS.iter().map(|(f, a)| a * (TAU * f * t).sin()).sum()
            })
            .collect()
    }
    const PARTIALS: [(f32, f32); 6] = [
        (130.8, 0.12),
        (196.0, 0.10),
        (329.6, 0.10),
        (523.3, 0.06),
        (784.0, 0.04),
        (1318.5, 0.03),
    ];

    /// `f` の成分の、時間による音量の揺れ(標準偏差 / 平均)。持続音なら 0 が理想
    fn wobble(x: &[f32], f: f32) -> f32 {
        let win = 4800;
        let env: Vec<f32> = (0..(x.len() - win) / 480)
            .map(|k| {
                let (mut re, mut im) = (0.0f32, 0.0f32);
                for i in 0..win {
                    let w = 0.5 - 0.5 * (TAU * i as f32 / win as f32).cos();
                    let p = TAU * f * (k * 480 + i) as f32 / SR;
                    re += x[k * 480 + i] * w * p.cos();
                    im += x[k * 480 + i] * w * p.sin();
                }
                (re * re + im * im).sqrt()
            })
            .collect();
        let mean = env.iter().sum::<f32>() / env.len() as f32;
        let var = env.iter().map(|e| (e - mean).powi(2)).sum::<f32>() / env.len() as f32;
        var.sqrt() / mean
    }

    fn mean_wobble(x: &[f32]) -> f32 {
        PARTIALS.iter().map(|(f, _)| wobble(x, *f)).sum::<f32>() / PARTIALS.len() as f32
    }

    fn noise(seed: &mut u32) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// 0.25 秒ごとの打撃音(雑音の短い頭 + 胴鳴り)。最初は 0.1 秒の所
    fn hits(n: usize) -> Vec<f32> {
        let mut seed = 1;
        (0..n)
            .map(|i| {
                let v = noise(&mut seed);
                let Some(k) = i.checked_sub(4_800) else {
                    return 0.0;
                };
                let t = (k % 12_000) as f32 / SR;
                0.5 * v * (-t / 0.004).exp() + 0.3 * (TAU * 180.0 * t).sin() * (-t / 0.05).exp()
            })
            .collect()
    }

    /// 3 通りの方法で `f` 倍の長さにする(WSOLA・標準の位相ボコーダ・高品質)
    fn three(x: &[f32], f: f64) -> [Vec<f32>; 3] {
        let n = (x.len() as f64 * f) as usize;
        let map = |i: usize| i as f64 / f;
        [
            wsola_channels(&[x], SR, n, map).remove(0),
            phase_vocoder_channels(&[x], n, map).remove(0),
            hq_channels(&[x], SR, n, map).remove(0),
        ]
    }

    /// 頭と終わりを除いた真ん中
    fn body(x: &[f32]) -> &[f32] {
        &x[12_000..x.len() - 24_000]
    }

    fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(a, b)| a + b).collect()
    }

    /// 高い帯域だけにする(差分を 3 回)。パッドの下の打点の形を見る
    fn highs(x: &[f32]) -> Vec<f32> {
        let mut y = x.to_vec();
        for _ in 0..3 {
            y = y.windows(2).map(|w| w[1] - w[0]).collect();
        }
        y
    }

    /// 打点ごとの、頭 20ms の波形のずれ(元の打点に対する dB。位置は ±10ms まで合わせる。小さいほど元のまま)と、
    /// 打点の直前 20ms(−2ms まで)の大きさの、打点の頭に対する dB(手前へのにじみ・二重打ち)
    fn attack(x: &[f32], y: &[f32], f: f64) -> (f32, f32) {
        let (mut err, mut whole, mut pre) = (0.0f32, 0.0f32, 0.0f32);
        for k in 2..10 {
            let s = 4_800 + k * 12_000;
            let t = (s as f64 * f).round() as usize;
            let orig = &x[s..s + 960];
            err += (t - 480..t + 480)
                .map(|t| {
                    let d = orig
                        .iter()
                        .zip(&y[t..t + 960])
                        .map(|(a, b)| (a - b).powi(2));
                    d.sum::<f32>()
                })
                .fold(f32::MAX, f32::min);
            whole += orig.iter().map(|v| v * v).sum::<f32>();
            pre += y[t - 960..t - 96].iter().map(|v| v * v).sum::<f32>();
        }
        (
            10.0 * (err / whole).log10(),
            10.0 * (pre / whole).max(1e-12).log10(),
        )
    }

    #[test]
    fn sustained_sounds_wobble_less_than_wsola() {
        // 和音と、低く厚い和音(倍音 8 つずつの 3 音。WSOLA は切り貼りの継ぎ目でうねる)
        let low: Vec<f32> = (0..144_000)
            .map(|i| {
                let t = i as f32 / SR;
                let note = |f: f32| -> f32 {
                    (1..=8)
                        .map(|h| (TAU * f * h as f32 * t).sin() * 0.1 / h as f32)
                        .sum()
                };
                note(82.4) + note(123.5) + note(164.8)
            })
            .collect();
        let of_low = |x: &[f32]| {
            [82.4f32, 123.5, 164.8, 370.5]
                .map(|f| wobble(x, f))
                .iter()
                .sum::<f32>()
                / 4.0
        };
        let c = chord(3.0);
        for f in [1.5, 1.25, 0.8] {
            let [w, p, h] = three(&c, f);
            let [w, p, h] = [&w, &p, &h].map(|x| mean_wobble(body(x)) * 100.0);
            println!("和音 x{f}: 音量の揺れ WSOLA {w:.2}% / 標準 PV {p:.2}% / HQ {h:.2}%");
            assert!(h < w * 0.3, "{f}: {h} / {w}");
            let [w, p, h] = three(&low, f);
            assert!(
                (rms(body(&h)) / rms(&low) - 1.0).abs() < 0.02,
                "音量はそのまま"
            );
            let [w, p, h] = [&w, &p, &h].map(|x| of_low(body(x)) * 100.0);
            println!("低い和音 x{f}: 音量の揺れ WSOLA {w:.2}% / 標準 PV {p:.2}% / HQ {h:.2}%");
            assert!(h < w * 0.3 && h < 2.0, "{f}: {h} / {w}");
        }
    }

    #[test]
    fn attacks_stay_as_they_were() {
        let x = hits(144_000);
        for f in [1.5, 1.25, 0.8] {
            let y = three(&x, f);
            let [w, p, h] = [0, 1, 2].map(|i| attack(&x, &y[i], f));
            println!(
                "打点 x{f}: 波形のずれ WSOLA {:.1} / 標準 PV {:.1} / HQ {:.1} dB、手前へのにじみ {:.1} / {:.1} / {:.1} dB",
                w.0, p.0, h.0, w.1, p.1, h.1
            );
            assert!(h.0 < -30.0 && h.0 < w.0 - 10.0, "{f}: {h:?} / {w:?}");
            assert!(h.1 < -35.0, "{f}: {h:?}");
        }
    }

    #[test]
    fn a_pad_keeps_sounding_under_the_drums() {
        // 打点で切っても、下で鳴り続けている和音は途切れず、打点も元の形のまま
        let pad = chord(3.0);
        let drums: Vec<f32> = hits(144_000).iter().map(|v| v * 0.5).collect();
        let x = mix(&drums, &pad);
        let src = mean_wobble(&x[12_000..120_000]) * 100.0;
        for f in [1.5, 1.25, 0.8] {
            let y = three(&x, f);
            let [w, p, h] = [0, 1, 2].map(|i| mean_wobble(body(&y[i])) * 100.0);
            let [aw, ap, ah] = [0, 1, 2].map(|i| attack(&highs(&x), &highs(&y[i]), f));
            println!(
                "打楽器の下の和音 x{f}: 揺れ 元 {src:.2}% WSOLA {w:.2}% / 標準 PV {p:.2}% / HQ {h:.2}%、\
                 打点の高域のずれ {:.1} / {:.1} / {:.1} dB",
                aw.0, ap.0, ah.0
            );
            assert!(h < w && h < p * 0.5, "{f}: {h} / {w} / {p}");
            assert!(ah.0 < -20.0 && ah.0 < aw.0 - 10.0, "{f}: {ah:?} / {aw:?}");
        }
    }

    #[test]
    fn a_vibrato_voice_stays_close_to_the_ideal() {
        // ビブラート(5Hz ±50 セント)の声。理想は、音程の動きをゆっくりにして作り直したもの
        let voice = |n: usize, f: f64| -> Vec<f32> {
            let mut ph = 0.0f64;
            (0..n)
                .map(|i| {
                    let t = i as f64 / f / SR as f64;
                    let cents = 0.5 * (std::f64::consts::TAU * 5.0 * t).sin();
                    ph += std::f64::consts::TAU * 220.0 * 2f64.powf(cents / 12.0) / SR as f64;
                    (1..=6)
                        .map(|h| ((ph * h as f64).sin() / h as f64 * 0.2) as f32)
                        .sum()
                })
                .collect()
        };
        let x = voice(144_000, 1.0);
        for f in [1.5, 0.8] {
            let n = (x.len() as f64 * f) as usize;
            let ideal = voice(n, f);
            // 短時間の振幅スペクトルの差(dB)
            let mut fr = Frames::new(2048);
            let mut dist = |y: &[f32]| {
                let (mut num, mut den) = (0.0f32, 0.0f32);
                for c in (12_000..n as isize - 24_000).step_by(1024) {
                    let s = fr.spectra(&[&ideal, y], &[c], 0..n as isize).remove(0);
                    for (a, b) in s[0].iter().zip(&s[1]) {
                        num += (a.norm() - b.norm()).powi(2);
                        den += a.norm_sqr();
                    }
                }
                10.0 * (num / den).log10()
            };
            let [w, p, h] = three(&x, f).map(|y| dist(&y));
            println!(
                "ビブラートの声 x{f}: 理想との差 WSOLA {w:.1} / 標準 PV {p:.1} / HQ {h:.1} dB"
            );
            assert!(h < w - 10.0 && h < p, "{f}: {h} / {w} / {p}");
        }
    }

    #[test]
    fn stereo_image_is_kept() {
        // 左に寄せた和音 + 右に寄せた打楽器を M/S で渡す。左右の大きさの比と、両者の混ざり具合が変わらない
        let (pad, drums) = (chord(3.0), hits(144_000));
        let l: Vec<f32> = pad
            .iter()
            .zip(&drums)
            .map(|(p, d)| p * 0.9 + d * 0.2)
            .collect();
        let r: Vec<f32> = pad
            .iter()
            .zip(&drums)
            .map(|(p, d)| p * 0.3 + d * 0.8)
            .collect();
        let m: Vec<f32> = l.iter().zip(&r).map(|(l, r)| (l + r) * 0.5).collect();
        let s: Vec<f32> = l.iter().zip(&r).map(|(l, r)| (l - r) * 0.5).collect();
        let n = 216_000;
        let y = hq_channels(&[&m, &s], SR, n, |i| i as f64 / 1.5);
        let l2 = mix(&y[0], &y[1]);
        let r2: Vec<f32> = y[0].iter().zip(&y[1]).map(|(m, s)| m - s).collect();
        // 和音だけの成分(3 倍 = 9.5 dB の差)
        let part = |x: &[f32], f: f32| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, v) in x.iter().enumerate() {
                let p = (TAU as f64) * f as f64 * i as f64 / SR as f64;
                re += *v as f64 * p.cos();
                im += *v as f64 * p.sin();
            }
            (re * re + im * im).sqrt() as f32
        };
        // (打楽器の胴鳴り 180Hz に重ならない所で見る)
        for (f, _) in PARTIALS.into_iter().filter(|p| p.0 > 300.0) {
            let ratio = part(body(&l2), f) / part(body(&r2), f);
            assert!((ratio - 3.0).abs() < 0.1, "{f} Hz の左右の比: {ratio}");
        }
        // 左右が逆相(中央が空)の素材でも、逆相のまま同じ大きさで伸びる
        let y = hq_channels(&[&vec![0.0; pad.len()], &pad], SR, n, |i| i as f64 / 1.5);
        assert!(y[0].iter().all(|v| v.abs() < 1e-4));
        assert!((rms(body(&y[1])) / rms(&pad) - 1.0).abs() < 0.02);
        assert!(mean_wobble(body(&y[1])) < 0.01);
    }

    #[test]
    fn unchanged_speed_returns_the_input() {
        let x = mix(&hits(96_000), &chord(2.0));
        for offset in [0usize, 7_000] {
            let n = x.len() - offset;
            let y = hq_channels(&[&x], SR, n, |i| (i + offset) as f64).remove(0);
            let err: Vec<f32> = x[offset..].iter().zip(&y).map(|(a, b)| a - b).collect();
            assert!(rms(&err) < 1e-4, "{}", rms(&err));
        }
    }

    #[test]
    fn noise_keeps_its_level() {
        let mut seed = 7;
        let x: Vec<f32> = (0..96_000).map(|_| noise(&mut seed) * 0.3).collect();
        assert!(find_onsets(&[&x], SR).is_empty(), "雑音に打点は無い");
        for f in [1.5, 0.8] {
            let [w, _, h] = three(&x, f);
            let db = |y: &[f32]| 20.0 * (rms(&y[9_600..y.len() - 9_600]) / rms(&x)).log10();
            println!("雑音 x{f}: 音量 WSOLA {:.2} / HQ {:.2} dB", db(&w), db(&h));
            assert!(db(&h).abs() < 1.2, "{}", db(&h));
        }
    }

    #[test]
    fn odd_inputs_are_handled() {
        // 空・短い素材・素材より先を読む・同じ所を読み続ける
        assert_eq!(
            hq_channels(&[&[]], SR, 10, |i| i as f64),
            vec![vec![0.0; 10]]
        );
        assert!(hq_channels(&[&[1.0; 8]], SR, 0, |i| i as f64)[0].is_empty());
        let short = hq_channels(&[&[0.5; 300]], SR, 600, |i| i as f64 / 2.0).remove(0);
        assert!(short.iter().all(|v| v.is_finite()) && rms(&short[100..400]) > 0.2);
        let x = chord(0.5);
        let y = hq_channels(&[&x], SR, 48_000, |i| i as f64 * 2.0).remove(0);
        assert!(rms(&y[2_400..9_600]) > 0.1 && rms(&y[15_000..]) < 1e-6);
        let y = hq_channels(&[&x], SR, 9_600, |_| 5_000.0).remove(0);
        assert!(y.iter().all(|v| v.is_finite()));
        for sr in [8_000.0, 96_000.0, 192_000.0] {
            let y = hq_channels(&[&x], sr, 30_000, |i| i as f64 * 0.8).remove(0);
            assert!(y.iter().all(|v| v.is_finite() && v.abs() < 1.0));
        }
    }
}
