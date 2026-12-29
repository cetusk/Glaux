//! スペクトルの絵と、時間 × 周波数の四角い範囲だけを変える編集。
//!
//! 編集は短時間フーリエ変換(ハン窓、75% 重なり)で帯域だけを取り出し、その差分を時間波形に足す。
//! 時間の境目は差分に掛ける音量の坂(サンプル単位)で、周波数の境目はビンの坂でなめらかにする。
//! 範囲の外の時間は 1 サンプルも変わらない。左右は M と S に同じ係数を掛けるので、定位も位相も動かない。
//!
//! オフライン処理(確保する)。オーディオスレッドでは使わない。

use rustfft::{num_complex::Complex, FftPlanner};

/// 窓の長さの目安(秒)。44.1 / 48kHz で 4096 点(約 12 Hz 刻み)
const FRAME_SECS: f32 = 0.085;
/// 窓に対するずらし幅(1/4 = 75% 重なり)。ハン窓の 2 乗の和が一定(1.5)になる
const OVERLAP: usize = 4;
const WINDOW_SUM: f32 = 1.5;
/// 時間の境目の坂の長さ(秒)
const TIME_FEATHER_SECS: f64 = 0.010;
/// 周波数の境目の坂の幅: 境目の周波数に対する割合と、最低のビン数
const FREQ_FEATHER: f32 = 0.03;
const FREQ_FEATHER_BINS: f32 = 2.0;
/// これより下・上の境目は、直流・ナイキスト周波数まで含める(画面の下端・上端まで選んだとき)
const LOWEST_HZ: f32 = 20.0;
const HIGHEST_HZ: f32 = 20_000.0;

/// 絵の濃さの範囲: 0 = これ以下(dBFS)、255 = 0 dBFS
pub const FLOOR_DB: f32 = -100.0;
/// 1 列に使う窓の数の上限(長い範囲を少ない列で描くとき、短い音を見落とさないように分けて見る)
const MAX_FRAMES_PER_COL: usize = 8;

fn frame_len(sample_rate: f32) -> usize {
    ((FRAME_SECS * sample_rate) as usize)
        .next_power_of_two()
        .clamp(256, 32_768)
}

fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect()
}

/// `start` からの 1 フレーム。M を実部、S を虚部に入れる(実数の係数を掛ける限り混ざらない)
fn load(buf: &mut [Complex<f32>], channels: &[&[f32]], window: &[f32], start: isize) {
    let at = |c: usize, i: isize| -> f32 {
        let x = channels.get(c).copied().unwrap_or(&[]);
        usize::try_from(i)
            .ok()
            .and_then(|i| x.get(i))
            .copied()
            .unwrap_or(0.0)
    };
    for (k, (b, w)) in buf.iter_mut().zip(window).enumerate() {
        let i = start + k as isize;
        *b = Complex::new(at(0, i) * w, at(1, i) * w);
    }
}

/// 四角い範囲の変え方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpectralMode {
    /// 帯域の音量を変える(下げる・持ち上げる)
    Gain,
    /// 帯域だけを残し、その時間の帯域の外の音量を変える
    Isolate,
}

