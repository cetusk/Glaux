//! 位相の進み方・倍音どうしの同期・左右の位置・調波の割合で、伸ばしている音と弾き直し、倍音と別の音、音程のある音と
//! 打楽器を見分け、起こした音符の余分を落として、取りこぼした音を足す(曲から起こす機能の試作。調査文書 13.27 節)。
//!
//! 入力は曲全体の音(と、左右の差)だけ。分離ツールの音も、楽器の名前も使わない。
//!
//! 処理は `proofs/GlauxTheory/PhaseCarrier.lean` で証明した 5 つの定理に対応する:
//!
//! | 定理 | 中身 | 対応する処理 |
//! |---|---|---|
//! | 2.1 | 伸ばしている音の位相は、音量・フィルタがどう動いても予測どおりに進む。弾き直しで位相が飛ぶと、音量が同じでも予測から外れる | [`PhaseField::phase_coherence`] |
//! | 2.2 | 倍音の進みは、フィルタによらず基音の進みのちょうど h 乗 | [`PhaseField::harmonic_lock`] |
//! | 2.3 | 親の音の倍音なら、左右の位置・鳴っている所・位相の進みが親と揃う(必要条件) | [`PhaseField::ghost`] |
//! | 2.4 | 途切れずに続く区間は、変調の軌道つきの 1 つの音符にまとめても何も失わない | [`ModulatedNote::join`]・[`track_wobble_carriers`] |
//! | 2.5 | 調波の割合は、倍音だけの音で 1、平らな雑音で 1/2 | [`harmonicity`] |
//!
//! 定理は、1 つのセルに 1 つの音しか無いときの性質。曲全体の音ではいくつもの音が重なるので、どの手がかりも外れることがある。
//! そこで、1 つずつのしきい値で切らずに**証拠として足し合わせる**([`EvidenceModel`]): 手がかりごとの折れ線の和で、
//! 候補が本物の音符である確率を出し、期待される F 値がいちばん高くなる所まで残す([`select`])。
//!
//! オフライン処理(UI・MCP のスレッドで呼ぶ)。

use crate::budget;
use crate::notefit::Note;
use crate::tensor_fold::left_right;
use rustfft::{num_complex::Complex, FftPlanner};
use std::ops::Range;

type C = Complex<f32>;

/// 同時に使うスレッドの上限
const THREADS: usize = 8;
/// 0 での割り算を避ける値
const TINY: f32 = 1e-24;
/// STFT の刻み(秒)
const HOP_SECS: f64 = 512.0 / 48_000.0;
/// セルの音の高さの範囲(MIDI)。上は、いちばん高い候補の第 6 倍音まで
pub(crate) const LO: usize = 24;
pub(crate) const HI: usize = 139;
pub(crate) const BINS: usize = HI - LO + 1;
/// 候補の音の高さの上限(MIDI)
pub(crate) const TOP_PITCH: usize = 104;
const PITCHES: usize = TOP_PITCH - LO + 1;
/// 第 1〜6 倍音の、基音からの半音と、その間(倍音でない所)の半音
const PARTIALS: [usize; 6] = [0, 12, 19, 24, 28, 31];
const BETWEEN: [usize; 6] = [7, 16, 22, 26, 30, 33];
/// 立ち上がりを見るときの、倍音ごとの重み
const PARTIAL_WEIGHT: [f32; 6] = [1.0, 0.8, 0.6, 0.5, 0.4, 0.3];
/// 倍音とみなす、親からの半音と倍音の次数
const GHOSTS: [(usize, u32); 5] = [(12, 2), (19, 3), (24, 4), (28, 5), (31, 6)];
/// 曲の中の最大からの床(dB)
const FLOOR_DB: f32 = -80.0;

// ---- 定理 2.5: 調波の割合 --------------------------------------------------

/// 調波の割合: 倍音の位置の和 / (倍音の位置の和 + 倍音の間の和)。音が無ければ 0
pub fn harmonicity(harmonic: &[f32], between: &[f32]) -> f32 {
    let (a, b): (f32, f32) = (harmonic.iter().sum(), between.iter().sum());
    if a + b > 0.0 {
        a / (a + b)
    } else {
        0.0
    }
}

// ---- 複素のスペクトログラム -------------------------------------------------

fn power(c: &[C; 2]) -> f32 {
    0.5 * (c[0].norm_sqr() + c[1].norm_sqr())
}

fn unit(c: C) -> C {
    let n = c.norm();
    if n > 0.0 {
        c / n
    } else {
        C::new(1.0, 0.0)
    }
}

pub(crate) fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect()
}

fn hz(midi: f64, tuning_cents: f64) -> f64 {
    440.0 * 2f64.powf((midi + tuning_cents / 100.0 - 69.0) / 12.0)
}

/// 左を実部・右を虚部に入れた 1 回の FFT で、`step` フレームおきのスペクトルを求め、`f` が返す値をフレームの順に並べる
fn stft<T: Send>(
    left: &[f32],
    right: &[f32],
    n: usize,
    hop_n: usize,
    step: usize,
    f: impl Fn(&[C], &mut Vec<T>) + Sync,
) -> Vec<T> {
    let frames = left.len().div_ceil(hop_n).div_ceil(step);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let w = hann(n);
    let norm = 1.0 / w.iter().sum::<f32>();
    budget::par_ranges(frames, THREADS, |range| {
        let mut buf = vec![C::new(0.0, 0.0); n];
        let mut out = Vec::new();
        for t in range {
            let first = (t * step * hop_n) as isize - (n / 2) as isize;
            for (i, c) in buf.iter_mut().enumerate() {
                let k = first + i as isize;
                *c = if k >= 0 && (k as usize) < left.len() {
                    C::new(left[k as usize], right[k as usize]) * (w[i] * norm)
                } else {
                    C::new(0.0, 0.0)
                };
            }
            fft.process(&mut buf);
            f(&buf, &mut out);
        }
        out
    })
    .into_iter()
    .flatten()
    .collect()
}

/// 曲全体の音の、半音ごとの複素のスペクトログラム(左右)と、低い音の追跡
pub struct PhaseField {
    /// フレームの間隔(秒)
    pub hop: f64,
    pub frames: usize,
    cells: Vec<[C; 2]>,
    /// セルの大きさ(曲の中の最大からの dB)
    level: Vec<f32>,
    /// 曲の中の最大のパワー
    pub(crate) top: f32,
    /// 高さごとの立ち上がりの強さ(部分音の増え方の重み付き平均、dB。フレーム × 高さ)
    onset: Vec<f32>,
    /// 全帯域の増え方(dB)
    flux: Vec<f32>,
    /// 低い音の追跡: 倍音の櫛を見るもの・基音の強さも見るもの
    tracks: [CarrierTrack; 2],
}

/// これより低い音は長い窓(約 170ms)、その上は半分、さらに上は 4 分の 1 で見る
const LONG_BELOW: usize = 55;
const MIDDLE_BELOW: usize = 79;

/// 立ち上がりの前後に空けるフレームの数(増え方を見るとき, 位相を比べるとき)。低い音ほど窓が長い
fn spread(midi: usize) -> (usize, usize) {
    match midi {
        m if m < LONG_BELOW => (4, 8),
        m if m < MIDDLE_BELOW => (3, 4),
        _ => (2, 2),
    }
}

impl PhaseField {
    /// `side` は (L − R) / 2(モノラルなら None)。`tuning_cents` だけずらした音の高さに合わせる
    pub fn new(mid: &[f32], side: Option<&[f32]>, sr: f32, tuning_cents: f64) -> PhaseField {
        let _job = budget::heavy();
        let (left, right) = left_right(mid, side);
        let hop_n = ((sr as f64 * HOP_SECS).round() as usize).max(1);
        let frames = mid.len().div_ceil(hop_n);
        let mut cells = vec![[C::new(0.0, 0.0); 2]; frames * BINS];
        let long = ((sr as f64 * 0.17) as usize).next_power_of_two();
        for (n, range) in [
            (long, LO..LONG_BELOW),
            (long / 2, LONG_BELOW..MIDDLE_BELOW),
            (long / 4, MIDDLE_BELOW..HI + 1),
        ] {
            let at: Vec<usize> = range
                .clone()
                .map(|m| {
                    let k = hz(m as f64, tuning_cents) * n as f64 / sr as f64;
                    (k.round() as usize).clamp(1, n / 2 - 1)
                })
                .collect();
            let part = stft(&left, &right, n, hop_n, 1, |x, out| {
                out.extend(at.iter().map(|&k| {
                    let (a, b) = (x[k], x[n - k].conj());
                    let d = (a - b) * 0.5;
                    [(a + b) * 0.5, C::new(d.im, -d.re)]
                }));
            });
            let from = range.start - LO;
            for (t, row) in part.chunks(range.len()).enumerate() {
                cells[t * BINS + from..][..range.len()].copy_from_slice(row);
            }
        }
        let top = cells.iter().map(power).fold(TINY, f32::max);
        let level: Vec<f32> = cells
            .iter()
            .map(|c| 10.0 * (power(c) / top + 1e-8).log10())
            .collect();
        let tracks = [0.0, 0.6].map(|fundamental| {
            CarrierTrack::new(&left, &right, sr, tuning_cents, hop_n, fundamental)
        });
        let mut out = PhaseField {
            hop: hop_n as f64 / sr as f64,
            frames,
            cells,
            level,
            top,
            onset: Vec::new(),
            flux: Vec::new(),
            tracks,
        };
        // いちばん低い 1 オクターブは窓が長く、動きが遅いので見ない
        let high = LO + 12..=HI;
        out.flux = (0..frames)
            .map(|t| {
                high.clone()
                    .map(|m| (out.db(t, m) - out.db(t.saturating_sub(4), m)).max(0.0))
                    .sum::<f32>()
                    / (BINS - 12) as f32
            })
            .collect();
        out.onset = budget::par_map(frames, THREADS, |t| {
            (LO..=TOP_PITCH)
                .map(|p| out.rise_at(t, p))
                .collect::<Vec<f32>>()
        })
        .concat();
        out
    }

