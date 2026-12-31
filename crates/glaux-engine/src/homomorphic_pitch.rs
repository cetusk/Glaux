//! フィルタと音量が激しく動く音(ウォブルなど)から、フィルタの形を知らずに音の高さを取り出す
//! (曲から起こす機能。調査文書 13.30・13.32・13.33 節)。
//!
//! 入力は曲全体の音(と、左右の差)だけ。
//!
//! 処理は `proofs/GlauxTheory/HomomorphicPitch.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 5.1 | 対数を取れば、音量と傾きだけのフィルタは、滑らかな成分を引くと厳密に消える(緩やかなフィルタならほぼ消える) | [`lifter`] |
//! | 5.2 | 基音が無くても、隣り合う倍音の間隔から `f₀` が出る。`f₀` は自己相関が正になるいちばん小さいずらし方 | [`nacf`]・[`HomomorphicPitchField`] |
//! | 5.3 | 大きさで割った自己相関は、音量の動きによらない | [`nacf`] |
//! | 5.4 | 動くフィルタを付けた搬送波は、固定のスペクトルより必ずよく合う | [`carrier_fit`] |
//! | 5.5 | どれか 1 つの帯域に隣り合う倍音が 2 本あれば、帯域をまとめた証拠は正のまま | [`BANDS`] ごとの証拠の最大 |
//!
//! 定理は、音が 1 つだけのときの性質。曲全体の音では、ドラムの帯域の広い雑音・和音・ほかの音の倍音が同じ帯域に重なるので、
//! これだけで音符を決めず、候補が本物かを見る手がかり([`describe`])にして、[`crate::phase_carrier`] の証拠へ足す。
//! 定理 5.4 の手がかり([`describe_carrier`])と、経路から取り出した音符([`carrier_notes`])は、足しても良くならなかったので
//! 比べるためにだけ残してある。
//!
//! 倍音の無い音(正弦波のベースなど)には倍音の間隔の証拠が無い。[`guarded_rescore`] が、この手がかりを足す前の判定へ戻す
//! (`proofs/GlauxTheory/OffsetKnee.lean` の定理 7.6)。
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::inverse_render::{rescore, RescoreOptions};
use crate::notefit::Note;
use crate::phase_carrier::{hann, select, EvidenceModel, PhaseField};
use crate::tensor_fold::left_right;
use rustfft::{num_complex::Complex, FftPlanner};
use std::ops::Range;

type C = Complex<f32>;

/// 同時に使うスレッドの上限
const THREADS: usize = 8;
/// 0 での割り算を避ける値
const TINY: f32 = 1e-12;

// ---- 定理 5.1: 滑らかな成分を引く --------------------------------------------

/// 対数スペクトル `x` から、前後 `w` 個ずつの移動平均を引く(定理 5.1)。1 次式は厳密に消え、
/// 窓の中で 1 次式から `δ` 以内しか外れないフィルタなら、残りは `2δ` 以内。端では、あるところまでの平均を引く
/// (端の `w` 個だけは傾きが残る)
pub fn lifter(x: &[f32], w: usize) -> Vec<f32> {
    let mut sum = Vec::with_capacity(x.len() + 1);
    sum.push(0f64);
    for v in x {
        sum.push(sum[sum.len() - 1] + *v as f64);
    }
    x.iter()
        .enumerate()
        .map(|(i, v)| {
            let (a, b) = (i.saturating_sub(w), (i + w + 1).min(x.len()));
            v - ((sum[b] - sum[a]) / (b - a) as f64) as f32
        })
        .collect()
}

// ---- 定理 5.2・5.3: 大きさで割った自己相関 ------------------------------------

/// 線形の周波数の自己相関を、大きさ(ずらさないときの値)で割ったもの(定理 5.2・5.3)
pub fn nacf(p: &[f32], lag: usize) -> f32 {
    let e: f32 = p.iter().map(|x| x * x).sum();
    if e <= 0.0 {
        return 0.0;
    }
    p.iter()
        .zip(p.get(lag..).unwrap_or_default())
        .map(|(a, b)| a * b)
        .sum::<f32>()
        / e
}

/// `p[f]` と `p[f + lag]`(半端なずらし方は線形に補間)の相関係数。
/// 重なる所だけの平均を引くので、どの高さも同じだけ含む雑音の床は 0 になる
fn lag_correlation(p: &[f32], lag: f32) -> f32 {
    let (i, w) = (lag as usize, lag.fract());
    if i + 2 >= p.len() {
        return 0.0;
    }
    let n = p.len() - i - 1;
    let (a, b0, b1) = (&p[..n], &p[i..i + n], &p[i + 1..i + 1 + n]);
    let (mut sa, mut sb, mut aa, mut bb, mut ab) = (0f32, 0f32, 0f32, 0f32, 0f32);
    for ((a, x), y) in a.iter().zip(b0).zip(b1) {
        let b = x * (1.0 - w) + y * w;
        sa += a;
        sb += b;
        aa += a * a;
        bb += b * b;
        ab += a * b;
    }
    let n = n as f32;
    let (va, vb) = (aa - sa * sa / n, bb - sb * sb / n);
    if va <= TINY || vb <= TINY {
        return 0.0;
    }
    (ab - sa * sb / n) / (va * vb).sqrt()
}

// ---- 定理 5.5: 帯域ごとの証拠 ------------------------------------------------

