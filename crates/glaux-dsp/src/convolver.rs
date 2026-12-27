//! 畳み込みリバーブ(実在の部屋などの響き = インパルス応答 IR を、音に畳み込む)。
//!
//! 非一様分割の周波数領域の畳み込み(overlap-save)。IR の頭は短い分割(512)で遅れを小さく保ち、後ろほど
//! 長い分割(2048・8192)で受け持って計算を減らす([`BLOCKS`])。入力はモノラル(左右の平均)、出力はステレオ
//! (IR の左右)。左右の結果は実数なので、左 + j·右 を 1 回の逆変換でまとめて求める。
//! 遅れは 1 分割([`PART`] = 512 サンプル、48kHz で約 10.7ms)で、原音も同じだけ遅らせて混ぜる
//! (エンジンの遅延補正に申告)。
//!
//! **長い分割の計算を散らす**: 分割 N の段は、入力が N たまってから 512 サンプルごとに 1 歩ずつ
//! (変換 → 掛け算を数回に分けて → 逆変換を 2 回に分けて)進める。IR の `2N − 2·512` より後ろだけを
//! 受け持つので、結果は使う直前に間に合う。さらに段ごとに、512 サンプルの中の違う位置で進める
//! (`Stage::at`)ので、オーディオの短いブロック 1 つに全段の計算が重ならない。
//!
//! 変換は長さ N の複素 FFT だけを使う: 実数 2N 点の入力は偶数番・奇数番を実部・虚部に詰めて N 点で、
//! 逆変換は後ろ半分(overlap-save で使う方)だけを、偶数番のビン・奇数番のビンの N 点 2 回で求める。
//! スペクトルは実部と虚部を別々の続いた配列に置き、後ろ半分のビンは逆順にしておくので、掛け算の
//! 内側のループはどれも前から順に読むだけになる。
//!
//! 無音の分割は印を付けて変換も掛け算も省く。IR のスペクトルは [`ConvEngine::fresh`] で作る別の本体
//! (書き出し用など)と、FFT の計画は全体で共有する。
//!
//! バッファ・FFT の計画・IR のスペクトルはすべて [`ConvEngine::new`] で(オーディオスレッドの外で)用意する。
//! 状態はオーディオスレッドだけが書き換える前提で `UnsafeCell` に持ち、`busy` の旗で同時に 2 か所から
//! 触られないことを保証する(万一重なったら、その回は原音を返す)。

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// いちばん短い分割の長さ(サンプル)。遅れもこの長さ
pub const PART: usize = 512;
/// IR の長さの上限(秒)
pub const MAX_IR_SECS: f32 = 8.0;

/// 段ごとの分割の長さ。前の段の 4 倍ずつ
const BLOCKS: [usize; 3] = [PART, 4 * PART, 16 * PART];
/// 段ごとの、1 歩を進める位置(512 サンプルの中)。1 段目は 512 サンプルたまったその場で全部求める
const STEP_AT: [usize; 3] = [PART, PART / 4, PART / 2];

/// 分割 `n` の段が受け持つ IR の始まり(計算を `n / PART` 回に散らしても間に合う、いちばん前)
const fn stage_offset(n: usize) -> usize {
    2 * n - 2 * PART
}

/// 分割 N の段の、変わらない表(FFT の計画とひねり係数)
struct Tables {
    n: usize,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    /// e^(−jπk/N)(k = 0..N)
    twiddle: Vec<Complex<f32>>,
    scratch: usize,
}

/// 段の表(最初に使うときに作って、全体で共有する。[`ConvEngine::new`] の中だけで作られる)
fn tables(stage: usize) -> &'static Tables {
    static TABLES: [OnceLock<Tables>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    TABLES[stage].get_or_init(|| {
        let n = BLOCKS[stage];
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n);
        let ifft = planner.plan_fft_inverse(n);
        let scratch = fft
            .get_inplace_scratch_len()
            .max(ifft.get_inplace_scratch_len());
        let twiddle = (0..n)
            .map(|k| {
                let a = -std::f64::consts::PI * k as f64 / n as f64;
                Complex::new(a.cos() as f32, a.sin() as f32)
            })
            .collect();
        Tables {
            n,
            fft,
            ifft,
            twiddle,
            scratch,
        }
    })
}