    pub fn frame(&self, secs: f64) -> usize {
        ((secs / self.hop).round().max(0.0) as usize).min(self.frames.saturating_sub(1))
    }

    fn cell(&self, t: usize, midi: usize) -> [C; 2] {
        if t < self.frames && (LO..=HI).contains(&midi) {
            self.cells[t * BINS + midi - LO]
        } else {
            [C::new(0.0, 0.0); 2]
        }
    }

    /// セルの大きさ(曲の中の最大からの dB)
    pub fn db(&self, t: usize, midi: usize) -> f32 {
        if t < self.frames && (LO..=HI).contains(&midi) {
            self.level[t * BINS + midi - LO]
        } else {
            FLOOR_DB
        }
    }

    /// 区間の平均の大きさ(パワー)
    pub(crate) fn mean(&self, r: &Range<usize>, midi: usize) -> f32 {
        r.clone().map(|t| power(&self.cell(t, midi))).sum::<f32>() / r.len().max(1) as f32
    }

    fn mean_db(&self, r: &Range<usize>, midi: usize) -> f32 {
        10.0 * (self.mean(r, midi) / self.top + 1e-8).log10()
    }

    fn rise_at(&self, t: usize, pitch: usize) -> f32 {
        let (mut a, mut b) = (0.0, 0.0);
        for (h, w) in PARTIALS.iter().zip(PARTIAL_WEIGHT) {
            let m = pitch + h;
            let (k, _) = spread(m);
            if t < k || t + k >= self.frames {
                return 0.0;
            }
            a += w * (self.db(t + k, m) - self.db(t - k, m)).clamp(0.0, 20.0);
            b += w;
        }
        a / b
    }

    /// 高さ `pitch` の立ち上がりの強さ(dB)
    pub fn onset(&self, t: usize, pitch: usize) -> f32 {
        if t < self.frames && (LO..=TOP_PITCH).contains(&pitch) {
            self.onset[t * PITCHES + pitch - LO]
        } else {
            0.0
        }
    }

    /// `t` の前後 `w` フレームの、立ち上がりの強さの最大
    fn onset_near(&self, t: usize, pitch: usize, w: usize) -> f32 {
        (t.saturating_sub(w)..=t + w)
            .map(|t| self.onset(t, pitch))
            .fold(0.0, f32::max)
    }

    // ---- 定理 2.1 ----

    /// 1 フレームの進み `z₁ · conj z₀`(左右の和。観測だけから求まる)
    fn advance(&self, t: usize, midi: usize) -> C {
        if t == 0 {
            return C::new(0.0, 0.0);
        }
        let (a, b) = (self.cell(t - 1, midi), self.cell(t, midi));
        b[0] * a[0].conj() + b[1] * a[1].conj()
    }

    /// 部分音 1 つの、フレーム `at` をまたぐ (Re(z₁·conj(R·z₀)) の和, |z₁||z₀| の和)。
    /// 進み `R` は、立ち上がりの窓に掛からない前後の落ち着いた所から求める
    fn agreement(&self, at: usize, midi: usize) -> (f32, f32) {
        const STEADY: usize = 3;
        let (_, d) = spread(midi);
        if at < d + STEADY || at + d + STEADY >= self.frames {
            return (0.0, 0.0);
        }
        let sum = |r: Range<usize>| {
            r.map(|t| self.advance(t, midi))
                .fold(C::new(0.0, 0.0), |a, b| a + b)
        };
        let before = sum(at - d - STEADY + 1..at - d + 1);
        let after = sum(at + d + 1..at + d + STEADY + 1);
        let r = unit(unit(before) + unit(after));
        let (mut re, mut size) = (0.0, 0.0);
        for k in 0..STEADY {
            let (a, b) = (self.cell(at - d - k, midi), self.cell(at + d + k, midi));
            let turn = unit(r.powu(2 * (d + k) as u32)).conj();
            for ch in 0..2 {
                let x = b[ch] * a[ch].conj() * turn;
                re += x.re;
                size += x.norm();
            }
        }
        (re, size)
    }

    /// 高さ `pitch` の、フレーム `t` をまたぐ位相の揃い具合(1 = 予測どおりに続いている、−1 = 逆相。定理 2.1)。
    /// 6 つの部分音を、大きさの平方根で重み付けしてまとめる。音の大きさの変化にはよらない
    pub fn phase_coherence(&self, t: usize, pitch: usize) -> f32 {
        let (mut num, mut den) = (0.0, 0.0);
        for h in PARTIALS {
            let (re, size) = self.agreement(t, pitch + h);
            if size > 0.0 {
                let w = size.sqrt();
                num += re / size * w;
                den += w;
            }
        }
        if den > 0.0 {
            num / den
        } else {
            0.0
        }
    }

    /// 位相の飛びの強さ(0 = 続いている)
    pub fn phase_reset(&self, t: usize, pitch: usize) -> f32 {
        1.0 - self.phase_coherence(t, pitch)
    }

    /// 6 つの部分音を合わせた大きさ(曲の中の最大からの dB)
    pub(crate) fn harmonic_db(&self, t: usize, pitch: usize) -> f32 {
        let sum: f32 = PARTIALS
            .iter()
            .map(|h| power(&self.cell(t, pitch + h)))
            .sum();
        10.0 * (sum / self.top + 1e-8).log10()
    }

    /// 前後 2 フレームずつの、1 フレームの進みの向きの揃い具合(1 = 同じ速さで回り続けている、0 = でたらめ)。
    /// 部分音ごとに測り、大きさで重み付けして平均する
    pub(crate) fn local_coherence(&self, t: usize, pitch: usize) -> f32 {
        let (mut num, mut den) = (0.0, 0.0);
        for h in PARTIALS {
            let (mut sum, mut size) = (C::new(0.0, 0.0), 0.0);
            for k in t.saturating_sub(2)..t + 3 {
                let a = self.advance(k, pitch + h);
                sum += a;
                size += a.norm();
            }
            num += sum.norm();
            den += size;
        }
        if den > 0.0 {
            num / den
        } else {
            0.0
        }
    }

    /// 前後 2 フレームずつの、左右の揃い具合(1 = 1 つの方向から来ている、0 = ばらばら)
    pub(crate) fn spatial_coherence(&self, t: usize, pitch: usize) -> f32 {
        let (mut num, mut den) = (0.0, 0.0);
        for h in PARTIALS {
            let (mut x, mut l, mut r) = (C::new(0.0, 0.0), 0.0, 0.0);
            for k in t.saturating_sub(2)..t + 3 {
                let c = self.cell(k, pitch + h);
                x += c[0] * c[1].conj();
                l += c[0].norm_sqr();
                r += c[1].norm_sqr();
            }
            num += x.norm();
            den += (l * r).sqrt();
        }
        if den > 0.0 {
            num / den
        } else {
            0.0
        }
    }

    // ---- 定理 2.2・2.3・2.5 ----

    /// 低い音 `base` の進みの `h` 乗と、高さ `upper` の進みの揃い具合(定理 2.2。1 = 倍音どうし)
    pub fn harmonic_lock(&self, r: &Range<usize>, base: usize, upper: usize, h: u32) -> f32 {
        let (mut re, mut size) = (0.0, 0.0);
        for t in r.start + 1..r.end {
            let x = self.advance(t, upper) * unit(unit(self.advance(t, base)).powu(h)).conj();
            re += x.re;
            size += x.norm();
        }
        if size > 0.0 {
            re / size
        } else {
            0.0
        }
    }

    /// 左右の位置(+1 = 左だけ、−1 = 右だけ)
    pub fn pan(&self, r: &Range<usize>, midi: usize) -> f32 {
        let (mut l, mut q) = (0.0, 0.0);
        for t in r.clone() {
            let c = self.cell(t, midi);
            l += c[0].norm_sqr();
            q += c[1].norm_sqr();
        }
        (l - q) / (l + q + TINY)
    }

    /// 区間の調波の割合(定理 2.5)
    pub fn harmonicity(&self, r: &Range<usize>, pitch: usize) -> f32 {
        let at = |v: [usize; 6]| v.map(|h| self.mean(r, pitch + h));
        harmonicity(&at(PARTIALS), &at(BETWEEN))
    }

    /// 音符の鳴っている間の、第 2〜6 倍音の (基音からの大きさ, 隣の半音からの飛び出し)。どちらも dB
    pub fn overtones(&self, n: &Note) -> [(f32, f32); 5] {
        let s = self.frame(n.start);
        let body = s + 2..(self.frame(n.end).max(s + 2) + 1).min(s + 41);
        let p = n.pitch as usize;
        let at = |m: usize| self.mean_db(&body, m);
        let level = at(p);
        std::array::from_fn(|i| {
            let m = p + PARTIALS[i + 1];
            let x = at(m);
            (x - level, x - at(m - 1).max(at(m + 1)))
        })
    }

    /// 倍音の位置にある下の高さのうち、いちばん強く鳴っているものとの比べ(定理 2.3)
    pub fn ghost(&self, r: &Range<usize>, pitch: usize) -> Option<Ghost> {
        let (parent, h) = GHOSTS
            .iter()
            .filter(|g| pitch >= LO + g.0)
            .map(|g| (pitch - g.0, g.1))
            .max_by(|a, b| self.mean(r, a.0).total_cmp(&self.mean(r, b.0)))?;
        // 親の倍音の並びの中で、この高さだけ飛び出しているか
        let partial = |k: u32| {
            let m = parent as f64 + 12.0 * (k as f64).log2();
            self.mean_db(r, m.round() as usize)
        };
        let level = self.mean_db(r, pitch);
        Some(Ghost {
            parent: parent as u8,
            level: level - self.mean_db(r, parent),
            pan: (self.pan(r, pitch) - self.pan(r, parent)).abs(),
            lock: self.harmonic_lock(r, parent, pitch, h),
            stands_out: level - 0.5 * (partial(h - 1) + partial(h + 1)),
            onset: self.onset_near(r.start, pitch, 3) - self.onset_near(r.start, parent, 3),
        })
    }
}