/// 高さの証拠を見る帯域(Hz): 低い音・中低域・中高域
pub const BANDS: [(f32, f32); 3] = [(30.0, 600.0), (150.0, 1200.0), (400.0, 3500.0)];
/// 調べる音の高さ(MIDI)
pub const LO: usize = 24;
pub const HI: usize = 84;
const PITCHES: usize = HI - LO + 1;
/// 半音の中のずれ(デチューン・ピッチの揺れ)を見る点(セント)
const CENTS: [f64; 3] = [-25.0, 0.0, 25.0];
/// 取っておくスペクトルの上限(Hz)
const TOP_HZ: f32 = 4000.0;
/// 引く移動平均の、片側の幅(Hz)。倍音の間隔より広く、フィルタの山より狭い
const LIFTER_HZ: f32 = 130.0;
/// 対数を取るときの床(その時刻のいちばん強い所から。−60dB)。時刻ごとの割合なので、音量の動きに影響されない
const FLOOR: f32 = 1e-6;
/// 残りの山の上限(自然対数のパワー。約 17dB)。1 本だけ強い倍音に引きずられないように
const PEAK_TOP: f32 = 4.0;
/// これより静かな時刻(曲のいちばん大きい所から)は、音が無いとみなす
const SILENT: f32 = 1e-6;

/// 時刻・高さごとの、フィルタと音量の動きによらない音の高さの確からしさ
pub struct HomomorphicPitchField {
    /// フレームの間隔(秒)
    pub hop: f64,
    pub frames: usize,
    tuning: f64,
    /// 周波数の番号 1 つの幅(Hz)
    bin_hz: f64,
    bins: usize,
    /// 大きさのスペクトル(フレーム × 周波数の番号)
    amp: Vec<f32>,
    /// 倍音の間隔の証拠(定理 5.2。帯域の最大)
    spacing: Vec<f32>,
    /// 実ケプストラムの証拠(帯域の最大)
    cepstrum: Vec<f32>,
    /// いちばん目立つ低い音の経路(無ければ None)
    path: Vec<Option<u8>>,
}

fn hz(midi: f64, tuning_cents: f64) -> f64 {
    440.0 * 2f64.powf((midi + tuning_cents / 100.0 - 69.0) / 12.0)
}

/// 高さ 1 つ分の、ずらし方と余弦の表
struct Lags {
    /// 帯域ごと・ずれごとの、基音の間隔(周波数の番号)
    f0: [f32; CENTS.len()],
    /// 帯域ごと・ずれごとの余弦(平均を引いて、大きさを 1 にしたもの)
    cosine: Vec<[Vec<f32>; CENTS.len()]>,
}

impl HomomorphicPitchField {
    /// `side` は (L − R) / 2(モノラルなら None)。`tuning_cents` だけずらした音の高さに合わせる
    pub fn new(
        mid: &[f32],
        side: Option<&[f32]>,
        sr: f32,
        tuning_cents: f64,
    ) -> HomomorphicPitchField {
        let _job = budget::heavy();
        let (left, right) = left_right(mid, side);
        // 窓は約 170ms(48kHz で 8192 点、刻み 5.9Hz)
        let n = ((sr as f64 * 0.17) as usize).next_power_of_two().max(64);
        let hop_n = (n / 4).max(1);
        let frames = if mid.is_empty() {
            0
        } else {
            mid.len().div_ceil(hop_n)
        };
        let bin_hz = sr as f64 / n as f64;
        let bins = ((TOP_HZ as f64 / bin_hz) as usize).min(n / 2 - 1);
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
        let w = hann(n);
        let norm = 1.0 / w.iter().sum::<f32>();
        let amp = budget::par_ranges(frames, THREADS, |range| {
            let mut buf = vec![C::new(0.0, 0.0); n];
            let mut out = Vec::with_capacity(range.len() * bins);
            for t in range {
                let first = (t * hop_n) as isize - (n / 2) as isize;
                for (i, c) in buf.iter_mut().enumerate() {
                    let k = usize::try_from(first + i as isize).ok();
                    *c = k
                        .filter(|k| *k < left.len())
                        .map_or(C::default(), |k| C::new(left[k], right[k]) * (w[i] * norm));
                }
                fft.process(&mut buf);
                // 左を実部・右を虚部に入れたので、正負の周波数のパワーの和が左右の和になる
                out.extend((0..bins).map(|k| {
                    let other = if k == 0 { 0 } else { n - k };
                    (0.5 * (buf[k].norm_sqr() + buf[other].norm_sqr())).sqrt()
                }));
            }
            out
        })
        .concat();
        let mut field = HomomorphicPitchField {
            hop: hop_n as f64 / sr as f64,
            frames,
            tuning: tuning_cents,
            bin_hz,
            bins,
            amp,
            spacing: Vec::new(),
            cepstrum: Vec::new(),
            path: Vec::new(),
        };
        field.measure();
        field.path = field.trace();
        field
    }

    fn band(&self, b: (f32, f32)) -> Range<usize> {
        let at = |x: f32| ((x as f64 / self.bin_hz) as usize).min(self.bins);
        at(b.0)..at(b.1)
    }

    fn measure(&mut self) {
        let bands = BANDS.map(|b| self.band(b));
        let lags: Vec<Lags> = (LO..=HI)
            .map(|p| {
                let f0 = CENTS.map(|c| (hz(p as f64, self.tuning + c) / self.bin_hz) as f32);
                let cosine = bands
                    .iter()
                    .map(|r| {
                        f0.map(|f0| {
                            let mut v: Vec<f32> = r
                                .clone()
                                .map(|k| (std::f32::consts::TAU * k as f32 / f0).cos())
                                .collect();
                            standardize(&mut v);
                            v
                        })
                    })
                    .collect();
                Lags { f0, cosine }
            })
            .collect();
        let w = ((LIFTER_HZ as f64 / self.bin_hz).round() as usize).max(1);
        let loudest = self.amp.iter().copied().fold(0.0, f32::max);
        let rows = budget::par_map(self.frames, THREADS, |t| {
            let a = &self.amp[t * self.bins..(t + 1) * self.bins];
            let top = a.iter().copied().fold(0.0, f32::max);
            if top * top <= SILENT * loudest * loudest || top <= 0.0 {
                return (vec![0f32; PITCHES], vec![0f32; PITCHES]);
            }
            let scale = 1.0 / (top * top);
            let log: Vec<f32> = a.iter().map(|x| (x * x * scale + FLOOR).ln()).collect();
            // 山だけを残す(負にならないスペクトル。定理 5.2 の前提)
            let peaks: Vec<f32> = lifter(&log, w)
                .into_iter()
                .map(|x| x.clamp(0.0, PEAK_TOP))
                .collect();
            pitch_evidence(&peaks, &bands, &lags)
        });
        let (mut spacing, mut cepstrum) = (Vec::new(), Vec::new());
        for (s, c) in rows {
            spacing.extend(s);
            cepstrum.extend(c);
        }
        (self.spacing, self.cepstrum) = (spacing, cepstrum);
    }