/// 1 段が受け持つ IR のスペクトル(左 + j·右。逆変換の 1/(2N) も掛けてある)
struct StageIr {
    tables: &'static Tables,
    /// 分割の数
    parts: usize,
    /// 分割ごとに 4·N 個: ビン 0..N の実部・虚部、続けてビン 2N−k(k = 0..N、逆順)の実部・虚部。
    /// k = 0 の逆順の所は使わない(0)
    bins: Vec<f32>,
    /// 分割ごとのナイキスト(ビン N)
    nyquist: Vec<Complex<f32>>,
}

/// IR のスペクトル(変わらないので本体の間で共有する)
struct IrSpectrum {
    /// IR の長さ(サンプル)
    len: usize,
    stages: Vec<StageIr>,
}

impl IrSpectrum {
    /// 左右の IR(同じ長さ)から作る(オーディオスレッドの外で)
    fn new(l: &[f32], r: &[f32]) -> Self {
        let len = l.len();
        let mut stages = Vec::new();
        for (i, &n) in BLOCKS.iter().enumerate() {
            let from = stage_offset(n);
            // 次の段が受け持つ所まで。最後の段は終わりまで
            let to = BLOCKS.get(i + 1).map_or(len, |&m| stage_offset(m).min(len));
            if from >= to && i > 0 {
                break;
            }
            let parts = (to - from).div_ceil(n).max(1);
            let fft = FftPlanner::<f32>::new().plan_fft_forward(2 * n);
            let mut buf = vec![Complex::new(0.0f32, 0.0); 2 * n];
            let mut bins = Vec::with_capacity(parts * 4 * n);
            let mut nyquist = Vec::with_capacity(parts);
            let norm = 1.0 / (2 * n) as f32;
            for p in 0..parts {
                buf.fill(Complex::new(0.0, 0.0));
                let start = from + p * n;
                let end = (start + n).min(to);
                for ((b, x), y) in buf.iter_mut().zip(&l[start..end]).zip(&r[start..end]) {
                    *b = Complex::new(x * norm, y * norm);
                }
                fft.process(&mut buf);
                bins.extend(buf[..n].iter().map(|c| c.re));
                bins.extend(buf[..n].iter().map(|c| c.im));
                bins.push(0.0);
                bins.extend(buf[n + 1..].iter().rev().map(|c| c.re));
                bins.push(0.0);
                bins.extend(buf[n + 1..].iter().rev().map(|c| c.im));
                nyquist.push(buf[n]);
            }
            stages.push(StageIr {
                tables: tables(i),
                parts,
                bins,
                nyquist,
            });
        }
        IrSpectrum { len, stages }
    }
}

/// 1 段の状態(大きさは作るときに決まり、以後は確保しない)
struct Stage {
    /// 1 歩を進める位置(512 サンプルの中)
    at: usize,
    /// 入力の直近 2 分割(N ずつ交互に書く)と、次に書く位置(0..2N、512 刻み)
    hist: Vec<f32>,
    write: usize,
    /// 過去の入力のスペクトルの前半(輪。1 つにつきビン 0..N の実部・虚部。新しいものが `head`)と、ナイキスト(実数)
    fdl: Vec<f32>,
    fdl_nyquist: Vec<f32>,
    /// その分割が無音だった(スペクトルは 0 とみなし、中身は見ない)
    silent: Vec<bool>,
    head: usize,
    /// 次に進める歩([`Stage::steps`] なら、この分割の計算は終わっている)
    step: usize,
    /// 足し合わせ中のスペクトル(`StageIr::bins` の 1 分割と同じ並び)とナイキスト
    acc: Vec<f32>,
    acc_nyquist: Complex<f32>,
    /// `acc` に何か足した(足していなければ出力は無音)
    active: bool,
    /// 作業用: 入力の変換 / 偶数番のビンの逆変換・奇数番のビンの逆変換
    work: Vec<Complex<f32>>,
    odd: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// 出力(左右、N ずつ)と、次に出す位置
    out: [Vec<f32>; 2],
    out_silent: bool,
    read: usize,
}