/// 倍音の疑いのある音と、その親の比べ
#[derive(Clone, Copy, Debug)]
pub struct Ghost {
    pub parent: u8,
    /// 親の基音からの大きさ(dB)
    pub level: f32,
    /// 左右の位置の差
    pub pan: f32,
    /// 位相の進みの揃い具合
    pub lock: f32,
    /// 親の両隣の倍音からの飛び出し(dB)
    pub stands_out: f32,
    /// 立ち上がりの強さの、親との差(dB)
    pub onset: f32,
}

// ---- 低い音の追跡 ----------------------------------------------------------

/// 追跡する音の高さの範囲(MIDI)
const TRACK_LO: usize = 24;
const TRACK_HI: usize = 64;
const TRACK_N: usize = TRACK_HI - TRACK_LO + 1;
/// 追跡のフレームの間引き
const TRACK_STEP: usize = 2;
/// 無音の状態の点(倍音が周りから平均でこれだけ(dB)飛び出していなければ、音程のある音は無いとみなす)
const TRACK_REST: f32 = 4.0;
/// 音の高さを移る代償
const TRACK_JUMP: f32 = 20.0;

/// 低い音の、いちばん目立つ高さの経路(ビタビ)
struct CarrierTrack {
    /// 高さごとの目立ち方(間引いたフレーム × 高さ)
    salience: Vec<f32>,
    /// フレームごとの高さ(無音なら None)
    path: Vec<Option<u8>>,
}

impl CarrierTrack {
    /// `fundamental` は、倍音の櫛(0)に対して、基音が低い帯域の中でどれだけ強いかを見る割合。
    /// 倍音の多いベース(ウォブル)は前者、正弦波に近いベース(サブ・808)は後者で見える
    fn new(
        left: &[f32],
        right: &[f32],
        sr: f32,
        tuning: f64,
        hop_n: usize,
        fundamental: f32,
    ) -> CarrierTrack {
        let frames = left.len().div_ceil(hop_n);
        // 低い半音を分けるため、窓は約 340ms
        let n = ((sr as f64 * 0.34) as usize).next_power_of_two();
        let n = if n as f64 > 0.4 * sr as f64 { n / 2 } else { n };
        let bin = n as f64 / sr as f64;
        let salience = stft(left, right, n, hop_n, TRACK_STEP, |x, out| {
            let lv: Vec<f32> = (0..n / 2)
                .map(|k| {
                    let k = k.max(1);
                    10.0 * (0.5 * (x[k].norm_sqr() + x[n - k].norm_sqr()) + 1e-9).log10()
                })
                .collect();
            let at = |x: f64| {
                let i = (x.floor() as usize).min(lv.len() - 2);
                let w = (x - i as f64) as f32;
                lv[i] * (1.0 - w) + lv[i + 1] * w
            };
            let peak = |k: f64| at(k).max(at(k - 0.5)).max(at(k + 0.5));
            let low = (hz(24.0, tuning) * bin) as usize..(hz(60.0, tuning) * bin) as usize;
            let loudest = lv[low].iter().copied().fold(f32::MIN, f32::max);
            for p in 0..TRACK_N {
                let f0 = hz((TRACK_LO + p) as f64, tuning) * bin;
                let half = (0.5 * f0).max(1.0);
                let (mut a, mut w) = (0.0, 0.0);
                for h in 1..=8 {
                    let k = f0 * h as f64;
                    if k + f0 >= (n / 2) as f64 {
                        break;
                    }
                    let v = peak(k) - 0.5 * (at(k - half) + at(k + half));
                    let g = 1.0 / (h as f32).sqrt();
                    a += g * v.clamp(-10.0, 25.0);
                    w += g;
                }
                // 音が無い所では、どの高さも「いちばん強い所と同じ」にならないようにする
                let base = if loudest > -80.0 {
                    (15.0 + peak(f0) - loudest).clamp(-10.0, 15.0)
                } else {
                    -10.0
                };
                out.push((1.0 - fundamental) * a / f32::max(w, 1e-6) + fundamental * base);
            }
        });
        // 状態は高さ + 無音。高さを移る代償だけの、いちばん良い経路
        const REST: usize = TRACK_N;
        let mut score = [0f32; TRACK_N + 1];
        let mut back: Vec<[u8; TRACK_N + 1]> = Vec::new();
        let best = |s: &[f32]| {
            (0..s.len())
                .max_by(|a, b| s[*a].total_cmp(&s[*b]))
                .unwrap_or(REST)
        };
        for row in salience.chunks(TRACK_N) {
            let b = best(&score);
            let mut from = [0u8; TRACK_N + 1];
            let mut next = [0f32; TRACK_N + 1];
            for s in 0..=TRACK_N {
                let stay = score[s] >= score[b] - TRACK_JUMP;
                from[s] = if stay { s } else { b } as u8;
                next[s] = score[s].max(score[b] - TRACK_JUMP)
                    + if s == REST { TRACK_REST } else { row[s] };
            }
            let top = next.iter().copied().fold(f32::MIN, f32::max);
            score = next.map(|x| x - top);
            back.push(from);
        }
        let mut path = vec![None; frames];
        let mut s = best(&score);
        for (i, from) in back.iter().enumerate().rev() {
            for p in path.iter_mut().skip(i * TRACK_STEP).take(TRACK_STEP) {
                *p = (s != REST).then_some((TRACK_LO + s) as u8);
            }
            s = from[s] as usize;
        }
        CarrierTrack { salience, path }
    }

    fn at(&self, t: usize) -> Option<u8> {
        self.path.get(t).copied().flatten()
    }

    /// 区間のうち、経路が高さ `pitch` にいる割合
    fn share(&self, r: &Range<usize>, pitch: usize) -> f32 {
        let n = r
            .clone()
            .filter(|t| self.at(*t) == Some(pitch as u8))
            .count();
        n as f32 / r.len().max(1) as f32
    }

    /// 区間の、高さ `pitch` の目立ち方(範囲の外は無音と同じ)
    fn strength(&self, r: &Range<usize>, pitch: usize) -> f32 {
        if !(TRACK_LO..=TRACK_HI).contains(&pitch) {
            return TRACK_REST;
        }
        let v: Vec<f32> = (r.start / TRACK_STEP..=r.end / TRACK_STEP)
            .filter_map(|i| self.salience.get(i * TRACK_N + pitch - TRACK_LO))
            .copied()
            .collect();
        v.iter().sum::<f32>() / v.len().max(1) as f32
    }
}

// ---- 定理 2.4: 変調の軌道つきの音符 ------------------------------------------

/// 音符の中の、フレームごとの変調(音量・明るさ・位相の揃い具合)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModulationTrajectory {
    /// フレームの間隔(秒)
    pub hop: f64,
    /// 6 つの部分音の大きさ(曲の中の最大からの dB)
    pub amp_db: Vec<f32>,
    /// 部分音の重心(基音の何倍か。1 = 基音だけ)
    pub spectral_centroid_ratio: Vec<f32>,
    pub phase_coherence: Vec<f32>,
}

impl ModulationTrajectory {
    /// 音量の揺れの幅(dB。上下 1 割ずつを除く)
    pub fn depth_db(&self) -> f32 {
        let mut v = self.amp_db.clone();
        v.sort_by(f32::total_cmp);
        match v.len() {
            0 => 0.0,
            n => v[(n - 1) - (n - 1) / 10] - v[(n - 1) / 10],
        }
    }
}

/// 伸ばしている音 1 つと、その変調の軌道
#[derive(Clone, Debug, PartialEq)]
pub struct ModulatedNote {
    pub note: Note,
    pub modulation: ModulationTrajectory,
}

impl ModulatedNote {
    /// 音符の区間の変調を測る
    pub fn measure(field: &PhaseField, note: Note) -> ModulatedNote {
        let p = note.pitch as usize;
        let (a, b) = (field.frame(note.start), field.frame(note.end));
        let mut m = ModulationTrajectory {
            hop: field.hop,
            ..Default::default()
        };
        for t in a..b.max(a + 1) {
            let v = PARTIALS.map(|h| power(&field.cell(t, p + h)));
            let sum: f32 = v.iter().sum();
            m.amp_db.push(10.0 * (sum / field.top + 1e-8).log10());
            let c: f32 = v.iter().zip(1..).map(|(x, h)| x * h as f32).sum();
            m.spectral_centroid_ratio
                .push(if sum > 0.0 { c / sum } else { 1.0 });
            m.phase_coherence.push(field.phase_coherence(t, p));
        }
        ModulatedNote {
            note,
            modulation: m,
        }
    }

    /// 途切れずに続く同じ高さの区間を 1 つにまとめる(軌道はそのままつなぐ。定理 2.4)
    pub fn join(mut self, next: ModulatedNote) -> ModulatedNote {
        self.note.end = next.note.end;
        self.note.vel = self.note.vel.max(next.note.vel);
        let (a, b) = (&mut self.modulation, next.modulation);
        a.amp_db.extend(b.amp_db);
        a.spectral_centroid_ratio.extend(b.spectral_centroid_ratio);
        a.phase_coherence.extend(b.phase_coherence);
        self
    }
}

/// 鳴り続ける音を区切るとみなす、位相の揃い具合の上限
const SPLIT_COHERENCE: f32 = 0.5;
/// 区切りを探す、全帯域の増え方の山の下限(dB)
const SPLIT_FLUX_DB: f32 = 1.0;