    fn cell(&self, v: &[f32], t: usize, pitch: usize) -> f32 {
        if t < self.frames && (LO..=HI).contains(&pitch) {
            v[t * PITCHES + pitch - LO]
        } else {
            0.0
        }
    }

    /// 倍音の間隔の証拠(−1〜1)
    pub fn spacing(&self, t: usize, pitch: usize) -> f32 {
        self.cell(&self.spacing, t, pitch)
    }

    /// 実ケプストラムの証拠(−1〜1)
    pub fn cepstrum(&self, t: usize, pitch: usize) -> f32 {
        self.cell(&self.cepstrum, t, pitch)
    }

    /// 高さの確からしさ(2 つの証拠の平均)
    pub fn confidence(&self, t: usize, pitch: usize) -> f32 {
        0.5 * (self.spacing(t, pitch) + self.cepstrum(t, pitch))
    }

    pub fn frame(&self, secs: f64) -> usize {
        ((secs / self.hop).round().max(0.0) as usize).min(self.frames.saturating_sub(1))
    }

    /// 経路の高さ
    pub fn path(&self, t: usize) -> Option<u8> {
        self.path.get(t).copied().flatten()
    }

    /// いちばん目立つ低い音の経路(ビタビ。高さを移る代償だけ)
    fn trace(&self) -> Vec<Option<u8>> {
        const N: usize = PATH_HI - LO + 1;
        const REST: usize = N;
        let best = |s: &[f32]| {
            (0..s.len())
                .max_by(|a, b| s[*a].total_cmp(&s[*b]))
                .unwrap_or(REST)
        };
        let mut score = [0f32; N + 1];
        let mut back: Vec<[u8; N + 1]> = Vec::with_capacity(self.frames);
        for t in 0..self.frames {
            let b = best(&score);
            let (mut from, mut next) = ([0u8; N + 1], [0f32; N + 1]);
            for s in 0..=N {
                let stay = score[s] >= score[b] - PATH_JUMP;
                from[s] = if stay { s } else { b } as u8;
                let gain = if s == REST {
                    PATH_REST
                } else {
                    self.confidence(t, LO + s)
                };
                next[s] = score[s].max(score[b] - PATH_JUMP) + gain;
            }
            let top = next.iter().copied().fold(f32::MIN, f32::max);
            score = next.map(|x| x - top);
            back.push(from);
        }
        let mut path = vec![None; self.frames];
        let mut s = best(&score);
        for (t, from) in back.iter().enumerate().rev() {
            path[t] = (s != REST).then_some((LO + s) as u8);
            s = from[s] as usize;
        }
        path
    }

    /// 区間の大きさのスペクトル
    fn amps(&self, r: &Range<usize>) -> Vec<&[f32]> {
        r.clone()
            .filter(|t| *t < self.frames)
            .map(|t| &self.amp[t * self.bins..(t + 1) * self.bins])
            .collect()
    }

    /// 区間を、高さ `pitch` の搬送波で説明したときの合い方([`carrier_fit`])
    pub fn carrier_fit(&self, r: &Range<usize>, pitch: f64) -> CarrierFit {
        carrier_fit(&self.amps(r), (hz(pitch, self.tuning) / self.bin_hz) as f32)
    }
}

/// 経路が通る高さの上限(MIDI)
const PATH_HI: usize = 64;
/// 音が無い状態の点と、高さを移る代償
const PATH_REST: f32 = 0.12;
const PATH_JUMP: f32 = 0.6;

/// 平均を引いて、大きさを 1 にする
fn standardize(v: &mut [f32]) {
    let mean = v.iter().sum::<f32>() / v.len().max(1) as f32;
    let e = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>();
    let k = if e > TINY { 1.0 / e.sqrt() } else { 0.0 };
    v.iter_mut().for_each(|x| *x = (*x - mean) * k);
}