impl Stage {
    fn new(ir: &StageIr, at: usize) -> Self {
        let n = ir.tables.n;
        let zero = Complex::new(0.0, 0.0);
        let mut s = Stage {
            at,
            hist: vec![0.0; 2 * n],
            write: 0,
            fdl: vec![0.0; ir.parts * 2 * n],
            fdl_nyquist: vec![0.0; ir.parts],
            silent: vec![true; ir.parts],
            head: 0,
            step: 0,
            acc: vec![0.0; 4 * n],
            acc_nyquist: zero,
            active: false,
            work: vec![zero; n],
            odd: vec![zero; n],
            scratch: vec![zero; ir.tables.scratch],
            out: [vec![0.0; n], vec![0.0; n]],
            out_silent: true,
            read: 0,
        };
        s.clear(n);
        s
    }

    /// 初めの状態に戻す(アロケーションなし。スペクトルは無音の印だけで済ませ、中身には触れない)
    fn clear(&mut self, n: usize) {
        self.hist.fill(0.0);
        self.write = 0;
        self.silent.fill(true);
        self.head = 0;
        self.step = Self::steps(n);
        self.active = false;
        self.out_silent = true;
        self.read = 0;
    }

    /// 分割 `n` の計算を何歩に分けるか。1 段目は 1 歩で全部、ほかは出力の 1 つ前の区切りまでに終える
    fn steps(n: usize) -> usize {
        (n / PART).saturating_sub(1).max(1)
    }

    /// 512 サンプルたまった: 入力を取り込み、この後の 512 サンプルの分の出力を `out` に足す
    fn exchange(&mut self, ir: &StageIr, input: &[f32], out: &mut [Vec<f32>; 2]) {
        let n = ir.tables.n;
        self.hist[self.write..self.write + PART].copy_from_slice(input);
        self.write = (self.write + PART) % (2 * n);
        if self.write % n == 0 {
            // N たまった: 計算を始める
            self.step = 0;
        }
        if self.at == PART {
            self.advance(ir);
        }
        if (self.write + PART) % n == 0 || n == PART {
            // 前の区切りまでに求め終えた出力の頭へ
            self.read = 0;
        }
        if !self.out_silent {
            for (o, w) in out.iter_mut().zip(&self.out) {
                for (o, w) in o.iter_mut().zip(&w[self.read..self.read + PART]) {
                    *o += w;
                }
            }
        }
        self.read = (self.read + PART) % n;
    }

    /// 計算を 1 歩進める
    fn advance(&mut self, ir: &StageIr) {
        let n = ir.tables.n;
        let steps = Self::steps(n);
        if self.step >= steps {
            return;
        }
        // 最初の歩: 入力の変換。最後の 2 歩: 逆変換。間(ない段は最初の歩): 掛け算
        let k = self.step;
        self.step += 1;
        if k == 0 {
            self.forward(ir);
        }
        let macs = steps.saturating_sub(3).max(1);
        let first = usize::from(steps > 3);
        if (first..first + macs).contains(&k) {
            let m = k - first;
            self.multiply(ir, ir.parts * m / macs, ir.parts * (m + 1) / macs);
        }
        if k + 2 == steps || steps == 1 {
            self.inverse_even(ir.tables);
        }
        if k + 1 == steps {
            self.inverse_odd(ir.tables);
        }
    }

    /// 直近 2 分割の入力の変換(実数 2N 点を、N 点の複素 FFT で)
    fn forward(&mut self, ir: &StageIr) {
        let t = ir.tables;
        let n = t.n;
        self.head = (self.head + ir.parts - 1) % ir.parts;
        self.acc.fill(0.0);
        self.acc_nyquist = Complex::new(0.0, 0.0);
        self.active = false;
        // `write` から先が古い分割、手前が新しい分割
        let (a, b) = self.hist.split_at(n);
        let (old, new) = if self.write == 0 { (a, b) } else { (b, a) };
        let silent = old.iter().chain(new).all(|v| *v == 0.0);
        self.silent[self.head] = silent;
        if silent {
            return;
        }
        let (w_old, w_new) = self.work.split_at_mut(n / 2);
        for (w, x) in [(w_old, old), (w_new, new)] {
            for (w, x) in w.iter_mut().zip(x.chunks_exact(2)) {
                *w = Complex::new(x[0], x[1]);
            }
        }
        t.fft
            .process_with_scratch(&mut self.work, &mut self.scratch);
        // ほどく: 偶数番・奇数番の変換 E・O に分け、X[k] = E[k] + e^(−jπk/N)·O[k]
        let (re, im) = self.fdl[self.head * 2 * n..][..2 * n].split_at_mut(n);
        let z0 = self.work[0];
        re[0] = z0.re + z0.im;
        im[0] = 0.0;
        self.fdl_nyquist[self.head] = z0.re - z0.im;
        for (k, (re, im)) in re.iter_mut().zip(im).enumerate().skip(1) {
            let (z, c) = (self.work[k], self.work[n - k].conj());
            let e = (z + c) * 0.5;
            let d = (z - c) * 0.5;
            // O = d / j
            let x = e + t.twiddle[k] * Complex::new(d.im, -d.re);
            *re = x.re;
            *im = x.im;
        }
    }