/// 変える範囲
#[derive(Clone, Debug, PartialEq)]
pub struct SpectralRegion {
    /// 時間の範囲(サンプル)
    pub range: std::ops::Range<usize>,
    /// 始まり・終わりの境目を、範囲の内側でなめらかにつなぐか(素材の途中なら true)
    pub soft: (bool, bool),
    pub low_hz: f32,
    pub high_hz: f32,
    pub mode: SpectralMode,
    /// 音量の変化(dB)。Isolate では帯域の外に掛ける
    pub gain_db: f32,
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// 帯域の中 = 1、外 = 0 の坂つきの形(`f` は Hz、`bin` は 1 ビンの幅)。坂は帯域の外側に置く
fn in_band(f: f32, low: f32, high: f32, bin: f32) -> f32 {
    let feather = |edge: f32| (edge * FREQ_FEATHER).max(bin * FREQ_FEATHER_BINS);
    let above = if low <= LOWEST_HZ {
        1.0
    } else {
        smooth(1.0 - (low - f) / feather(low))
    };
    let below = if high >= HIGHEST_HZ {
        1.0
    } else {
        smooth(1.0 - (f - high) / feather(high))
    };
    above.min(below)
}

/// `channels`(中央 M と、あれば左右差 S。同じ長さ)の決めた範囲を変える
pub fn edit_region(channels: &mut [Vec<f32>], sample_rate: f32, region: &SpectralRegion) {
    let len = channels.first().map_or(0, Vec::len);
    let (a, b) = (region.range.start.min(len), region.range.end.min(len));
    if a >= b || channels.len() > 2 {
        return;
    }
    let n = frame_len(sample_rate);
    let hop = n / OVERLAP;
    let window = hann(n);
    let mut planner = FftPlanner::<f32>::new();
    let (fft, ifft) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let bin = sample_rate / n as f32;
    let gain = 10f32.powf(region.gain_db / 20.0);
    // 元の音との差だけを取り出す係数(正負の周波数で対称な実数)。戻すときの倍率も掛けておく
    let mask: Vec<f32> = (0..n)
        .map(|k| {
            let f = k.min(n - k) as f32 * bin;
            let s = in_band(f, region.low_hz, region.high_hz, bin);
            let amount = match region.mode {
                SpectralMode::Gain => s,
                SpectralMode::Isolate => 1.0 - s,
            };
            (gain - 1.0) * amount / (n as f32 * WINDOW_SUM)
        })
        .collect();

    let mut diff = vec![Complex::new(0.0f32, 0.0); b - a];
    {
        let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
        let mut buf = vec![Complex::new(0.0f32, 0.0); n];
        let mut scratch = vec![
            Complex::new(0.0f32, 0.0);
            fft.get_inplace_scratch_len()
                .max(ifft.get_inplace_scratch_len())
        ];
        // 範囲に掛かるフレームを全部足す(端でも窓の重なりが揃うように、手前から始める)
        let mut start = a as isize - (n - hop) as isize;
        while start < b as isize {
            load(&mut buf, &refs, &window, start);
            fft.process_with_scratch(&mut buf, &mut scratch);
            for (x, m) in buf.iter_mut().zip(&mask) {
                *x *= *m;
            }
            ifft.process_with_scratch(&mut buf, &mut scratch);
            let from = (a as isize - start).max(0) as usize;
            let to = ((b as isize - start) as usize).min(n);
            for i in from..to {
                diff[(start + i as isize) as usize - a] += buf[i] * window[i];
            }
            start += hop as isize;
        }
    }

    let ramp = ((TIME_FEATHER_SECS * sample_rate as f64) as usize)
        .min((b - a) / 2)
        .max(1);
    for (i, d) in diff.iter().enumerate() {
        let mut w = 1.0f32;
        if region.soft.0 {
            w = w.min(smooth((i as f32 + 0.5) / ramp as f32));
        }
        if region.soft.1 {
            w = w.min(smooth(((b - a - i) as f32 - 0.5) / ramp as f32));
        }
        let mut parts = [d.re, d.im].into_iter();
        for (ch, v) in channels.iter_mut().zip(&mut parts) {
            ch[a + i] += v * w;
        }
    }
}

/// スペクトルの絵の周波数の軸(対数)
#[derive(Clone, Copy, Debug)]
pub struct FreqAxis {
    pub low_hz: f32,
    pub high_hz: f32,
    pub rows: usize,
}

/// スペクトルの絵。`edges` は列の境目の素材の位置(サンプル、列の数 + 1 個。減っていく並びでもよい)。
/// 返すのは列ごとに低い方から `rows` 個ずつ並べた濃さ([`FLOOR_DB`] = 0、0 dBFS の正弦波 = 255)
pub fn spectrogram(
    channels: &[&[f32]],
    sample_rate: f32,
    edges: &[f64],
    axis: FreqAxis,
) -> Vec<u8> {
    let n = frame_len(sample_rate);
    let window = hann(n);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let bin = sample_rate / n as f32;
    let bins = n / 2;
    let edge_hz = |r: usize| {
        axis.low_hz * (axis.high_hz / axis.low_hz).powf(r as f32 / axis.rows.max(1) as f32)
    };
    // 振幅 1 の正弦波が 0 dB になるように
    let unit = 1.0 / (n as f32 / 4.0).powi(2);
    let mut buf = vec![Complex::new(0.0f32, 0.0); n];
    let mut power = vec![0.0f32; bins + 1];
    let mut out = Vec::with_capacity(edges.len().saturating_sub(1) * axis.rows);
    for e in edges.windows(2) {
        let (lo, hi) = (e[0].min(e[1]), e[0].max(e[1]));
        let count = (((hi - lo) / (n / 2) as f64).ceil() as usize).clamp(1, MAX_FRAMES_PER_COL);
        power.fill(0.0);
        for j in 0..count {
            let center = lo + (hi - lo) * (j as f64 + 0.5) / count as f64;
            load(
                &mut buf,
                channels,
                &window,
                center.round() as isize - (n / 2) as isize,
            );
            fft.process(&mut buf);
            for (k, p) in power.iter_mut().enumerate() {
                // |M|² + |S|² = 左右の平均の強さ
                let v = (buf[k].norm_sqr() + buf[(n - k) % n].norm_sqr()) * 0.5 * unit;
                *p = p.max(v);
            }
        }
        let db = |p: f32| 10.0 * p.max(1e-12).log10();
        for r in 0..axis.rows {
            let (f0, f1) = (edge_hz(r) / bin, edge_hz(r + 1) / bin);
            let mid = (f0 * f1).sqrt();
            let v = if mid >= bins as f32 {
                FLOOR_DB
            } else if f1 - f0 < 1.0 {
                // 1 ビンより細い段は、両隣のビンの間をつなぐ
                let k = mid as usize;
                let t = mid - k as f32;
                db(power[k]) * (1.0 - t) + db(power[k + 1]) * t
            } else {
                let (k0, k1) = (f0.round() as usize, (f1.round() as usize).min(bins));
                db(power[k0.min(k1)..=k1].iter().copied().fold(0.0, f32::max))
            };
            out.push(
                ((v - FLOOR_DB) / -FLOOR_DB * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8,
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn sine(f: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (std::f64::consts::TAU * f as f64 * i as f64 / SR as f64).sin() as f32)
            .collect()
    }

    fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }

    /// `f` Hz の成分の振幅(ハン窓を掛けた相関)
    fn level(x: &[f32], f: f32) -> f32 {
        let w = hann(x.len());
        let (mut re, mut im, mut sum) = (0.0f64, 0.0f64, 0.0f64);
        for (i, (v, w)) in x.iter().zip(&w).enumerate() {
            let p = std::f64::consts::TAU * f as f64 * i as f64 / SR as f64;
            re += (*v * *w) as f64 * p.cos();
            im += (*v * *w) as f64 * p.sin();
            sum += *w as f64;
        }
        (2.0 * (re * re + im * im).sqrt() / sum) as f32
    }

    fn db(a: f32) -> f32 {
        20.0 * a.max(1e-9).log10()
    }

    fn region(low_hz: f32, high_hz: f32, mode: SpectralMode, gain_db: f32) -> SpectralRegion {
        SpectralRegion {
            range: 24_000..72_000,
            soft: (true, true),
            low_hz,
            high_hz,
            mode,
            gain_db,
        }
    }

    #[test]
    fn only_the_box_changes() {
        let n = 96_000;
        let src = mix(&sine(1_000.0, 0.4, n), &sine(4_000.0, 0.4, n));
        let inner = 26_000..70_000;
        let run = |r: SpectralRegion| {
            let mut ch = vec![src.clone()];
            edit_region(&mut ch, SR, &r);
            let y = ch.remove(0);
            // 範囲の外の時間は 1 サンプルも変わらない
            assert_eq!(y[..24_000], src[..24_000]);
            assert_eq!(y[72_000..], src[72_000..]);
            let part = &y[inner.clone()];
            (
                db(level(part, 1_000.0) / 0.4),
                db(level(part, 4_000.0) / 0.4),
            )
        };
        let (keep, gone) = run(region(3_000.0, 5_000.0, SpectralMode::Gain, -60.0));
        assert!(keep.abs() < 0.05 && gone < -55.0, "{keep} {gone}");
        let (keep, up) = run(region(3_000.0, 5_000.0, SpectralMode::Gain, 6.0));
        assert!(keep.abs() < 0.05 && (up - 6.0).abs() < 0.05, "{keep} {up}");
        let (keep, gone) = run(region(700.0, 1_400.0, SpectralMode::Isolate, -60.0));
        assert!(keep.abs() < 0.05 && gone < -55.0, "{keep} {gone}");
    }

    #[test]
    fn the_edges_do_not_click() {
        // 坂の間も含めて、隣のサンプルとの差が元の波形の最大の傾きを超えない
        let n = 96_000;
        let src = sine(1_000.0, 0.5, n);
        let mut ch = vec![src.clone()];
        edit_region(
            &mut ch,
            SR,
            &region(500.0, 2_000.0, SpectralMode::Gain, -60.0),
        );
        let step = |x: &[f32]| {
            x.windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max)
        };
        assert!(
            step(&ch[0]) < step(&src) * 1.05,
            "{} {}",
            step(&ch[0]),
            step(&src)
        );
    }

    #[test]
    fn stereo_channels_get_the_same_filter() {
        let n = 96_000;
        // 左 = 1000 + 4000、右 = 1000 だけ(左右で大きさも違う)
        let left = mix(&sine(1_000.0, 0.4, n), &sine(4_000.0, 0.3, n));
        let right = sine(1_000.0, 0.1, n);
        let half = |sign: f32| -> Vec<f32> {
            left.iter()
                .zip(&right)
                .map(|(l, r)| (l + sign * r) * 0.5)
                .collect()
        };
        let mut ch = vec![half(1.0), half(-1.0)];
        edit_region(
            &mut ch,
            SR,
            &region(3_000.0, 5_000.0, SpectralMode::Gain, -60.0),
        );
        let l: Vec<f32> = ch[0].iter().zip(&ch[1]).map(|(m, s)| m + s).collect();
        let r: Vec<f32> = ch[0].iter().zip(&ch[1]).map(|(m, s)| m - s).collect();
        let at = |x: &[f32], f| level(&x[26_000..70_000], f);
        assert!(db(at(&l, 4_000.0) / 0.3) < -55.0);
        assert!((db(at(&l, 1_000.0) / 0.4)).abs() < 0.05);
        assert!((db(at(&r, 1_000.0) / 0.1)).abs() < 0.05);
        assert!(at(&r, 4_000.0) < 1e-4, "右へ漏れない");
    }

    #[test]
    fn the_picture_shows_the_tone_where_it_sounds() {
        // 前半 440 Hz、後半 5000 Hz
        let mut x = sine(440.0, 1.0, 48_000);
        x.extend(sine(5_000.0, 0.1, 48_000));
        let axis = FreqAxis {
            low_hz: 20.0,
            high_hz: 20_000.0,
            rows: 160,
        };
        let edges: Vec<f64> = (0..=20).map(|i| i as f64 * 4_800.0).collect();
        let pic = spectrogram(&[&x], SR, &edges, axis);
        assert_eq!(pic.len(), 20 * 160);
        let peak = |c: usize| {
            let col = &pic[c * 160..(c + 1) * 160];
            let r = (0..160).max_by_key(|&r| col[r]).unwrap();
            let hz = 20.0 * 1_000f32.powf((r as f32 + 0.5) / 160.0);
            (hz, col[r] as f32 / 255.0 * 100.0 - 100.0)
        };
        let ((f, d), (g, e)) = (peak(5), peak(15));
        assert!((f / 440.0 - 1.0).abs() < 0.06 && d.abs() < 1.5, "{f} {d}");
        assert!(
            (g / 5_000.0 - 1.0).abs() < 0.06 && (e + 20.0).abs() < 1.5,
            "{g} {e}"
        );
        // 裏返した並び(逆再生)なら、絵も裏返る
        let back: Vec<f64> = edges.iter().rev().copied().collect();
        let rev = spectrogram(&[&x], SR, &back, axis);
        assert_eq!(rev[..160], pic[19 * 160..]);
    }
}