/// 倍音の櫛で追った低い音の経路から、変調の軌道つきの音符を直接取り出す(譜起こしのモデルは使わない)。
///
/// 高さの変わり目と、音が鳴り続けたまま位相が飛ぶ所(定理 2.1)で区切る。音量やフィルタがどれだけ動いても、
/// 位相が続いていれば 1 つの音符のまま(定理 2.4)
pub fn track_wobble_carriers(field: &PhaseField) -> Vec<ModulatedNote> {
    let track = &field.tracks[0];
    let level = |t: usize, p: usize| {
        let sum: f32 = PARTIALS.iter().map(|h| power(&field.cell(t, p + h))).sum();
        10.0 * (sum / field.top + 1e-8).log10()
    };
    // 頭から 8 フレーム(長い窓に同じ立ち上がりが掛かる間)は区切らない。
    // 後ろでも鳴っていること(音が切れたときの雑音は弾き直しではない)
    let split = |t: usize, p: usize| {
        field.is_flux_peak(t, SPLIT_FLUX_DB)
            && field.phase_coherence(t, p) < SPLIT_COHERENCE
            && level(t + 8, p) > level(t.saturating_sub(8), p) - 12.0
    };
    // 追跡の窓は長いので、頭は近く(±9 フレーム)で全帯域の増え方がいちばん大きい所にする
    let head = |from: usize| {
        (from.saturating_sub(9)..(from + 10).min(field.frames))
            .max_by(|a, b| field.flux[*a].total_cmp(&field.flux[*b]))
            .unwrap_or(from)
    };
    let mut out = Vec::new();
    let mut t = 0;
    while t < field.frames {
        let Some(p) = track.at(t) else {
            t += 1;
            continue;
        };
        let (from, a) = (t, head(t));
        t += 1;
        while t < field.frames && track.at(t) == Some(p) && !(t > a + 8 && split(t, p as usize)) {
            t += 1;
        }
        // 60ms ほどより短い区間は、経路の揺れ
        if t - from < 6 {
            continue;
        }
        let note = Note {
            start: a as f64 * field.hop,
            end: t.max(a + 1) as f64 * field.hop,
            pitch: p,
            vel: 90,
        };
        out.push(ModulatedNote::measure(field, note));
    }
    out
}

impl PhaseField {
    /// 時刻 `secs` の前後 `within` 秒で、全帯域の増え方がいちばん大きい時刻
    pub fn onset_time_near(&self, secs: f64, within: f64) -> f64 {
        let (a, b) = (
            self.frame((secs - within).max(0.0)),
            self.frame(secs + within),
        );
        (a..=b)
            .filter(|t| *t < self.frames)
            .max_by(|a, b| self.flux[*a].total_cmp(&self.flux[*b]))
            .map_or(secs, |t| t as f64 * self.hop)
    }

    /// 第 1〜16 倍音で見た、位相の揃い具合([`PhaseField::phase_coherence`] と同じ量)。
    /// フィルタが動く音は、第 6 倍音までが丸ごと消えることがある
    fn wide_coherence(&self, t: usize, pitch: usize) -> f32 {
        let (mut num, mut den) = (0.0, 0.0);
        for h in 1..=16 {
            let m = pitch as f64 + 12.0 * f64::from(h).log2();
            let (re, size) = self.agreement(t, m.round() as usize);
            if size > 0.0 {
                num += re / size.sqrt();
                den += size.sqrt();
            }
        }
        if den > 0.0 {
            num / den
        } else {
            0.0
        }
    }

    /// 高さ `pitch` が `from`〜`to` 秒で鳴り続けている間に、弾き直したとみなす時刻(全帯域の増え方の山で、位相が飛ぶ所)
    pub fn restarts(&self, pitch: usize, from: f64, to: f64) -> Vec<f64> {
        if to <= from || self.frames == 0 {
            return Vec::new();
        }
        let mut out: Vec<usize> = Vec::new();
        for t in self.frame(from)..=self.frame(to) {
            if self.is_flux_peak(t, SPLIT_FLUX_DB)
                && self.wide_coherence(t, pitch) < SPLIT_COHERENCE
                && out.last().is_none_or(|l| t > l + 8)
            {
                out.push(t);
            }
        }
        out.into_iter().map(|t| t as f64 * self.hop).collect()
    }
}

// ---- 候補 -------------------------------------------------------------------

/// 立ち上がりとみなす、部分音の増え方の下限(dB)。取りこぼさないための緩い値で、余分は証拠で落とす
const ONSET_MIN_DB: f32 = 3.0;
/// 同じ高さの候補を同じ音符とみなす、立ち上がりの差(秒)
const SAME_ONSET: f64 = 0.05;

impl PhaseField {
    fn is_flux_peak(&self, t: usize, floor: f32) -> bool {
        let f = &self.flux;
        f[t] >= floor && (t.saturating_sub(4)..(t + 5).min(self.frames)).all(|k| f[k] <= f[t])
    }

    /// 高さ `p` の、フレーム `t` で始まる候補。終わりは、立ち上がりの後の最大から 15dB 下がるまで(2 秒まで)
    fn note_at(&self, t: usize, p: usize) -> Note {
        let lv = |t: usize| self.db(t, p).max(self.db(t, p + 12));
        let top = (t..t + 10).map(lv).fold(f32::MIN, f32::max);
        let mut e = t + 4;
        while e < self.frames && e < t + 190 && lv(e) > top - 15.0 {
            e += 1;
        }
        Note {
            start: t as f64 * self.hop,
            end: e as f64 * self.hop,
            pitch: p as u8,
            vel: (120.0 + self.db(t + 4, p)).clamp(20.0, 120.0) as u8,
        }
    }
}

/// 曲全体の音から、音符の候補を広く出す: 高さごとの立ち上がりの山 + 低い音の経路 + `given`(譜起こしのモデルなどの候補)。
/// `given` は、同じ音符が既にあれば足さない
pub fn propose(field: &PhaseField, given: &[Note]) -> Vec<Note> {
    let mut out: Vec<Vec<Note>> = budget::par_map(PITCHES, THREADS, |i| {
        let p = LO + i;
        let o = |t: usize| field.onset(t, p);
        // 下の 4 つの部分音のどれかが、隣の半音より強い
        let pitched = |t: usize| {
            PARTIALS[..4].iter().any(|h| {
                let lv = |m: usize| field.mean(&(t + 3..t + 7), m);
                let x = lv(p + h);
                x >= lv(p + h - 1) && x >= lv(p + h + 1)
            })
        };
        (5..field.frames.saturating_sub(8))
            .filter(|&t| {
                o(t) >= ONSET_MIN_DB
                    && (t - 5..t).all(|k| o(k) < o(t))
                    && (t + 1..t + 6).all(|k| o(k) <= o(t))
                    && pitched(t)
            })
            .map(|t| field.note_at(t, p))
            .collect()
    });
    let mut add = |n: Note| {
        let slot = (n.pitch as usize).checked_sub(LO);
        let Some(v) = slot.and_then(|i| out.get_mut(i)) else {
            return;
        };
        if !v.iter().any(|m| (m.start - n.start).abs() <= SAME_ONSET) {
            v.push(n);
        }
    };
    given.iter().for_each(|n| add(*n));
    // 低い音の経路の上の、全帯域の増え方の山
    for t in 5..field.frames.saturating_sub(12) {
        if !field.is_flux_peak(t, SPLIT_FLUX_DB) {
            continue;
        }
        for track in &field.tracks {
            if let Some(p) = track.at(t + 8) {
                add(field.note_at(t, p as usize));
            }
        }
    }
    let mut out = out.concat();
    out.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    out
}

// ---- 証拠 -------------------------------------------------------------------

/// 譜起こしのモデル(basic-pitch など)の、フレームごとの活性。手がかりの 1 つとして使う(無くてもよい)
#[derive(Clone, Debug, Default)]
pub struct PitchPrior {
    /// フレームの時刻(秒、昇順)
    pub times: Vec<f64>,
    /// 0 番の音の高さ(MIDI)と、高さの数
    pub lo: u8,
    pub pitches: usize,
    /// 続いている音・立ち上がりの活性(フレーム × 高さ)
    pub note: Vec<f32>,
    pub onset: Vec<f32>,
}

impl PitchPrior {
    fn at(&self, v: &[f32], t: isize, midi: isize) -> f32 {
        let (p, n) = (midi - self.lo as isize, self.pitches as isize);
        if t < 0 || p < 0 || p >= n {
            return 0.0;
        }
        v.get((t * n + p) as usize).copied().unwrap_or(0.0)
    }

    /// 時刻 `secs` の、高さ `pitch` の続いている音の活性
    pub(crate) fn sustain(&self, secs: f64, pitch: u8) -> f32 {
        let t = self.times.partition_point(|x| *x < secs);
        self.at(&self.note, t as isize, pitch as isize)
    }

    /// 候補の手がかり 5 つ: 立ち上がり・続き・続きの増え方・下の倍音の位置との差・隣の半音との差
    fn describe(&self, n: &Note) -> [f32; 5] {
        let t = self.times.partition_point(|x| *x < n.start) as isize;
        let p = n.pitch as isize;
        let on = |p: isize| {
            (t - 3..t + 6)
                .map(|t| self.at(&self.onset, t, p))
                .fold(0.0, f32::max)
        };
        let mean = |r: Range<isize>| {
            let k = (r.end - r.start) as f32;
            r.map(|t| self.at(&self.note, t, p)).sum::<f32>() / k
        };
        let (a, held) = (on(p), mean(t + 1..t + 10));
        let below = on(p - 12).max(on(p - 19)).max(on(p - 24));
        [
            a,
            held,
            held - mean(t - 4..t),
            a - below,
            a - on(p - 1).max(on(p + 1)),
        ]
    }
}

/// 証拠の材料(曲全体の音から求めたものだけ)
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// 拍の時刻(秒)。繰り返しと、格子からのずれを見る。無ければ使わない
    pub beats: &'a [f64],
    /// 曲全体の音・左右の差の音の活性
    pub mid: Option<&'a PitchPrior>,
    pub side: Option<&'a PitchPrior>,
}