    /// Σ 過去の入力 × IR の分割(`from..to` 番の分割の分)
    fn multiply(&mut self, ir: &StageIr, from: usize, to: usize) {
        let n = ir.tables.n;
        for p in from..to {
            let slot = (self.head + p) % ir.parts;
            if self.silent[slot] {
                continue;
            }
            self.active = true;
            let (xr, xi) = self.fdl[slot * 2 * n..][..2 * n].split_at(n);
            // 後ろ半分のビンの入力は、前半の共役(X[2N − k] = conj(X[k]))
            for ((acc, h), conj) in self
                .acc
                .chunks_exact_mut(2 * n)
                .zip(ir.bins[p * 4 * n..][..4 * n].chunks_exact(2 * n))
                .zip([false, true])
            {
                let (ar, ai) = acc.split_at_mut(n);
                let (hr, hi) = h.split_at(n);
                multiply_add(ar, ai, xr, xi, hr, hi, conj);
            }
            self.acc_nyquist += ir.nyquist[p] * self.fdl_nyquist[slot];
        }
    }

    /// 足し合わせたスペクトルの偶数番のビンの逆変換
    fn inverse_even(&mut self, t: &Tables) {
        if !self.active {
            return;
        }
        let n = t.n;
        let acc = &self.acc;
        for (m, w) in self.work.iter_mut().enumerate() {
            let k = 2 * m;
            *w = match k.cmp(&n) {
                std::cmp::Ordering::Less => Complex::new(acc[k], acc[n + k]),
                std::cmp::Ordering::Equal => self.acc_nyquist,
                std::cmp::Ordering::Greater => {
                    Complex::new(acc[2 * n + (2 * n - k)], acc[3 * n + (2 * n - k)])
                }
            };
        }
        t.ifft
            .process_with_scratch(&mut self.work, &mut self.scratch);
    }

    /// 奇数番のビンの逆変換と、出力(2N 点の後ろ半分 = 偶数番の分 − e^(jπi/N) × 奇数番の分)
    fn inverse_odd(&mut self, t: &Tables) {
        self.out_silent = !self.active;
        if !self.active {
            return;
        }
        let n = t.n;
        let acc = &self.acc;
        for (m, w) in self.odd.iter_mut().enumerate() {
            let k = 2 * m + 1;
            *w = if k < n {
                Complex::new(acc[k], acc[n + k])
            } else {
                Complex::new(acc[2 * n + (2 * n - k)], acc[3 * n + (2 * n - k)])
            };
        }
        t.ifft
            .process_with_scratch(&mut self.odd, &mut self.scratch);
        let [out_l, out_r] = &mut self.out;
        for ((((l, r), e), o), w) in out_l
            .iter_mut()
            .zip(out_r)
            .zip(&self.work)
            .zip(&self.odd)
            .zip(&t.twiddle)
        {
            let v = e - o * w.conj();
            *l = v.re;
            *r = v.im;
        }
    }
}

/// 足し込み `a += x·h`(`conj` なら `a += conj(x)·h`)。どれも実部と虚部を分けた同じ長さの配列。
/// 1 本ずつ引数で受けることで、書く先と読む先が重ならないことがコンパイラに伝わり、まとめて計算される
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn multiply_add(
    ar: &mut [f32],
    ai: &mut [f32],
    xr: &[f32],
    xi: &[f32],
    hr: &[f32],
    hi: &[f32],
    conj: bool,
) {
    let n = ar.len();
    let (ai, xr, xi, hr, hi) = (&mut ai[..n], &xr[..n], &xi[..n], &hr[..n], &hi[..n]);
    if conj {
        for k in 0..n {
            ar[k] += xr[k] * hr[k] + xi[k] * hi[k];
            ai[k] += xr[k] * hi[k] - xi[k] * hr[k];
        }
    } else {
        for k in 0..n {
            ar[k] += xr[k] * hr[k] - xi[k] * hi[k];
            ai[k] += xr[k] * hi[k] + xi[k] * hr[k];
        }
    }
}