/// 1 フレームの、高さごとの (倍音の間隔の証拠, ケプストラムの証拠)。どちらも帯域の最大(定理 5.5)
fn pitch_evidence(peaks: &[f32], bands: &[Range<usize>], lags: &[Lags]) -> (Vec<f32>, Vec<f32>) {
    let mut spacing = vec![f32::MIN; PITCHES];
    let mut cepstrum = vec![f32::MIN; PITCHES];
    for (b, r) in bands.iter().enumerate() {
        let x = &peaks[r.clone()];
        let mut unit = x.to_vec();
        standardize(&mut unit);
        for (p, l) in lags.iter().enumerate() {
            // 帯域に倍音が 3 本入らない高さは、この帯域では見ない
            if l.f0[1] * 3.0 > x.len() as f32 {
                continue;
            }
            // 自己相関はずれに鈍い(低い次数の倍音しか見ない)ので、半音の真ん中だけで測る
            let at = |k: f32| {
                let lag = l.f0[1] * k;
                // 窓の山 1 つの幅より狭いずらし方は、同じ山との重なりになる
                if lag < 4.5 || lag > 0.7 * x.len() as f32 {
                    None
                } else {
                    Some(lag_correlation(x, lag))
                }
            };
            let mean = |v: &[f32]| {
                let v: Vec<f32> = v.iter().filter_map(|k| at(*k)).collect();
                if v.is_empty() {
                    0.0
                } else {
                    v.iter().sum::<f32>() / v.len() as f32
                }
            };
            // f₀ は、自己相関が正になるいちばん小さいずらし方(定理 5.2)。
            // 半分・3 分の 1 のずらし方でも重なるなら、本当の基音はもっと低い
            let own = mean(&[1.0, 2.0, 3.0, 4.0]);
            let half = mean(&[0.5, 1.5, 2.5]);
            let third = mean(&[1.0 / 3.0, 2.0 / 3.0, 4.0 / 3.0, 5.0 / 3.0]);
            spacing[p] = spacing[p].max(own - half.max(third).max(0.0));
            let c = l.cosine[b]
                .iter()
                .map(|c| c.iter().zip(&unit).map(|(a, b)| a * b).sum::<f32>())
                .fold(f32::MIN, f32::max);
            cepstrum[p] = cepstrum[p].max(c);
        }
    }
    let fix = |v: Vec<f32>| -> Vec<f32> {
        v.into_iter()
            .map(|x| if x == f32::MIN { 0.0 } else { x })
            .collect()
    };
    let raw = fix(cepstrum);
    // 1 オクターブ下・12 度下の高さも同じ山に乗る。上の高さの方がよく合うなら、その分を引く
    let lifted = (0..PITCHES)
        .map(|p| {
            let up = |k: usize| raw.get(p + k).copied().unwrap_or(0.0);
            raw[p] - up(12).max(up(19)).max(0.0) * 0.5
        })
        .collect();
    (fix(spacing), lifted)
}

// ---- 定理 5.4: 動くフィルタを付けた搬送波 --------------------------------------

/// 区間のスペクトルを搬送波で説明した残り(元の大きさの 2 乗の和に対する割合。0 = 完全に説明できる)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarrierFit {
    /// 時刻によらない 1 つのスペクトル(どんな形でもよい。最良は時刻の平均)
    pub fixed: f32,
    /// 高さ `f₀` の搬送波 × 時刻ごとに動く**滑らかな**フィルタ
    pub filtered: f32,
}

/// 大きさのスペクトルの並び `amps` を、基音の間隔 `f0`(周波数の番号)の搬送波で説明する(定理 5.4)。
///
/// フィルタの形を縛らないと、1 オクターブ下など、どんな搬送波でも残りは 0 になる(`free_filter_explains_any_carrier`)。
/// そこで、倍音ごとの大きさの対数を両隣の倍音とならした(1 : 2 : 1)ものだけをフィルタとして許す。
/// 1 つおきにしか山が無ければ(1 オクターブ下の搬送波)、ならした値が下がって残りが増える
pub fn carrier_fit(amps: &[&[f32]], f0: f32) -> CarrierFit {
    let bins = amps.first().map_or(0, |a| a.len());
    let energy: f32 = amps.iter().flat_map(|a| a.iter()).map(|x| x * x).sum();
    let count = ((bins as f32 - 2.0) / f0.max(1.0)) as usize;
    if energy <= TINY || count < 2 || f0 < 1.0 {
        return CarrierFit {
            fixed: 1.0,
            filtered: 1.0,
        };
    }
    let mut left = 0f32;
    for k in 0..bins {
        let mean = amps.iter().map(|a| a[k]).sum::<f32>() / amps.len() as f32;
        left += amps.iter().map(|a| (a[k] - mean).powi(2)).sum::<f32>();
    }
    let mut rest = 0f32;
    let mut model = vec![0f32; bins];
    for a in amps {
        let top = a.iter().copied().fold(0.0, f32::max).max(TINY);
        // 倍音ごとの大きさ(いちばん近い所の山)
        let at: Vec<f32> = (1..=count)
            .map(|h| {
                let k = (f0 * h as f32).round() as usize;
                let v = &a[k.saturating_sub(1)..(k + 2).min(bins)];
                (v.iter().copied().fold(0.0, f32::max) / top + 1e-3).ln()
            })
            .collect();
        model.iter_mut().for_each(|x| *x = 0.0);
        let smoothed: Vec<f32> = (0..count)
            .map(|h| {
                let (a, b) = (at[h.saturating_sub(1)], at[(h + 1).min(count - 1)]);
                (0.25 * a + 0.5 * at[h] + 0.25 * b).exp()
            })
            .collect();
        for (h, g) in smoothed.iter().enumerate() {
            let x = f0 * (h + 1) as f32;
            let k = x.round() as usize;
            for (i, m) in model
                .iter_mut()
                .enumerate()
                .take(k + 3)
                .skip(k.saturating_sub(2))
            {
                *m = m.max(g * lobe(i as f32 - x));
            }
        }
        // 全体の大きさは、負にならない最小 2 乗で合わせる
        let (mut p, mut q) = (0f32, 0f32);
        for (y, m) in a.iter().zip(&model) {
            p += y * m;
            q += m * m;
        }
        let g = if q > 0.0 { (p / q).max(0.0) } else { 0.0 };
        rest += a
            .iter()
            .zip(&model)
            .map(|(y, m)| (y - g * m).powi(2))
            .sum::<f32>();
    }
    CarrierFit {
        fixed: left / energy,
        filtered: rest / energy,
    }
}

/// ハン窓の山の形(周波数の番号でのずれ `x`。真ん中が 1)
fn lobe(x: f32) -> f32 {
    let x = x.abs();
    if x < 1e-3 {
        return 1.0;
    }
    if (x - 1.0).abs() < 1e-3 {
        return 0.5;
    }
    if x >= 2.0 {
        return 0.0;
    }
    let y = std::f32::consts::PI * x;
    y.sin() / (y * (1.0 - x * x))
}