/// 手がかりのまとまり(1 つずつ外して効き目を確かめる単位)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    /// 音の高さ・長さ・大きさ
    Basic,
    /// 立ち上がりの強さ
    Attack,
    /// 位相が続いているか(定理 2.1)
    Phase,
    /// 倍音の疑い(定理 2.2・2.3)
    Ghost,
    /// 調波の割合・倍音の並び(定理 2.5)
    Harmonic,
    /// 低い音の経路(定理 2.4)
    Carrier,
    /// 拍ごとの繰り返しと格子
    Repeat,
    /// 譜起こしのモデルの活性(曲全体の音)
    Prior,
    /// 譜起こしのモデルの活性(左右の差の音)
    SidePrior,
    /// フィルタによらない高さの確からしさ([`crate::homomorphic_pitch`]。[`describe`] の後ろに足したときだけ使える)
    Homomorphic,
}

/// 手がかりの名前とまとまり([`describe`] の並び順)
pub const FEATURES: [(&str, Cue); 48] = [
    ("高さ", Cue::Basic),
    ("長さ", Cue::Basic),
    ("大きさ", Cue::Basic),
    ("周りの最大からの大きさ", Cue::Basic),
    ("立ち上がり", Cue::Attack),
    ("基音の増え方", Cue::Attack),
    ("部分音の増え方の最大", Cue::Attack),
    ("鳴り始める前の大きさ", Cue::Attack),
    ("全帯域の増え方", Cue::Attack),
    ("全帯域からの基音の増え方", Cue::Attack),
    ("同時に立ち上がる高さの割合", Cue::Attack),
    ("立ち上がりの後の減り方", Cue::Attack),
    ("基音の位相", Cue::Phase),
    ("部分音の位相", Cue::Phase),
    ("前から鳴っていて位相が続く", Cue::Phase),
    ("親からの大きさ", Cue::Ghost),
    ("親との左右の差", Cue::Ghost),
    ("親との位相の同期", Cue::Ghost),
    ("親の倍音からの飛び出し", Cue::Ghost),
    ("親との立ち上がりの差", Cue::Ghost),
    ("調波の割合", Cue::Harmonic),
    ("倍音と間の差", Cue::Harmonic),
    ("隣の半音との差", Cue::Harmonic),
    ("1 オクターブ下", Cue::Harmonic),
    ("1 オクターブと 5 度下", Cue::Harmonic),
    ("下のいちばん強い音", Cue::Harmonic),
    ("第 2 倍音", Cue::Harmonic),
    ("第 3 倍音", Cue::Harmonic),
    ("櫛の経路の上", Cue::Carrier),
    ("櫛の経路が移った", Cue::Carrier),
    ("櫛の目立ち方", Cue::Carrier),
    ("基音の経路の上", Cue::Carrier),
    ("基音の経路が移った", Cue::Carrier),
    ("基音の目立ち方", Cue::Carrier),
    ("繰り返しの平均", Cue::Repeat),
    ("繰り返しの上位", Cue::Repeat),
    ("16 分の格子からのずれ", Cue::Repeat),
    ("モデルの立ち上がり", Cue::Prior),
    ("モデルの続き", Cue::Prior),
    ("モデルの続きの増え方", Cue::Prior),
    ("モデルの倍音の位置との差", Cue::Prior),
    ("モデルの隣との差", Cue::Prior),
    ("Side の立ち上がり", Cue::SidePrior),
    ("Side の続き", Cue::SidePrior),
    ("Side の続きの増え方", Cue::SidePrior),
    ("Side の倍音の位置との差", Cue::SidePrior),
    ("Side の隣との差", Cue::SidePrior),
    ("モデルのその時刻の順位", Cue::Prior),
];
/// [`FEATURES`] の中の、落とした理由を見分けるのに使う手がかりの番号
const BEFORE: usize = 7;
const HELD: usize = 14;
const HARMONICITY: usize = 20;

/// 繰り返しを見る間隔(拍)
const REPEAT_BEATS: [f64; 5] = [1.0, 2.0, 4.0, 8.0, 16.0];

/// 候補ごとの手がかりを測る([`FEATURES`] の並び)
pub fn describe(field: &PhaseField, notes: &[Note], cx: &Context) -> Vec<Vec<f32>> {
    if field.frames < 16 {
        return vec![vec![0.0; FEATURES.len()]; notes.len()];
    }
    // モデルの立ち上がりの活性の、曲の中での順位
    let rank = cx.mid.filter(|p| p.pitches > 0).map(|p| {
        let v: Vec<f32> = p
            .onset
            .chunks(p.pitches)
            .map(|r| r.iter().copied().fold(0.0, f32::max))
            .collect();
        let mut s = v.clone();
        s.sort_by(f32::total_cmp);
        (&p.times, v, s)
    });
    let b = cx.beats;
    let beat = |t: f64| -> f64 {
        let i = b.partition_point(|x| *x <= t).clamp(1, b.len() - 1);
        (i - 1) as f64 + (t - b[i - 1]) / (b[i] - b[i - 1]).max(1e-6)
    };
    let time = |x: f64| -> f64 {
        let i = (x.floor().max(0.0) as usize).min(b.len() - 2);
        b[i] + (x - i as f64) * (b[i + 1] - b[i])
    };
    budget::par_map(notes.len(), THREADS, |i| {
        let n = &notes[i];
        let p = n.pitch as usize;
        let s = field.frame(n.start).min(field.frames - 10);
        let e = field.frame(n.end).clamp(s + 3, field.frames - 1);
        let body = s + 2..(e + 1).min(s + 41);
        let level = field.mean_db(&body, p);
        let at = |m: usize| field.mean_db(&body, m);
        let start = body.start..(body.start + 4).min(body.end);
        let around = (LO..=HI)
            .map(|m| field.mean_db(&start, m))
            .fold(FLOOR_DB, f32::max);
        let rises = PARTIALS.map(|h| {
            let lo = (s.saturating_sub(8)..=s).map(|t| field.db(t, p + h));
            let hi = (s..s + 9).map(|t| field.db(t, p + h));
            hi.fold(f32::MIN, f32::max) - lo.fold(f32::MAX, f32::min)
        });
        let before = field.mean_db(&(s.saturating_sub(8)..s.saturating_sub(3).max(1)), p) - level;
        let flux = (s.saturating_sub(2)..s + 5)
            .map(|t| field.flux[t])
            .fold(0.0, f32::max);
        let together = (LO..=TOP_PITCH)
            .filter(|p| field.onset_near(s, *p, 2) > 6.0)
            .count() as f32
            / PITCHES as f32;
        let decay = field.mean_db(&((s + 8).min(e)..(s + 14).min(e + 1)), p)
            - field.mean_db(&(s..s + 6), p);
        let (re, size) = field.agreement(s, p);
        let all = field.phase_coherence(s, p);
        // 前から同じくらい鳴っていて、かつ位相が続いているほど大きい(0〜1)
        let held = (1.0 + before / 20.0).clamp(0.0, 1.0) * all.max(0.0);
        // 倍音の位置に親が無いほど低い音は、親よりずっと強いのと同じ扱い
        let g = field.ghost(&body, p).unwrap_or(Ghost {
            parent: 0,
            level: 40.0,
            pan: 0.0,
            lock: 0.0,
            stands_out: 20.0,
            onset: 0.0,
        });
        let below = |k: usize| match p.checked_sub(k) {
            Some(m) if m >= LO => at(m) - level,
            _ => FLOOR_DB,
        };
        let mean = |v: [usize; 6]| v.iter().map(|h| at(p + h)).sum::<f32>() / 6.0;
        let mut v = vec![
            p as f32,
            ((n.end - n.start).max(0.02) as f32).log2(),
            level,
            level - around,
            field.onset_near(s, p, 2),
            rises[0],
            rises.into_iter().fold(0.0, f32::max),
            before,
            flux,
            rises[0] - flux,
            together,
            decay,
            if size > 0.0 { re / size } else { 0.0 },
            all,
            held,
            g.level,
            g.pan,
            g.lock,
            g.stands_out,
            g.onset,
            field.harmonicity(&body, p),
            mean(PARTIALS) - mean(BETWEEN),
            level - 0.5 * (at(p.saturating_sub(1)) + at(p + 1)),
            below(12),
            below(19),
            (1..=12).map(below).fold(FLOOR_DB, f32::max),
            at(p + 12) - level,
            at(p + 19) - level,
        ];
        let near = s + 3..(s + 20).min(field.frames);
        for track in &field.tracks {
            let share = track.share(&near, p);
            let moved = track.at(s.saturating_sub(8)) != Some(n.pitch);
            v.push(share);
            v.push(if moved { share } else { 0.0 });
            v.push(track.strength(&near, p));
        }
        if b.len() >= 2 {
            let x = beat(n.start);
            let last = field.frames as f64 * field.hop;
            let mut o: Vec<f32> = REPEAT_BEATS
                .iter()
                .flat_map(|d| [x - d, x + d])
                .map(time)
                .filter(|t| *t >= 0.0 && *t < last)
                .map(|t| field.onset_near(field.frame(t), p, 3))
                .collect();
            o.sort_by(|a, b| b.total_cmp(a));
            let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
            v.push(mean(&o));
            v.push(mean(&o[..o.len().min(4)]));
            v.push((4.0 * x - (4.0 * x).round()).abs() as f32);
        } else {
            v.extend([0.0; 3]);
        }
        for prior in [cx.mid, cx.side] {
            v.extend(prior.map_or([0.0; 5], |x| x.describe(n)));
        }
        v.push(rank.as_ref().map_or(0.0, |(times, v, sorted)| {
            let t = times.partition_point(|x| *x < n.start);
            let x = v.get(t.min(v.len().saturating_sub(1))).copied();
            let k = sorted.partition_point(|y| *y < x.unwrap_or(0.0));
            k as f32 / sorted.len().max(1) as f32
        }));
        v
    })
}