struct Inner {
    /// 入力をためる(この 512 サンプルの分)
    in_buf: Vec<f32>,
    /// 出力(次の 512 サンプルの間に 1 つずつ出す)と原音の遅れ
    out: [Vec<f32>; 2],
    dry_l: Vec<f32>,
    dry_r: Vec<f32>,
    pos: usize,
    stages: Vec<Stage>,
}

pub struct ConvEngine {
    ir: Arc<IrSpectrum>,
    inner: UnsafeCell<Inner>,
    busy: AtomicBool,
}

// SAFETY: `inner` を書き換えるのは `process_block` と `clear` だけで、`busy` の旗で同時に 1 か所しか入れない
unsafe impl Sync for ConvEngine {}

impl std::fmt::Debug for ConvEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ConvEngine(IR {} サンプル)", self.ir.len)
    }
}

/// 4 点補間でサンプルレートを変える(IR 用。オーディオスレッドの外で)
fn resample(x: &[f32], from: f32, to: f32) -> Vec<f32> {
    // 読めないサンプルレート(0・負・NaN)の WAV は変換しない(長さが usize::MAX になり、確保で落ちていた)
    if (from - to).abs() < 0.5
        || x.len() < 2
        || !(from > 0.0 && to > 0.0 && from.is_finite() && to.is_finite())
    {
        return x.to_vec();
    }
    let step = from as f64 / to as f64;
    let n = ((x.len() - 1) as f64 / step) as usize;
    (0..n)
        .map(|k| {
            let p = k as f64 * step;
            let i = p as usize;
            crate::sampler::hermite(x, i, (p - i as f64) as f32)
        })
        .collect()
}

impl ConvEngine {
    /// IR(左右、`ir_sr` のサンプルレート)から作る。`length`(0.05〜1)で IR の後ろを短くする
    /// (終わりはなめらかに消す)。IR の後ろの無音(-80dB)は切る
    pub fn new(ir_l: &[f32], ir_r: &[f32], ir_sr: f32, sr: f32, length: f32) -> Self {
        let mut l = resample(ir_l, ir_sr, sr);
        let mut r = resample(ir_r, ir_sr, sr);
        // 空の IR(長さ 0 の WAV)は、素通しの 1 点にする(後ろを消す所で範囲外になっていた)
        if l.is_empty() || r.is_empty() {
            l = vec![1.0];
            r = vec![1.0];
        }
        let n = l.len().min(r.len());
        l.truncate(n);
        r.truncate(n);
        // 後ろの無音を切る
        let peak = l
            .iter()
            .chain(&r)
            .fold(0.0f32, |m, v| m.max(v.abs()))
            .max(1e-9);
        let last = (0..n)
            .rev()
            .find(|&i| l[i].abs().max(r[i].abs()) > peak * 1e-4)
            .map_or(1, |i| i + 1);
        let max = (MAX_IR_SECS * sr) as usize;
        let keep = ((last as f32 * length.clamp(0.05, 1.0)) as usize).clamp(1, max.max(1));
        l.truncate(keep);
        r.truncate(keep);
        // 短くしたときは最後の 20% をなめらかに消す
        if length < 1.0 {
            let fade = (keep / 5).max(1);
            for i in 0..fade {
                let g = 1.0 - i as f32 / fade as f32;
                l[keep - fade + i] *= g;
                r[keep - fade + i] *= g;
            }
        }
        // 大きさをそろえる: 左右のエネルギーの平均が 1 になるよう(IR ごとの音量のばらつきを消す)
        let energy = (l.iter().chain(&r).map(|v| v * v).sum::<f32>() / 2.0)
            .sqrt()
            .max(1e-9);
        l.iter_mut().chain(r.iter_mut()).for_each(|v| *v /= energy);

        ConvEngine::with_spectrum(Arc::new(IrSpectrum::new(&l, &r)))
    }

    /// 同じ IR の、状態がまっさらな別の本体(IR のスペクトルは共有する。書き出しなど、
    /// 再生と同時に回すレンダラ用)
    pub fn fresh(&self) -> ConvEngine {
        ConvEngine::with_spectrum(self.ir.clone())
    }