// ---- 低い音の候補 -------------------------------------------------------------

/// 経路から、低い音の音符を取り出す。高さの変わり目と、鳴り続けたまま全帯域が立ち上がって位相が飛ぶ所で区切り、
/// 始まりは `phase` の時間の細かい立ち上がりに合わせる
pub fn carrier_notes(field: &HomomorphicPitchField, phase: &PhaseField) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    let mut t = 0;
    while t < field.frames {
        let Some(p) = field.path(t) else {
            t += 1;
            continue;
        };
        let from = t;
        while t < field.frames && field.path(t) == Some(p) {
            t += 1;
        }
        let (a, b) = (from as f64 * field.hop, t as f64 * field.hop);
        if t - from < 2 {
            continue;
        }
        let head = phase.onset_time_near(a, 0.1);
        let mut start = head;
        for cut in phase.restarts(p as usize, head + 0.08, b - 0.06) {
            out.push(note(start, cut, p));
            start = cut;
        }
        out.push(note(start, b.max(start + 0.05), p));
    }
    out
}

fn note(start: f64, end: f64, pitch: u8) -> Note {
    Note {
        start,
        end,
        pitch,
        vel: 90,
    }
}

// ---- 候補の手がかり -------------------------------------------------------------

/// 手がかりの名前([`describe`] の並び)
pub const FEATURES: [&str; 7] = [
    "間隔とケプストラムの確からしさ",
    "確からしさの、いちばんの競争相手との差",
    "確からしさの増え方",
    "間隔の証拠",
    "ケプストラムの証拠",
    "経路の上",
    "経路が移った",
];

/// 動くフィルタの搬送波(定理 5.4)の手がかりの名前([`describe_carrier`] の並び)。
/// 足しても良くならなかったので、[`extend_features`] には入れていない(調査文書 13.30 節)
pub const CARRIER_FEATURES: [&str; 3] = [
    "動くフィルタの搬送波の合い方",
    "搬送波の合い方の、オクターブ違いとの差",
    "動くフィルタと固定の差",
];

/// 候補の手がかりを測る範囲。測れない候補なら None
fn body(field: &HomomorphicPitchField, n: &Note) -> Option<Range<usize>> {
    if field.frames < 8 || !(LO..=HI).contains(&(n.pitch as usize)) {
        return None;
    }
    // 窓(約 170ms)の半分は立ち上がりの前に掛かるので、少し後ろから見る
    let s = field.frame(n.start + 0.06);
    let e = field
        .frame(n.end.min(n.start + 0.45))
        .clamp(s + 1, field.frames.max(s + 1));
    Some(s..e.max(s + 2).min(field.frames.max(s + 1)))
}

/// 候補の手がかりを測る。範囲の外の高さは 0
pub fn describe(field: &HomomorphicPitchField, n: &Note) -> [f32; FEATURES.len()] {
    let p = n.pitch as usize;
    let Some(body) = body(field, n) else {
        return [0.0; FEATURES.len()];
    };
    let before = field.frame((n.start - 0.25).max(0.0))..field.frame((n.start - 0.08).max(0.0)) + 1;
    let mean = |r: &Range<usize>, f: &dyn Fn(usize) -> f32| {
        r.clone().map(f).sum::<f32>() / r.len().max(1) as f32
    };
    let sure = |q: usize| mean(&body, &|t| field.confidence(t, q));
    let own = sure(p);
    let rival = (LO..=HI)
        .filter(|q| q.abs_diff(p) > 1)
        .map(sure)
        .fold(f32::MIN, f32::max);
    let on = |t: usize| f32::from(u8::from(field.path(t) == Some(n.pitch)));
    let share = mean(&body, &on);
    let moved = field.path(before.start) != Some(n.pitch);
    [
        own,
        own - rival,
        own - mean(&before, &|t| field.confidence(t, p)),
        mean(&body, &|t| field.spacing(t, p)),
        mean(&body, &|t| field.cepstrum(t, p)),
        share,
        if moved { share } else { 0.0 },
    ]
}

/// 動くフィルタの搬送波で説明した残りの手がかりを測る。範囲の外の高さは 0
pub fn describe_carrier(field: &HomomorphicPitchField, n: &Note) -> [f32; CARRIER_FEATURES.len()] {
    let Some(body) = body(field, n) else {
        return [0.0; CARRIER_FEATURES.len()];
    };
    let p = n.pitch as f64;
    let fit = field.carrier_fit(&body, p);
    let other = [-12.0, 12.0]
        .iter()
        .map(|o| field.carrier_fit(&body, p + o).filtered)
        .fold(f32::MAX, f32::min);
    [fit.filtered, other - fit.filtered, fit.fixed - fit.filtered]
}

/// 同梱の係数([`extend_features`] で足した並びに合う)。譜起こしのモデルの活性がある場合・無い場合。
/// 自分の曲と自動生成の曲(普通の曲とウォブルの曲)で学んだもの(調査文書 13.30 節)
pub fn evidence_model(with_prior: bool) -> EvidenceModel {
    let json = include_str!("../data/homomorphic_evidence.json");
    let [with, without]: [EvidenceModel; 2] = serde_json::from_str(json).unwrap_or_default();
    if with_prior {
        with
    } else {
        without
    }
}

/// [`evidence_model`] と同じ並びの係数を、GM の SoundFont で鳴らした自動生成の曲と、ベースを正弦波にした曲も足して
/// 学び直したもの(調査文書 13.33 節。本番の既定)。足す前の係数は、SoundFont の混ざる普通の曲で音符がわずかに悪くなった
pub fn combined_model(with_prior: bool) -> EvidenceModel {
    let json = include_str!("../data/combined_evidence.json");
    let [with, without]: [EvidenceModel; 2] = serde_json::from_str(json).unwrap_or_default();
    if with_prior {
        with
    } else {
        without
    }
}