/// 1 つの手がかりの折れ線の、節の数
const KNOTS: usize = 5;

/// 手がかりごとの折れ線の和で、候補が本物の音符である確率(対数オッズ)を出す
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EvidenceModel {
    /// 使う手がかり([`FEATURES`] の番号。その後ろは [`crate::homomorphic_pitch::FEATURES`])
    used: Vec<usize>,
    /// 手がかりごとの節の位置と、その値
    knots: Vec<[f32; KNOTS]>,
    values: Vec<[f32; KNOTS]>,
    bias: f32,
}

/// 値の位置(節の番号と、次の節へ寄っている割合)。端の外は端の値
fn locate(knots: &[f32; KNOTS], x: f32) -> (usize, f32) {
    let x = x.clamp(knots[0], knots[KNOTS - 1]);
    let i = knots.partition_point(|k| *k <= x).clamp(1, KNOTS - 1) - 1;
    (i, (x - knots[i]) / (knots[i + 1] - knots[i]).max(1e-6))
}

impl EvidenceModel {
    /// 同梱の係数。譜起こしのモデルの活性がある場合・無い場合の 2 つ(学ばせ方は調査文書 13.27 節)
    pub fn builtin(with_prior: bool) -> EvidenceModel {
        let json = include_str!("../data/phase_evidence.json");
        let [with, without]: [EvidenceModel; 2] = serde_json::from_str(json).unwrap_or_default();
        if with_prior {
            with
        } else {
            without
        }
    }

    /// 候補の対数オッズ
    pub fn score(&self, x: &[f32]) -> f32 {
        self.bias + (0..self.used.len()).map(|j| self.part(j, x)).sum::<f32>()
    }

    fn part(&self, j: usize, x: &[f32]) -> f32 {
        let (i, w) = locate(&self.knots[j], x[self.used[j]]);
        self.values[j][i] * (1.0 - w) + self.values[j][i + 1] * w
    }

    /// 手がかりごとの、対数オッズへの寄与([`FEATURES`] の番号と値)。落ちた理由を調べる用
    pub fn parts(&self, x: &[f32]) -> Vec<(usize, f32)> {
        self.used
            .iter()
            .enumerate()
            .map(|(j, f)| (*f, self.part(j, x)))
            .collect()
    }

    pub fn probability(&self, x: &[f32]) -> f32 {
        1.0 / (1.0 + (-self.score(x)).exp())
    }

    /// 答えの分かっている候補から係数を求める(L2 の罰則つきのロジスティック回帰、ニュートン法。乱数は使わない)。
    /// `without` に挙げた手がかりは使わない。評価の側で、試す曲を抜いて学ばせるのに使う
    pub fn fit(rows: &[(&[f32], bool)], without: &[Cue]) -> EvidenceModel {
        const L2: f64 = 30.0;
        let Some((first, _)) = rows.first() else {
            return EvidenceModel::default();
        };
        let cue = |i: usize| FEATURES.get(i).map_or(Cue::Homomorphic, |f| f.1);
        let used: Vec<usize> = (0..first.len())
            .filter(|i| !without.contains(&cue(*i)))
            .collect();
        let knots: Vec<[f32; KNOTS]> = budget::par_map(used.len(), THREADS, |j| {
            let mut v: Vec<f32> = rows.iter().map(|r| r.0[used[j]]).collect();
            v.sort_by(f32::total_cmp);
            let mut k: [f32; KNOTS] = std::array::from_fn(|i| {
                let q = 0.01 + 0.98 * i as f64 / (KNOTS - 1) as f64;
                v[((v.len() - 1) as f64 * q).round() as usize]
            });
            for i in 1..KNOTS {
                k[i] = k[i].max(k[i - 1] + 1e-4 * (1.0 + k[i - 1].abs()));
            }
            k
        });
        let (m, dim) = (used.len(), used.len() * KNOTS + 1);
        let mut w = vec![0f64; dim];
        for _ in 0..12 {
            // 勾配とヘッセ行列(上三角)
            let parts = budget::par_ranges(rows.len(), THREADS, |range| {
                let (mut g, mut h) = (vec![0f64; dim], vec![0f64; dim * dim]);
                let mut x = vec![(0usize, 0f64); 2 * m + 1];
                x[2 * m] = (dim - 1, 1.0);
                for r in range {
                    let mut z = w[dim - 1];
                    for (j, (&f, k)) in used.iter().zip(&knots).enumerate() {
                        let (i, b) = locate(k, rows[r].0[f]);
                        let i = j * KNOTS + i;
                        x[2 * j] = (i, 1.0 - b as f64);
                        x[2 * j + 1] = (i + 1, b as f64);
                        z += w[i] * (1.0 - b as f64) + w[i + 1] * b as f64;
                    }
                    let p = 1.0 / (1.0 + (-z).exp());
                    let d = p - f64::from(u8::from(rows[r].1));
                    let c = p * (1.0 - p) + 1e-6;
                    for (k, &(i, a)) in x.iter().enumerate() {
                        g[i] += d * a;
                        let row = &mut h[i * dim..(i + 1) * dim];
                        for &(j, b) in &x[k..] {
                            row[j] += c * a * b;
                        }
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
                for j in 0..i {
                    h[i * dim + j] = h[j * dim + i];
                }
            }
            let step = solve(h, g);
            let size = step.iter().fold(0f64, |m, x| m.max(x.abs()));
            w.iter_mut().zip(step).for_each(|(x, d)| *x -= d);
            if size < 1e-3 {
                break;
            }
        }
        EvidenceModel {
            values: w[..dim - 1]
                .chunks(KNOTS)
                .map(|c| std::array::from_fn(|i| c[i] as f32))
                .collect(),
            bias: w[dim - 1] as f32,
            used,
            knots,
        }
    }
}

/// 正定値の対称な連立方程式を解く(コレスキー分解)
pub(crate) fn solve(mut a: Vec<f64>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for i in 0..n {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| a[i * n + k] * a[j * n + k]).sum();
            let v = a[i * n + j] - s;
            a[i * n + j] = if i == j {
                v.max(1e-12).sqrt()
            } else {
                v / a[j * n + j]
            };
        }
    }
    for i in 0..n {
        let s: f64 = (0..i).map(|k| a[i * n + k] * b[k]).sum();
        b[i] = (b[i] - s) / a[i * n + i];
    }
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|k| a[k * n + i] * b[k]).sum();
        b[i] = (b[i] - s) / a[i * n + i];
    }
    b
}

/// 期待される F 値がいちばん高くなる、確率の下限。
///
/// 確率の高い順に k 個残すと、当たりの期待値は確率の和 S_k、F の期待値はおよそ 2·S_k / (k + 正解の数)。
/// 正解の数は、候補の確率の総和を `coverage`(候補が正解を覆う割合)で割って見積もる。固定の下限を持たず、曲ごとに決まる
pub fn select(probability: &[f32], coverage: f32) -> f32 {
    let mut p: Vec<f32> = probability.to_vec();
    p.sort_by(|a, b| b.total_cmp(a));
    let truth = p.iter().sum::<f32>() / coverage.max(0.05);
    let mut sum = 0.0;
    let mut best = (0.0, 1.0);
    for (k, x) in p.iter().enumerate() {
        sum += x;
        let f = 2.0 * sum / (k as f32 + 1.0 + truth);
        if f > best.0 {
            best = (f, *x);
        }
    }
    best.1
}

// ---- 決め直し ---------------------------------------------------------------

/// 決め直しの設定
#[derive(Clone, Copy, Debug)]
pub struct RefineOptions {
    /// 候補が正解を覆う割合の見積もり([`select`])。1 なら、候補に無い音符は数えない(余分が少なくなる側)。
    /// 下げるほど多く残す
    pub coverage: f32,
    /// 変調の軌道も測る
    pub modulation: bool,
}

impl Default for RefineOptions {
    fn default() -> Self {
        RefineOptions {
            coverage: 1.0,
            modulation: false,
        }
    }
}

/// 候補を落とした主な理由
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// 前から続いている音(偽の弾き直し)。前の音符へまとめる
    Continuation,
    /// 下の音の倍音
    Ghost,
    /// 音程のはっきりしない音(打楽器・効果音)
    Noise,
    /// どれでもないが、証拠が足りない
    Weak,
}

/// 決め直した結果
#[derive(Clone, Debug, Default)]
pub struct Refined {
    pub notes: Vec<Note>,
    /// 音符ごとの確率
    pub probability: Vec<f32>,
    /// 変調の軌道(設定で測ったとき)
    pub modulation: Vec<ModulationTrajectory>,
    /// 落とした数([`Dropped`] の並び)
    pub dropped: [usize; 4],
}

/// 落とした理由の見分け(表示と、前の音符へまとめるかの判断だけに使う。残すかどうかには使わない)
fn reason(field: &PhaseField, n: &Note, x: &[f32]) -> Dropped {
    let s = field.frame(n.start);
    let body = s + 2..field.frame(n.end).clamp(s + 3, s + 40);
    if x[BEFORE] > -10.0 && x[HELD] > 0.3 {
        return Dropped::Continuation;
    }
    if let Some(g) = field.ghost(&body, n.pitch as usize) {
        if g.level < 0.0 && g.pan < 0.2 && g.lock > 0.5 {
            return Dropped::Ghost;
        }
    }
    if x[HARMONICITY] < 0.6 {
        return Dropped::Noise;
    }
    Dropped::Weak
}

/// 候補の音符を、証拠の和で選び直す。前から続いている音とみなして落とした候補は、前の同じ高さの音符へまとめる(定理 2.4)
pub fn refine_candidates(
    field: &PhaseField,
    candidates: &[Note],
    cx: &Context,
    model: &EvidenceModel,
    opts: &RefineOptions,
) -> Refined {
    let x = describe(field, candidates, cx);
    refine_described(field, candidates, &x, model, opts)
}