    fn with_spectrum(ir: Arc<IrSpectrum>) -> ConvEngine {
        let stages = ir
            .stages
            .iter()
            .zip(STEP_AT)
            .map(|(s, at)| Stage::new(s, at))
            .collect();
        ConvEngine {
            ir,
            inner: UnsafeCell::new(Inner {
                in_buf: vec![0.0; PART],
                out: [vec![0.0; PART], vec![0.0; PART]],
                dry_l: vec![0.0; PART],
                dry_r: vec![0.0; PART],
                pos: 0,
                stages,
            }),
            busy: AtomicBool::new(false),
        }
    }

    /// 遅れ(サンプル)
    pub fn latency(&self) -> u32 {
        PART as u32
    }

    /// 鳴り残り(ためた入力・過去のスペクトル・出力)を消す(アロケーションなし)。処理中なら何もしない
    pub fn clear(&self) {
        if self.busy.swap(true, Ordering::Acquire) {
            return;
        }
        // SAFETY: busy の旗で、ここに入っているのは 1 か所だけ
        let s = unsafe { &mut *self.inner.get() };
        s.in_buf.fill(0.0);
        s.dry_l.fill(0.0);
        s.dry_r.fill(0.0);
        for o in &mut s.out {
            o.fill(0.0);
        }
        for (st, ir) in s.stages.iter_mut().zip(&self.ir.stages) {
            st.clear(ir.tables.n);
        }
        s.pos = 0;
        self.busy.store(false, Ordering::Release);
    }