/// 立っている倍音とみなす、隣の半音からの飛び出し(dB)
const STANDING_DB: f32 = 3.0;
/// いちばん強い立っている倍音(基音からの dB)が、下以下なら純音(1)、上以上なら倍音のある音(0)。間は直線
const PURE_DB: (f32, f32) = (-30.0, -20.0);

/// 倍音の無さ(1 = 基音だけの純音、0 = 倍音のある音)。第 2〜6 倍音のうち、隣の半音より強く立っているものだけを見るので、
/// ドラムの雑音など、倍音の位置にあるだけの音は数えない
pub fn purity(field: &PhaseField, n: &Note) -> f32 {
    let strongest = field
        .overtones(n)
        .into_iter()
        .filter(|(_, stands)| *stands >= STANDING_DB)
        .fold(f32::MIN, |a, (level, _)| a.max(level));
    ((PURE_DB.1 - strongest) / (PURE_DB.1 - PURE_DB.0)).clamp(0.0, 1.0)
}

/// 純音の下支え: 倍音の無い音(`purity` = 1)の対数オッズは、倍音の間隔を見ない重みの `plain` より下げない。
/// 倍音のある音(`purity` = 0)は `full` のまま(`proofs/GlauxTheory/OffsetKnee.lean` の `pureToneFloor`)
pub fn pure_tone_floor(plain: f32, full: f32, purity: f32) -> f32 {
    full + purity * (plain - full).max(0.0)
}

/// 選び直し([`rescore`])まで終えた、候補ごとの確率と、残すかどうか。`base` は [`crate::phase_carrier::describe`] の
/// 手がかり、`wide` は [`extend_features`] で足した手がかり、`plain`・`full` はそれぞれの重み。
///
/// 選び直しは曲の中で確率の和を保ち、残すしきい値([`select`])も全部の候補から決まるので、確率に下支えを掛けるだけでは
/// 後の段で薄まる。2 つの重みで別々にしきい値まで決め、しきい値からの余裕(対数オッズの差)どうしに
/// [`pure_tone_floor`] を掛ける。だから、`plain` で残る純音は必ず残り、倍音のある音の残し方は `full` だけのときと変わらない
pub fn guarded_rescore(
    field: &PhaseField,
    notes: &[Note],
    (base, plain): (&[Vec<f32>], &EvidenceModel),
    (wide, full): (&[Vec<f32>], &EvidenceModel),
) -> (Vec<f32>, Vec<bool>) {
    let logit = |p: f32| {
        let p = p.clamp(1e-6, 1.0 - 1e-6);
        (p / (1.0 - p)).ln()
    };
    let score = |x: &[Vec<f32>], model: &EvidenceModel| -> (Vec<f32>, f32) {
        let p: Vec<f32> = x.iter().map(|x| model.probability(x)).collect();
        let q = rescore(field, notes, x, &p, &RescoreOptions::default()).probability;
        let floor = logit(select(&q, 1.0));
        (q, floor)
    };
    let ((plain, low), (full, floor)) = (score(base, plain), score(wide, full));
    let out = budget::par_map(notes.len(), THREADS, |i| {
        let (a, b) = (logit(plain[i]) - low, logit(full[i]) - floor);
        // 下支えの要らない候補は、倍音の無さを測らない
        if a <= b {
            return (full[i], b >= 0.0);
        }
        let z = pure_tone_floor(a, b, purity(field, &notes[i]));
        (1.0 / (1.0 + (-(z + floor)).exp()), z >= 0.0)
    });
    out.into_iter().unzip()
}