/// 手がかりを測り終えた候補を選び直す(係数や設定を替えて比べるときに、測り直さなくて済む)
pub fn refine_described(
    field: &PhaseField,
    candidates: &[Note],
    x: &[Vec<f32>],
    model: &EvidenceModel,
    opts: &RefineOptions,
) -> Refined {
    let p: Vec<f32> = x.iter().map(|x| model.probability(x)).collect();
    refine_scored(field, candidates, x, &p, opts)
}

/// 確率 `p` まで決まっている候補から残すものを選び、落とした続きを前の音符へまとめる
pub fn refine_scored(
    field: &PhaseField,
    candidates: &[Note],
    x: &[Vec<f32>],
    p: &[f32],
    opts: &RefineOptions,
) -> Refined {
    let floor = select(p, opts.coverage);
    let keep: Vec<bool> = p.iter().map(|p| *p >= floor).collect();
    refine_kept(field, candidates, x, p, &keep, opts)
}

/// 残す候補(`keep`)まで決まっているときの、[`refine_scored`] の残りの段(`opts.coverage` は使わない)
pub fn refine_kept(
    field: &PhaseField,
    candidates: &[Note],
    x: &[Vec<f32>],
    p: &[f32],
    keep: &[bool],
    opts: &RefineOptions,
) -> Refined {
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|a, b| candidates[*a].start.total_cmp(&candidates[*b].start));
    let mut out = Refined::default();
    // 高さごとの、最後に残した音符
    let mut last = [None::<usize>; 256];
    for i in order {
        let n = candidates[i];
        let prev = last[n.pitch as usize].map(|k| &mut out.notes[k]);
        if keep[i] {
            // 同じ高さの次の音符が始まれば、前の音符はそこで終わる
            if let Some(prev) = prev {
                prev.end = prev.end.min(n.start).max(prev.start + field.hop);
            }
            last[n.pitch as usize] = Some(out.notes.len());
            out.notes.push(n);
            out.probability.push(p[i]);
            continue;
        }
        let why = reason(field, &n, &x[i]);
        if let (Dropped::Continuation, Some(prev)) = (why, prev) {
            if n.start <= prev.end + 0.12 {
                prev.end = prev.end.max(n.end);
            }
        }
        out.dropped[why as usize] += 1;
    }
    if opts.modulation {
        out.modulation = budget::par_map(out.notes.len(), THREADS, |i| {
            ModulatedNote::measure(field, out.notes[i]).modulation
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const SR: f32 = 48_000.0;

    fn silence(secs: f64) -> Vec<f32> {
        vec![0.0; (secs * SR as f64) as usize]
    }

    /// 倍音の和の音を足す。`gain(h, t)` は第 h 倍音の、曲の頭から t 秒での大きさ
    fn add_tone(
        out: &mut [f32],
        pitch: f64,
        span: (f64, f64),
        phase: f64,
        gain: impl Fn(u32, f64) -> f64,
    ) {
        let f = hz(pitch, 0.0);
        let (a, b) = ((span.0 * SR as f64) as usize, (span.1 * SR as f64) as usize);
        for (i, s) in out.iter_mut().enumerate().take(b).skip(a) {
            let t = i as f64 / SR as f64;
            let edge = ((t - span.0) / 0.003).min((span.1 - t) / 0.003).min(1.0);
            let x: f64 = (1..=10)
                .map(|h| gain(h, t) * (h as f64 * (TAU * f * (t - span.0) + phase)).sin())
                .sum();
            *s += (0.2 * edge * x) as f32;
        }
    }

    fn saw(h: u32) -> f64 {
        1.0 / h as f64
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

    fn note(start: f64, end: f64, pitch: u8) -> Note {
        Note {
            start,
            end,
            pitch,
            vel: 90,
        }
    }

    /// 0.5 秒ごとに沈むサイドチェインの音量
    fn pump(t: f64) -> f64 {
        0.15 + 0.85 * ((t % 0.5) / 0.35).min(1.0)
    }

    /// 定理 2.1: 音量が大きく揺れても、鳴り続けていれば位相は揃う。同じ音量のまま 16 分で弾き直すと外れる
    #[test]
    fn pumped_sustain_is_continuous_and_repeated_notes_reset() {
        let mut held = silence(4.0);
        add_tone(&mut held, 45.0, (0.0, 4.0), 0.3, |h, t| saw(h) * pump(t));
        let mut struck = silence(4.0);
        for k in 0..32 {
            let t = k as f64 * 0.125;
            // 弾き直しのたびに位相が決まった量だけ飛ぶ
            let phase = TAU * (k as f64 * 0.381_966).fract();
            add_tone(&mut struck, 45.0, (t, t + 0.125), phase, |h, _| saw(h));
        }
        let mean = |x: &[f32], step: f64| {
            let field = PhaseField::new(x, None, SR, 0.0);
            let v: Vec<f32> = (0..)
                .map(|k| 0.5 + k as f64 * step)
                .take_while(|t| *t < 3.5)
                .map(|t| field.phase_coherence(field.frame(t), 45))
                .collect();
            v.iter().sum::<f32>() / v.len() as f32
        };
        let (held, struck) = (mean(&held, 0.5), mean(&struck, 0.125));
        assert!(held > 0.9, "伸ばしている音 {held}");
        assert!(struck < 0.5, "弾き直し {struck}");
    }

    /// 定理 2.2・2.3: 倍音は親と左右の位置・位相の進みが揃う。別の位置で鳴るオクターブ上の音は揃わない
    #[test]
    fn ghost_differs_from_a_real_octave() {
        let mut low = silence(2.0);
        add_tone(&mut low, 48.0, (0.2, 1.8), 0.0, |h, _| saw(h));
        // 倍音だけ: 48 の第 2 倍音が 60 に見える
        let field = PhaseField::new(&low, None, SR, 0.0);
        let r = field.frame(0.5)..field.frame(1.5);
        let ghost = field.ghost(&r, 60).unwrap();
        assert_eq!(ghost.parent, 48);
        assert!(ghost.lock > 0.95 && ghost.pan < 0.02, "{ghost:?}");
        assert!(ghost.level < 0.0, "{ghost:?}");
        // 本物: 6 セントずれた 60 を右寄りで重ねる
        let mut upper = silence(2.0);
        add_tone(&mut upper, 60.06, (0.7, 1.8), 1.0, |h, _| 2.0 * saw(h));
        let mid: Vec<f32> = low.iter().zip(&upper).map(|(a, b)| a + 0.5 * b).collect();
        let side: Vec<f32> = upper.iter().map(|b| -0.4 * b).collect();
        let field = PhaseField::new(&mid, Some(&side), SR, 0.0);
        let r = field.frame(0.9)..field.frame(1.6);
        let real = field.ghost(&r, 60).unwrap();
        assert!(real.pan > 0.3, "{real:?}");
        assert!(real.lock < ghost.lock, "{real:?}");
        assert!(real.stands_out > ghost.stands_out + 3.0, "{real:?}");
    }

    /// 定理 2.5: 倍音だけの音はほぼ 1、雑音は 1/2 のあたり
    #[test]
    fn harmonicity_separates_tones_from_noise() {
        assert_eq!(harmonicity(&[1.0, 0.5], &[0.0, 0.0]), 1.0);
        assert_eq!(harmonicity(&[2.0; 6], &[2.0; 6]), 0.5);
        assert_eq!(harmonicity(&[0.0], &[0.0]), 0.0);
        let mut tone = silence(1.0);
        add_tone(&mut tone, 57.0, (0.0, 1.0), 0.0, |h, _| saw(h));
        let hiss: Vec<f32> = noise(7, 48_000).iter().map(|x| 0.2 * x).collect();
        let at = |x: &[f32]| {
            let field = PhaseField::new(x, None, SR, 0.0);
            field.harmonicity(&(field.frame(0.2)..field.frame(0.8)), 57)
        };
        let (tone, hiss) = (at(&tone), at(&hiss));
        assert!(tone > 0.98, "{tone}");
        assert!((0.2..0.8).contains(&hiss), "{hiss}");
    }

    /// 定理 2.4: 途切れずに続く 2 つの区間をつないでも、軌道の値はそのまま残る
    #[test]
    fn joining_keeps_the_trajectory() {
        let mut x = silence(2.0);
        add_tone(&mut x, 45.0, (0.0, 2.0), 0.0, |h, t| saw(h) * pump(t));
        let field = PhaseField::new(&x, None, SR, 0.0);
        let cut = field.frame(1.0) as f64 * field.hop;
        let part = |a, b| ModulatedNote::measure(&field, note(a, b, 45));
        let whole = part(0.0, 1.5);
        assert_eq!(part(0.0, cut).join(part(cut, 1.5)), whole);
        assert!(whole.modulation.depth_db() > 5.0);
    }

    /// ウォブルベース: フィルタを 4Hz で開け閉めする音から、2 つの音符と明るさの軌道を取り出す
    #[test]
    fn wobble_bass_becomes_two_modulated_notes() {
        // 開き具合(0〜1)。閉じると第 3 倍音から上が消える
        let open = |t: f64| 0.5 - 0.5 * (TAU * 4.0 * t).cos();
        let filter = |h: u32, t: f64| {
            let cut = 1.5 + 8.0 * open(t);
            saw(h) / (1.0 + (h as f64 / cut).powi(6))
        };
        let mut x = silence(4.2);
        add_tone(&mut x, 33.0, (0.1, 2.0), 0.0, filter);
        add_tone(&mut x, 36.0, (2.0, 4.0), 0.0, filter);
        let field = PhaseField::new(&x, None, SR, 0.0);
        let notes = track_wobble_carriers(&field);
        let found: Vec<(u8, f64, f64)> = notes
            .iter()
            .map(|n| (n.note.pitch, n.note.start, n.note.end))
            .collect();
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].0, found[1].0), (33, 36));
        assert!((found[0].1 - 0.1).abs() < 0.1, "{found:?}");
        assert!((found[1].1 - 2.0).abs() < 0.1, "{found:?}");
        // 明るさの軌道は、開き具合と一緒に動く
        let m = &notes[1].modulation;
        let start = notes[1].note.start;
        let pairs: Vec<(f64, f64)> = m
            .spectral_centroid_ratio
            .iter()
            .enumerate()
            .map(|(i, c)| (open(start + i as f64 * m.hop), *c as f64))
            .skip(20)
            .take(140)
            .collect();
        let n = pairs.len() as f64;
        let (ma, mb) = pairs
            .iter()
            .fold((0.0, 0.0), |s, p| (s.0 + p.0 / n, s.1 + p.1 / n));
        let sum = |f: &dyn Fn(&(f64, f64)) -> f64| pairs.iter().map(f).sum::<f64>();
        let r = sum(&|p| (p.0 - ma) * (p.1 - mb))
            / (sum(&|p| (p.0 - ma).powi(2)) * sum(&|p| (p.1 - mb).powi(2))).sqrt();
        assert!(r > 0.7, "開き具合との相関 {r}");
    }

    /// 期待 F: 確かな候補だけを残す。候補が無ければ何も残さない
    #[test]
    fn selection_keeps_the_confident_candidates() {
        let p = [0.95, 0.9, 0.85, 0.1, 0.05, 0.05];
        let floor = select(&p, 1.0);
        assert_eq!(p.iter().filter(|x| **x >= floor).count(), 3);
        assert_eq!(select(&[], 1.0), 1.0);
    }

    /// 折れ線の和は、真ん中だけが当たりという形も学べる
    #[test]
    fn model_learns_a_non_monotonic_cue() {
        let rows: Vec<(Vec<f32>, bool)> = (0..2000)
            .map(|i| {
                let mut x = vec![0.0; FEATURES.len()];
                x[0] = (i % 100) as f32;
                (x, (30..70).contains(&(i % 100)))
            })
            .collect();
        let rows: Vec<(&[f32], bool)> = rows.iter().map(|r| (&r.0[..], r.1)).collect();
        let m = EvidenceModel::fit(&rows, &[]);
        let at = |v: f32| {
            let mut x = vec![0.0; FEATURES.len()];
            x[0] = v;
            m.probability(&x)
        };
        assert!(at(50.0) > 0.8 && at(5.0) < 0.2 && at(95.0) < 0.2);
        let json = serde_json::to_string(&m).unwrap();
        let back: EvidenceModel = serde_json::from_str(&json).unwrap();
        assert_eq!(back.probability(rows[3].0), m.probability(rows[3].0));
    }

    /// 伸ばしている低い音(サイドチェインつき)・16 分の連打・オクターブの和音・打楽器の雑音の短い曲。
    /// 返すのは (音, 本物の候補, 偽の候補)。偽は、鳴り続けている音の途中の弾き直し・倍音・雑音の所の音符
    fn tune(low: u8, seed: u64) -> (Vec<f32>, Vec<Note>, Vec<Note>) {
        let mut x = silence(8.0);
        let (mut real, mut fake) = (Vec::new(), Vec::new());
        for bar in 0..2 {
            let t = 0.25 + bar as f64 * 4.0;
            let p = low + 3 * bar as u8;
            add_tone(&mut x, p as f64, (t, t + 1.9), 0.0, |h, t| saw(h) * pump(t));
            real.push(note(t, t + 1.9, p));
            for k in 1..4 {
                let s = (t / 0.5).floor() * 0.5 + 0.5 * k as f64;
                fake.push(note(s, s + 0.4, p));
            }
            fake.push(note(t, t + 0.5, p + 12));
            fake.push(note(t, t + 0.5, p + 19));
            for k in 0..8 {
                let s = t + 2.0 + k as f64 * 0.125;
                let phase = TAU * (k as f64 * 0.381_966).fract();
                add_tone(&mut x, p as f64 + 24.0, (s, s + 0.115), phase, |h, _| {
                    saw(h)
                });
                real.push(note(s, s + 0.115, p + 24));
            }
            let s = t + 3.1;
            add_tone(&mut x, p as f64 + 17.0, (s, s + 0.4), 0.0, |h, _| saw(h));
            add_tone(&mut x, p as f64 + 29.0, (s, s + 0.4), 1.0, |h, _| {
                1.5 * saw(h)
            });
            real.push(note(s, s + 0.4, p + 17));
            real.push(note(s, s + 0.4, p + 29));
            // 打楽器の雑音
            let s = t + 3.6;
            let at = (s * SR as f64) as usize;
            for (i, v) in noise(seed + bar, 4800).iter().enumerate() {
                x[at + i] += 0.5 * v * (-(i as f32) / 1200.0).exp();
            }
            for q in [5, 14, 22, 31] {
                fake.push(note(s, s + 0.1, p + q));
            }
        }
        (x, real, fake)
    }

    /// 決め直し: ほかの高さの曲で学んだ重みで、偽の弾き直し・倍音・雑音を落とし、連打とオクターブの和音は残す
    #[test]
    fn refining_drops_fakes_and_keeps_real_notes() {
        let mut rows: Vec<(Vec<f32>, bool)> = Vec::new();
        for (i, low) in [33, 35, 38, 41].into_iter().enumerate() {
            let (x, real, fake) = tune(low, 10 * i as u64 + 1);
            let field = PhaseField::new(&x, None, SR, 0.0);
            for (notes, hit) in [(real, true), (fake, false)] {
                let x = describe(&field, &notes, &Context::default());
                // 罰則に対して例が少なすぎないよう、同じ例を重ねる
                rows.extend((0..20).flat_map(|_| x.clone()).map(|x| (x, hit)));
            }
        }
        let rows: Vec<(&[f32], bool)> = rows.iter().map(|r| (&r.0[..], r.1)).collect();
        // 高さ・長さそのものは使わせない
        let model = EvidenceModel::fit(&rows, &[Cue::Basic]);
        let (x, real, fake) = tune(36, 99);
        let field = PhaseField::new(&x, None, SR, 0.0);
        let mut all = real.clone();
        all.extend(&fake);
        let out = refine_candidates(
            &field,
            &all,
            &Context::default(),
            &model,
            &RefineOptions {
                modulation: true,
                ..Default::default()
            },
        );
        let has = |n: &Note| {
            out.notes
                .iter()
                .any(|m| m.pitch == n.pitch && m.start == n.start)
        };
        let kept = real.iter().filter(|n| has(n)).count();
        let wrong = fake.iter().filter(|n| has(n)).count();
        assert!(kept + 2 >= real.len(), "本物 {kept}/{}", real.len());
        assert!(wrong <= 2, "偽 {wrong}/{}", fake.len());
        assert_eq!(out.modulation.len(), out.notes.len());
        assert_eq!(out.probability.len(), out.notes.len());
        assert_eq!(
            out.dropped.iter().sum::<usize>() + out.notes.len(),
            all.len()
        );
        // 伸ばしている音は 1 つのまま、軌道にサイドチェインの谷が残る
        let held: Vec<usize> = (0..out.notes.len())
            .filter(|i| out.notes[*i].pitch == 36)
            .collect();
        assert_eq!(held.len(), 1);
        assert!(out.notes[held[0]].end > 2.0);
        assert!(out.modulation[held[0]].depth_db() > 5.0);
    }

    /// 同梱の重みが読めて、手がかりの並びと合っている
    #[test]
    fn builtin_weights_match_the_features() {
        let (with, without) = (EvidenceModel::builtin(true), EvidenceModel::builtin(false));
        assert_eq!(with.used.len(), FEATURES.len());
        let prior = |i: &usize| matches!(FEATURES[*i].1, Cue::Prior | Cue::SidePrior);
        assert!(!without.used.is_empty() && !without.used.iter().any(prior));
        // 重みを学んだ曲とは別の音でも、本物の方に高い確率が付く
        let (x, real, fake) = tune(36, 3);
        let field = PhaseField::new(&x, None, SR, 0.0);
        let mean = |notes: &[Note]| {
            let x = describe(&field, notes, &Context::default());
            x.iter().map(|x| without.probability(x)).sum::<f32>() / notes.len() as f32
        };
        let (real, fake) = (mean(&real), mean(&fake));
        assert!(real > 2.0 * fake, "本物 {real} 偽 {fake}");
    }

    /// 音だけから出した候補に、弾いた音が入っている
    #[test]
    fn proposals_cover_the_notes() {
        let (x, real, _) = tune(36, 5);
        let field = PhaseField::new(&x, None, SR, 0.0);
        let found = propose(&field, &[]);
        let missing: Vec<&Note> = real
            .iter()
            .filter(|n| {
                !found
                    .iter()
                    .any(|m| m.pitch == n.pitch && (m.start - n.start).abs() <= SAME_ONSET)
            })
            .collect();
        assert!(missing.len() <= 2, "{missing:?}");
        // 既にある候補は重ねて足さない
        assert_eq!(propose(&field, &found).len(), found.len());
    }

    #[test]
    fn empty_and_silent_input_give_nothing() {
        for x in [Vec::new(), silence(0.05), silence(1.0)] {
            let field = PhaseField::new(&x, None, SR, 0.0);
            assert!(propose(&field, &[]).is_empty());
            assert!(track_wobble_carriers(&field).is_empty());
            let model = EvidenceModel::builtin(false);
            let out = refine_candidates(
                &field,
                &[],
                &Context::default(),
                &model,
                &RefineOptions::default(),
            );
            assert!(out.notes.is_empty());
            // 曲の外の候補を渡しても落ちない
            let far = [note(5.0, 6.0, 60), note(0.0, 0.01, 3)];
            describe(&field, &far, &Context::default());
        }
    }
}