    /// ブロックを処理する(オーディオスレッド。アロケーションなし)。`mix` はウェットの割合、`wet` はウェットの音量
    pub fn process_block(&self, l: &mut [f32], r: &mut [f32], mix: f32, wet: f32) {
        if self.busy.swap(true, Ordering::Acquire) {
            return;
        }
        // SAFETY: busy の旗で、ここに入っているのは 1 か所だけ
        let s = unsafe { &mut *self.inner.get() };
        let n = l.len().min(r.len());
        let (mut l, mut r) = (&mut l[..n], &mut r[..n]);
        while !l.is_empty() {
            // 次に何かする位置(段の計算を進める所か、512 サンプルの終わり)まで
            let next = s
                .stages
                .iter()
                .map(|st| st.at)
                .filter(|at| *at > s.pos)
                .fold(PART, usize::min);
            let len = l.len().min(next - s.pos);
            let (now_l, rest_l) = std::mem::take(&mut l).split_at_mut(len);
            let (now_r, rest_r) = std::mem::take(&mut r).split_at_mut(len);
            (l, r) = (rest_l, rest_r);
            let span = s.pos..s.pos + len;
            for ((x, y), v) in now_l.iter().zip(&*now_r).zip(&mut s.in_buf[span.clone()]) {
                *v = 0.5 * (x + y);
            }
            for ((x, dry), w) in [(now_l, &mut s.dry_l), (now_r, &mut s.dry_r)]
                .into_iter()
                .zip(&s.out)
            {
                // 出力と原音(どちらも 1 分割遅れ)
                for ((x, d), w) in x
                    .iter_mut()
                    .zip(&mut dry[span.clone()])
                    .zip(&w[span.clone()])
                {
                    let y = *d * (1.0 - mix) + w * wet * mix;
                    *d = *x;
                    *x = y;
                }
            }
            s.pos += len;
            if s.pos < PART {
                for (st, ir) in s.stages.iter_mut().zip(&self.ir.stages) {
                    if st.at == s.pos {
                        st.advance(ir);
                    }
                }
                continue;
            }
            s.pos = 0;
            for o in &mut s.out {
                o.fill(0.0);
            }
            for (st, ir) in s.stages.iter_mut().zip(&self.ir.stages) {
                st.exchange(ir, &s.in_buf, &mut s.out);
            }
        }
        self.busy.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_broken_ir_does_not_panic() {
        // 長さ 0 の IR、サンプルレート 0・NaN の IR でも作れる(範囲外・巨大な確保で落ちていた)
        for (l, sr_ir) in [
            (vec![], 48_000.0),
            (vec![0.5; 100], 0.0),
            (vec![0.5; 100], f32::NAN),
            (vec![0.5], 44_100.0),
        ] {
            for len in [0.05, 0.5, 1.0] {
                let _ = ConvEngine::new(&l, &l, sr_ir, 48_000.0, len);
            }
        }
    }

    /// 畳み込みの答え(時間領域でそのまま)
    fn direct(x: &[f32], h: &[f32]) -> Vec<f32> {
        (0..x.len())
            .map(|n| {
                (0..h.len().min(n + 1))
                    .map(|k| h[k] * x[n - k])
                    .sum::<f32>()
            })
            .collect()
    }

    #[test]
    fn matches_direct_convolution_with_one_block_delay() {
        // 左右で違う短い IR。ウェットだけ(mix 1)
        let ir_l: Vec<f32> = (0..1500)
            .map(|i| (-(i as f32) / 300.0).exp() * if i % 7 == 0 { 1.0 } else { -0.3 })
            .collect();
        let ir_r: Vec<f32> = (0..1500)
            .map(|i| (-(i as f32) / 200.0).exp() * if i % 5 == 0 { 0.8 } else { 0.2 })
            .collect();
        let eng = ConvEngine::new(&ir_l, &ir_r, 48_000.0, 48_000.0, 1.0);
        // 大きさをそろえた後の IR で答えを作る
        let energy = ((ir_l.iter().chain(&ir_r).map(|v| v * v).sum::<f32>()) / 2.0).sqrt();
        let (hl, hr): (Vec<f32>, Vec<f32>) = (
            ir_l.iter().map(|v| v / energy).collect(),
            ir_r.iter().map(|v| v / energy).collect(),
        );
        let x: Vec<f32> = (0..6000)
            .map(|i| ((i * 7919) % 1000) as f32 / 1000.0 - 0.5)
            .collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        // エンジンのブロックの長さと分割の長さはそろっていなくてよい
        for (a, b) in l.chunks_mut(300).zip(r.chunks_mut(300)) {
            eng.process_block(a, b, 1.0, 1.0);
        }
        let (want_l, want_r) = (direct(&x, &hl), direct(&x, &hr));
        for n in PART..6000 {
            assert!(
                (l[n] - want_l[n - PART]).abs() < 1e-3,
                "左 {n}: {} / {}",
                l[n],
                want_l[n - PART]
            );
            assert!((r[n] - want_r[n - PART]).abs() < 1e-3, "右 {n}");
        }
    }

    /// 周期の無い雑音(-1〜1)
    fn noise(seed: u64, n: usize) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((s >> 33) as f64 / (1u64 << 30) as f64 - 1.0) as f32
            })
            .collect()
    }

    /// 畳み込みの答え(全体を 1 回の倍精度の FFT で)
    fn reference(x: &[f32], h: &[f32]) -> Vec<f32> {
        let size = (x.len() + h.len()).next_power_of_two();
        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(size);
        let ifft = planner.plan_fft_inverse(size);
        let spectrum = |v: &[f32]| {
            let mut b = vec![Complex::new(0.0f64, 0.0); size];
            for (b, v) in b.iter_mut().zip(v) {
                b.re = *v as f64;
            }
            fft.process(&mut b);
            b
        };
        let mut y = spectrum(x);
        for (a, b) in y.iter_mut().zip(spectrum(h)) {
            *a *= b;
        }
        ifft.process(&mut y);
        y[..x.len()]
            .iter()
            .map(|c| (c.re / size as f64) as f32)
            .collect()
    }

    /// 長さをいろいろに変えながら通す
    fn run(eng: &ConvEngine, x: &[f32], y: &[f32], mix: f32) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (x.to_vec(), y.to_vec());
        let (mut a, mut b) = (&mut l[..], &mut r[..]);
        for len in [128usize, 37, 512, 1, 4096, 300, 1024].iter().cycle() {
            let len = a.len().min(*len);
            let (a1, a2) = a.split_at_mut(len);
            let (b1, b2) = b.split_at_mut(len);
            eng.process_block(a1, b1, mix, 1.0);
            (a, b) = (a2, b2);
            if a.is_empty() {
                break;
            }
        }
        (l, r)
    }

    #[test]
    fn matches_the_reference_for_every_ir_length() {
        // 段の境目(3072・15360)の前後、1・3・6・8 秒(48kHz)
        for len in [
            1, 300, 511, 512, 513, 3072, 3073, 15_360, 15_361, 48_000, 144_000, 288_001, 384_000,
        ] {
            // 減衰しない雑音の IR(後ろの段の間違いも同じ大きさで出る)
            let (mut hl, mut hr) = (noise(1, len), noise(2, len));
            hl[len - 1] = 1.0;
            let eng = ConvEngine::new(&hl, &hr, 48_000.0, 48_000.0, 1.0);
            assert_eq!(eng.ir.len, len);
            assert_eq!(eng.latency(), PART as u32);
            let energy = (hl.iter().chain(&hr).map(|v| v * v).sum::<f32>() / 2.0).sqrt();
            hl.iter_mut().chain(&mut hr).for_each(|v| *v /= energy);
            // 音 → IR より長い無音 → 音(無音の分割を飛ばしても、鳴り残りと次の音が正しい)
            let mut x = noise(3, 40_000);
            x.extend(vec![0.0; len + 40_000]);
            x.extend(noise(4, 20_000));
            let mono: Vec<f32> = x.iter().map(|v| v * 0.5).collect();
            let (l, r) = run(&eng, &x, &vec![0.0; x.len()], 1.0);
            for (got, h) in [(&l, &hl), (&r, &hr)] {
                assert!(got[..PART].iter().all(|v| *v == 0.0));
                let want = reference(&mono, h);
                let worst = got[PART..]
                    .iter()
                    .zip(&want)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0f32, f32::max);
                assert!(worst < 1e-5, "IR {len}: {worst}");
            }
        }
    }

    #[test]
    fn clear_leaves_nothing_behind_at_any_phase() {
        let h = noise(5, 60_000);
        let eng = ConvEngine::new(&h, &h, 48_000.0, 48_000.0, 1.0);
        let x = noise(6, 50_000);
        let want = run(&eng.fresh(), &x, &x, 0.7);
        // 長い分割の計算の途中・区切りちょうど、など
        for stop in [100, 512, 3000, 8192, 8192 + 256, 20_000, 24_576, 31_111] {
            let y = noise(stop as u64, stop);
            run(&eng, &y, &y, 1.0);
            eng.clear();
            assert!(run(&eng, &x, &x, 0.7) == want, "{stop} で止めた後");
            eng.clear();
            let silent = vec![0.0; 70_000];
            let (l, r) = run(&eng, &silent, &silent, 1.0);
            assert!(l.iter().chain(&r).all(|v| *v == 0.0), "{stop}");
        }
    }

    #[test]
    fn fresh_engine_shares_the_ir_and_starts_silent() {
        let ir: Vec<f32> = (0..3000).map(|i| (-(i as f32) / 500.0).exp()).collect();
        let eng = ConvEngine::new(&ir, &ir, 48_000.0, 48_000.0, 1.0);
        let x: Vec<f32> = (0..4000)
            .map(|i| ((i * 37) % 11) as f32 / 11.0 - 0.5)
            .collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        eng.process_block(&mut l, &mut r, 1.0, 1.0);
        // 途中まで回した本体から作っても、状態は引き継がず、同じ入力に同じ出力を返す
        let other = eng.fresh();
        assert!(Arc::ptr_eq(&eng.ir, &other.ir));
        let (mut l2, mut r2) = (x.clone(), x.clone());
        other.process_block(&mut l2, &mut r2, 1.0, 1.0);
        assert_eq!(l, l2);
        assert_eq!(r, r2);
    }

    #[test]
    fn dry_is_delayed_and_length_shortens_the_tail() {
        let ir: Vec<f32> = (0..48_000)
            .map(|i| (-(i as f32) / 8000.0).exp() * ((i * 31) % 17) as f32 / 17.0)
            .collect();
        let eng = ConvEngine::new(&ir, &ir, 48_000.0, 48_000.0, 1.0);
        let mut l: Vec<f32> = (0..2048).map(|i| if i == 10 { 1.0 } else { 0.0 }).collect();
        let mut r = l.clone();
        eng.process_block(&mut l, &mut r, 0.0, 1.0);
        assert_eq!(l[10 + PART], 1.0, "原音は 1 分割遅れる");
        let short = ConvEngine::new(&ir, &ir, 48_000.0, 48_000.0, 0.25);
        assert!(short.ir.len < eng.ir.len / 3);
    }
}