/// 候補ごとの手がかりを、`x`([`crate::phase_carrier::describe`] の並び)の後ろに足す
pub fn extend_features(field: &HomomorphicPitchField, notes: &[Note], x: &mut [Vec<f32>]) {
    let more = budget::par_map(notes.len(), THREADS, |i| describe(field, &notes[i]));
    for (x, m) in x.iter_mut().zip(more) {
        x.extend(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const SR: f32 = 48_000.0;

    /// 鋸歯状波の倍音に、時刻・周波数で変わる大きさ `gain(周波数, 秒)` を掛けて足す(理想の動くフィルタ)
    fn add_saw(
        out: &mut [f32],
        pitch: f64,
        span: (f64, f64),
        gain: impl Fn(f64, f64) -> f64 + Sync,
    ) {
        let f0 = hz(pitch, 0.0);
        let top = ((6000.0 / f0) as usize).min(120);
        let (a, b) = ((span.0 * SR as f64) as usize, (span.1 * SR as f64) as usize);
        let b = b.min(out.len());
        // フィルタは 1ms ごとに動かす
        for (block, s) in out[a..b].chunks_mut(48).enumerate() {
            let t0 = span.0 + block as f64 * 0.001;
            let g: Vec<f64> = (1..=top)
                .map(|h| gain(f0 * h as f64, t0) / h as f64)
                .collect();
            for (i, s) in s.iter_mut().enumerate() {
                let t = t0 + i as f64 / SR as f64;
                let x: f64 = g
                    .iter()
                    .enumerate()
                    .map(|(h, g)| g * (TAU * f0 * (h + 1) as f64 * t).sin())
                    .sum();
                *s += 0.2 * x as f32;
            }
        }
    }

    /// 中心 `fc` のバンドパス(1 オクターブ離れると約 −24dB)。基音の辺りは完全に切る
    fn bandpass(f: f64, fc: f64) -> f64 {
        if f < 180.0 {
            return 0.0;
        }
        10f64.powf(-1.2 * (f / fc).log2().powi(2))
    }

    fn silence(secs: f64) -> Vec<f32> {
        vec![0.0; (secs * SR as f64) as usize]
    }

    fn argmax(field: &HomomorphicPitchField, t: usize) -> usize {
        (LO..=HI)
            .max_by(|a, b| field.confidence(t, *a).total_cmp(&field.confidence(t, *b)))
            .unwrap()
    }

    /// 定理 5.1: 1 次式のフィルタは完全に消え、滑らかなフィルタは 2δ 以内しか残らない。線形
    #[test]
    fn lifter_removes_smooth_filters() {
        let s: Vec<f32> = (0..400)
            .map(|k| if k % 8 == 0 { 3.0 } else { 0.0 })
            .collect();
        let base = lifter(&s, 20);
        let inside = 20..380;
        for (a, b) in [(2.0, 0.01), (-5.0, -0.03)] {
            let x: Vec<f32> = s
                .iter()
                .enumerate()
                .map(|(k, s)| s + a + b * k as f32)
                .collect();
            let y = lifter(&x, 20);
            assert!(inside.clone().all(|k| (y[k] - base[k]).abs() < 1e-4));
        }
        // 曲がったフィルタ: 窓の中での 1 次式からのずれは δ = 0.5·c·20² 以内
        let c = 2e-4;
        let x: Vec<f32> = s
            .iter()
            .enumerate()
            .map(|(k, s)| s - 0.5 * c * (k as f32 - 200.0).powi(2))
            .collect();
        let y = lifter(&x, 20);
        let delta = 0.5 * c * 400.0;
        assert!(inside
            .clone()
            .all(|k| (y[k] - base[k]).abs() <= 2.0 * delta));
        let twice: Vec<f32> = s.iter().map(|x| 2.0 * x).collect();
        let y = lifter(&twice, 20);
        assert!(inside.clone().all(|k| (y[k] - 2.0 * base[k]).abs() < 1e-4));
    }

    /// 定理 5.2・5.3: 基音の無い倍音 5〜8 本目だけのスペクトルで、f₀ がいちばん小さい正のずらし方。音量によらない
    #[test]
    fn autocorrelation_finds_the_missing_fundamental() {
        const F0: usize = 13;
        let mut p = vec![0f32; 200];
        for (h, e) in [(5, 0.4), (6, 1.0), (7, 0.7), (8, 0.2)] {
            p[h * F0] = e;
        }
        assert!((1..F0).all(|lag| nacf(&p, lag) == 0.0));
        assert!(nacf(&p, F0) > 0.5);
        assert_eq!(nacf(&p, F0 + 1), 0.0);
        for a in [1e-3f32, 0.5, 40.0] {
            let q: Vec<f32> = p.iter().map(|x| a * x).collect();
            assert!((0..60).all(|lag| (nacf(&q, lag) - nacf(&p, lag)).abs() < 1e-5));
        }
        assert_eq!(nacf(&[0.0; 8], 1), 0.0);
        assert_eq!(nacf(&[1.0; 4], 9), 0.0);
    }

    /// 定理 5.2・5.5: 基音を完全に切って、250Hz〜2.2kHz を 2Hz で掃引するウォブルの鋸歯状波から、正しい高さが出る
    #[test]
    fn bandpassed_wobble_keeps_its_pitch() {
        for pitch in [31usize, 38, 43] {
            let mut x = silence(3.0);
            let centre = |t: f64| 250.0 * 2f64.powf(1.57 * (1.0 - (TAU * 2.0 * t).cos()));
            add_saw(&mut x, pitch as f64, (0.0, 3.0), |f, t| {
                bandpass(f, centre(t))
            });
            let field = HomomorphicPitchField::new(&x, None, SR, 0.0);
            let r = field.frame(0.3)..field.frame(2.7);
            let right = r.clone().filter(|t| argmax(&field, *t) == pitch).count();
            assert!(right * 10 >= r.len() * 9, "{pitch}: {right}/{}", r.len());
            // 経路もその高さにいる
            let on = r.clone().filter(|t| field.path(*t) == Some(pitch as u8));
            assert!(on.count() * 10 >= r.len() * 9, "{pitch}: {:?}", field.path);
        }
    }

    /// 定理 5.3: 音量が 6Hz で 20dB 揺れても、確からしさはほとんど変わらない
    #[test]
    fn confidence_ignores_the_loudness() {
        let mut steady = silence(2.0);
        add_saw(&mut steady, 40.0, (0.0, 2.0), |f, _| bandpass(f, 700.0));
        let shaken: Vec<f32> = steady
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let t = i as f64 / SR as f64;
                x * 10f64.powf(-0.5 * (1.0 + (TAU * 6.0 * t).cos())) as f32
            })
            .collect();
        let [a, b] = [&steady, &shaken].map(|x| HomomorphicPitchField::new(x, None, SR, 0.0));
        for t in a.frame(0.3)..a.frame(1.7) {
            assert_eq!(argmax(&b, t), 40);
            assert!((a.confidence(t, 40) - b.confidence(t, 40)).abs() < 0.25);
        }
        // 全体の音量だけの違いなら、同じ値
        let quiet: Vec<f32> = steady.iter().map(|x| 0.01 * x).collect();
        let c = HomomorphicPitchField::new(&quiet, None, SR, 0.0);
        let t = a.frame(1.0);
        assert!((a.confidence(t, 40) - c.confidence(t, 40)).abs() < 1e-3);
    }

    /// 定理 5.4: 動くフィルタを付けた搬送波は、最良の固定のスペクトルより残りが小さい。
    /// フィルタを滑らかに縛ってあるので、1 オクターブ下・別の高さの搬送波では残りが増える
    #[test]
    fn moving_filter_explains_the_wobble() {
        let mut x = silence(2.0);
        let centre = |t: f64| 300.0 * 2f64.powf(1.5 * (1.0 - (TAU * 1.5 * t).cos()));
        add_saw(&mut x, 40.0, (0.0, 2.0), |f, t| bandpass(f, centre(t)));
        let field = HomomorphicPitchField::new(&x, None, SR, 0.0);
        let r = field.frame(0.3)..field.frame(1.7);
        let own = field.carrier_fit(&r, 40.0);
        assert!(own.filtered < 0.5 * own.fixed, "{own:?}");
        for other in [28.0, 35.0, 43.0, 52.0] {
            let fit = field.carrier_fit(&r, other);
            assert!(
                fit.filtered > 1.5 * own.filtered,
                "{other}: {fit:?} {own:?}"
            );
            assert_eq!(fit.fixed, own.fixed);
        }
        let none = carrier_fit(&[], 10.0);
        assert_eq!((none.fixed, none.filtered), (1.0, 1.0));
    }

    /// 経路から、2 つの高さのウォブルを 2 つの音符として取り出す。手がかりは正しい高さの方が強い
    #[test]
    fn carriers_and_features_follow_the_wobble() {
        let mut x = silence(4.0);
        let centre = |t: f64| 300.0 * 2f64.powf(1.5 * (1.0 - (TAU * 3.0 * t).cos()));
        add_saw(&mut x, 36.0, (0.2, 2.0), |f, t| bandpass(f, centre(t)));
        add_saw(&mut x, 41.0, (2.0, 3.8), |f, t| bandpass(f, centre(t)));
        let field = HomomorphicPitchField::new(&x, None, SR, 0.0);
        let phase = PhaseField::new(&x, None, SR, 0.0);
        let found = carrier_notes(&field, &phase);
        for (pitch, start) in [(36, 0.2), (41, 2.0)] {
            assert!(
                found
                    .iter()
                    .any(|n| n.pitch == pitch && (n.start - start).abs() < 0.08),
                "{found:?}"
            );
        }
        let at = |pitch: u8| describe(&field, &note(2.0, 3.8, pitch));
        let own = at(41);
        for other in [29, 36, 48, 53, 60] {
            let x = at(other);
            assert!(own[0] > x[0] + 0.1, "{other}: {x:?} {own:?}");
            let rest = |p: u8| describe_carrier(&field, &note(2.0, 3.8, p))[0];
            assert!(rest(41) < rest(other), "{other}");
        }
        assert!(own[1] > 0.0 && own[2] > 0.2 && own[5] > 0.8 && own[6] > 0.8);
        let mut rows = vec![vec![1.0; 3]; 2];
        extend_features(
            &field,
            &[note(2.0, 3.8, 41), note(2.0, 2.1, 100)],
            &mut rows,
        );
        assert_eq!(rows[0][3..], own);
        assert_eq!(rows[1][3..], [0.0; FEATURES.len()]);
    }

    /// 同梱の重みが読めて、手がかりの並びと合っている
    #[test]
    fn builtin_weights_use_the_new_features() {
        let old = crate::phase_carrier::FEATURES.len();
        for model in [
            evidence_model(true),
            evidence_model(false),
            combined_model(true),
            combined_model(false),
        ] {
            let mut x = vec![0.0; old + FEATURES.len()];
            let p = model.probability(&x);
            assert!(p > 0.0 && p < 1.0);
            // 高さの確からしさが上がれば、本物の確率も動く
            x[old] = 0.8;
            assert_ne!(model.probability(&x), p);
        }
    }

    /// 正弦波は純音、鋸歯状波は純音でない。打楽器のような短い雑音が重なっても変わらない
    #[test]
    fn sines_are_pure_and_saws_are_not() {
        for (partials, want) in [(1usize, 1.0f32), (8, 0.0)] {
            let mut x = silence(2.0);
            for (i, s) in x.iter_mut().enumerate() {
                let t = i as f64 / SR as f64;
                let y: f64 = (1..=partials)
                    .map(|h| (TAU * 110.0 * h as f64 * t).sin() / h as f64)
                    .sum();
                // 0.5 秒ごとの、すぐに消える雑音
                let hiss = ((i * 7919 % 1000) as f64 / 500.0 - 1.0) * (-(t % 0.5) * 60.0).exp();
                *s = (0.3 * y + 0.1 * hiss) as f32;
            }
            let field = PhaseField::new(&x, None, SR, 0.0);
            assert_eq!(purity(&field, &note(0.5, 1.0, 45)), want, "{partials}");
        }
    }

    /// `pure_tone_floor` の 3 つの性質(Lean の定理と同じ)
    #[test]
    fn the_floor_only_raises_pure_tones() {
        for (plain, full) in [(1.0f32, -2.0f32), (-2.0, 1.0), (0.3, 0.3)] {
            assert_eq!(pure_tone_floor(plain, full, 0.0), full);
            assert!((pure_tone_floor(plain, full, 1.0) - plain.max(full)).abs() < 1e-6);
            for k in 0..=10 {
                let z = pure_tone_floor(plain, full, k as f32 / 10.0);
                assert!(z >= full - 1e-6 && z <= plain.max(full) + 1e-6);
            }
        }
    }

    #[test]
    fn empty_and_silent_input_give_nothing() {
        for x in [Vec::new(), silence(0.02), silence(1.0)] {
            let field = HomomorphicPitchField::new(&x, None, SR, 0.0);
            let phase = PhaseField::new(&x, None, SR, 0.0);
            assert!(carrier_notes(&field, &phase).is_empty());
            // 曲の外の候補を渡しても落ちない
            for n in [note(5.0, 6.0, 40), note(0.0, 0.01, 3)] {
                assert!(describe(&field, &n).iter().all(|v| v.is_finite()));
                assert!(describe_carrier(&field, &n).iter().all(|v| v.is_finite()));
            }
        }
    }
}
