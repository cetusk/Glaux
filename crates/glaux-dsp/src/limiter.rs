//! 先読み(ルックアヘッド)の True Peak リミッタ。
//!
//! 入力を 4 倍にオーバーサンプリングした補間点も含めて山を測り(サンプルの間の山も見落とさない)、
//! 必要な減衰を「先読みの幅の最小値 → 同じ幅の移動平均」で滑らかにしてから、同じだけ遅らせた音に掛ける。
//! 移動平均が山に届く前に下がりきるので、上限(ceiling)を超える前に音量が下がり、歪み(クリップ)が出ない。
//! 戻りはリリースの時定数でゆっくり。
//!
//! 遅れ = 補間の片側の幅(6)+ 先読みの幅 − 1 サンプル(48kHz で約 1.1ms)。エンジンの遅延補正に申告する。
//! 状態は固定長の配列だけ(192kHz まで)。アロケーションなし。
//!
//! 先読みの幅の最小値は「単調な待ち行列」(後から来た小さい値に負けた古い値を捨てていく)で、1 サンプルあたり
//! ならして定数回の比較で求める。補間は、履歴を 2 つ続きに書いて折り返しなしで読み、位相ごとの足し算を並べて
//! 進める(足す順は位相ごとに変わらないので、結果はビット単位で素直な計算と同じ)。

/// 補間の片側の幅(元のサンプル数)。1 位相あたり 2 × HALF タップ
pub const TP_HALF: usize = 6;
/// オーバーサンプリングの倍率
pub const TP_OS: usize = 4;

/// True Peak の補間係数(窓付き sinc、Kaiser β=7、ITU-R BS.1770 附属書 2 と同じ 4 倍)。
/// 位相 p(1..4)の係数を x[n - HALF + 1 ..= n + HALF] に掛けると x(n + p/4) になる。
/// 最初の 1 回だけ計算して共有する
pub fn true_peak_kernel() -> &'static TruePeakKernel {
    static KERNEL: std::sync::OnceLock<TruePeakKernel> = std::sync::OnceLock::new();
    KERNEL.get_or_init(build_true_peak_kernel)
}

/// 補間係数の表(位相ごと)
pub type TruePeakKernel = [[f32; 2 * TP_HALF]; TP_OS - 1];

fn build_true_peak_kernel() -> TruePeakKernel {
    const BETA: f64 = 7.0;
    fn bessel_i0(x: f64) -> f64 {
        let mut sum = 1.0;
        let mut term = 1.0;
        for k in 1..30 {
            term *= (x / (2.0 * k as f64)).powi(2);
            sum += term;
        }
        sum
    }
    let mut out = [[0.0f32; 2 * TP_HALF]; TP_OS - 1];
    for (pi, phase) in out.iter_mut().enumerate() {
        let frac = (pi + 1) as f64 / TP_OS as f64;
        let mut taps = [0.0f64; 2 * TP_HALF];
        for (k, t) in taps.iter_mut().enumerate() {
            let u = (k as f64 - (TP_HALF as f64 - 1.0)) - frac;
            let sinc = if u.abs() < 1e-12 {
                1.0
            } else {
                (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u)
            };
            let r = u / TP_HALF as f64;
            let w = if r.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(BETA * (1.0 - r * r).sqrt()) / bessel_i0(BETA)
            };
            *t = sinc * w;
        }
        // 直流の利得を 1 に
        let sum: f64 = taps.iter().sum();
        for (d, s) in phase.iter_mut().zip(taps) {
            *d = (s / sum) as f32;
        }
    }
    out
}

/// 補間 1 回のタップ数
const TAPS: usize = 2 * TP_HALF;

/// [`true_peak_kernel`] を「タップごとに位相を並べた」形にしたもの(4 つ目は埋め草の 0)。
/// 位相 3 つの足し算を 1 度に進めるため
fn interleaved_kernel() -> &'static [[f32; TP_OS]; TAPS] {
    static KERNEL: std::sync::OnceLock<[[f32; TP_OS]; TAPS]> = std::sync::OnceLock::new();
    KERNEL.get_or_init(|| {
        let mut out = [[0.0; TP_OS]; TAPS];
        for (p, phase) in true_peak_kernel().iter().enumerate() {
            for (tap, coef) in out.iter_mut().zip(phase) {
                tap[p] = *coef;
            }
        }
        out
    })
}

/// 先読みの幅の上限(192kHz で 1ms)。待ち行列の輪の長さも兼ねるので 2 のべき乗
const MAX_WINDOW: usize = 256;
/// 音を遅らせる輪の長さ(先読み + 補間の幅より長く)
const DELAY_CAP: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterParams {
    /// 入力のゲイン(リニア)。上げると上限に張り付いて音圧が上がる
    pub input: f32,
    /// 上限(リニア、True Peak)
    pub ceiling: f32,
    /// 戻りの 1 サンプルあたりの割合
    pub release: f32,
    /// 先読みの幅(サンプル)
    pub window: usize,
    pub input_db: f32,
    pub ceiling_db: f32,
    pub release_ms: f32,
    pub sample_rate: f32,
}

impl LimiterParams {
    pub fn new(input_db: f32, ceiling_db: f32, release_ms: f32, sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let input_db = input_db.clamp(0.0, 24.0);
        let ceiling_db = ceiling_db.clamp(-12.0, 0.0);
        let release_ms = release_ms.clamp(5.0, 2000.0);
        LimiterParams {
            input: 10.0_f32.powf(input_db / 20.0),
            ceiling: 10.0_f32.powf(ceiling_db / 20.0),
            release: 1.0 - (-1.0 / (release_ms * 0.001 * sr)).exp(),
            window: ((0.001 * sr) as usize).clamp(4, MAX_WINDOW),
            input_db,
            ceiling_db,
            release_ms,
            sample_rate: sr,
        }
    }

    /// 遅れ(サンプル)
    pub fn latency(&self) -> u32 {
        (TP_HALF + self.window - 1) as u32
    }
}

/// 直近 `w` 個の最小値を、1 回あたりならして定数回の比較で求める待ち行列。
/// 中の値は古い順に小さい → 大きい(先頭が最小)。長さは `w`(`MAX_WINDOW` 以下)を超えない
#[derive(Clone, Debug)]
struct SlidingMin {
    /// (値, 何番目に入れたか)の輪
    ring: [(f32, u32); MAX_WINDOW],
    /// 先頭の位置と個数(位置は輪の長さで折り返す)
    head: usize,
    len: usize,
    /// 次に入れるものの番号(一周しても差は正しい)
    now: u32,
}

impl SlidingMin {
    const MASK: usize = MAX_WINDOW - 1;

    fn new() -> Self {
        SlidingMin {
            ring: [(1.0, 0); MAX_WINDOW],
            head: 0,
            len: 0,
            now: 0,
        }
    }

    /// `v` を入れて、直近 `w` 個(入れた数が足りなければ、入れた分だけ)の最小値を返す
    #[inline]
    fn push(&mut self, v: f32, w: usize) -> f32 {
        // 幅から外れた先頭を捨てる(1 回に 1 つしか増えないので、外れるのも高々 1 つ)
        if self.len > 0 && self.now.wrapping_sub(self.ring[self.head & Self::MASK].1) >= w as u32 {
            self.head = (self.head + 1) & Self::MASK;
            self.len -= 1;
        }
        // 新しい値以上のものは、もう最小にならない
        while self.len > 0 && self.ring[(self.head + self.len - 1) & Self::MASK].0 >= v {
            self.len -= 1;
        }
        self.ring[(self.head + self.len) & Self::MASK] = (v, self.now);
        self.len += 1;
        self.now = self.now.wrapping_add(1);
        self.ring[self.head & Self::MASK].0
    }
}

#[derive(Clone, Debug)]
pub struct LimiterState {
    /// 共有の補間係数(状態を作るときに用意済み)
    kernel: &'static [[f32; TP_OS]; TAPS],
    /// 入力の履歴(補間用、左右)。同じ音を `TAPS` 離れた 2 か所に書き、どこからでも続けて読めるようにする
    hist: [[f32; 2 * TAPS]; 2],
    hist_pos: usize,
    /// 1 つ前のフレームの True Peak(サンプルとその次の間の山)
    prev_tp: f32,
    /// 遅らせる音(左右)
    delay: [[f32; DELAY_CAP]; 2],
    delay_pos: usize,
    /// 必要な減衰の、先読みの幅の最小値
    req: SlidingMin,
    /// 最小値の履歴(移動平均用)と、その和
    mins: [f32; MAX_WINDOW],
    mins_pos: usize,
    mins_sum: f64,
    /// いま掛けている減衰
    gain: f32,
    /// 窓の幅が変わったら履歴を入れ直す
    window: usize,
    /// ゲインリダクション(メーター用)
    gr: crate::effects::GrPeak,
}

impl Default for LimiterState {
    fn default() -> Self {
        LimiterState {
            kernel: interleaved_kernel(),
            hist: [[0.0; 2 * TAPS]; 2],
            hist_pos: 0,
            prev_tp: 0.0,
            delay: [[0.0; DELAY_CAP]; 2],
            delay_pos: 0,
            req: SlidingMin::new(),
            mins: [1.0; MAX_WINDOW],
            mins_pos: 0,
            mins_sum: 0.0,
            gain: 1.0,
            window: 0,
            gr: Default::default(),
        }
    }
}

/// 区間の処理で、途中の結果を置く長さ(サンプル。スタックに置く)
const CHUNK: usize = 64;
/// 補間を同時に進めるサンプル数
const LANES: usize = 8;
/// 履歴と区間を並べる長さ(最後の組の読み出しがはみ出さないよう 1 つ余分に)
const EXT: usize = TAPS + CHUNK + 1;

impl LimiterState {
    /// 前に読んでからの、いちばん大きいゲインリダクション(dB、0 以上)。読むと測り直す
    pub fn take_gain_reduction(&mut self) -> f32 {
        self.gr.take()
    }

    /// 先読みの幅が変わったら、減衰の履歴を入れ直す
    #[inline]
    fn set_window(&mut self, w: usize) {
        if self.window != w {
            self.window = w;
            self.req = SlidingMin::new();
            self.mins = [1.0; MAX_WINDOW];
            self.mins_sum = w as f64;
            self.mins_pos = 0;
        }
    }

    #[inline]
    pub fn process(&mut self, p: &LimiterParams, l: f32, r: f32) -> (f32, f32) {
        self.set_window(p.window);
        let x = [l * p.input, r * p.input];
        for (h, v) in self.hist.iter_mut().zip(x) {
            h[self.hist_pos] = v;
            h[self.hist_pos + TAPS] = v;
        }
        self.hist_pos += 1;
        if self.hist_pos == TAPS {
            self.hist_pos = 0;
        }
        // 直近 TAPS サンプル(古い順)の中の「中央」のサンプル m(HALF サンプル前)と、m と m+1 の間の補間点の山
        let mut tp = 0.0f32;
        let mut raise = |a: f32| {
            // NaN は無視する(比べて偽になる)
            if a > tp {
                tp = a;
            }
        };
        for h in &self.hist {
            let recent = &h[self.hist_pos..self.hist_pos + TAPS];
            raise(recent[TP_HALF - 1].abs());
            let mut acc = [0.0f32; TP_OS];
            for (coefs, v) in self.kernel.iter().zip(recent) {
                for (a, c) in acc.iter_mut().zip(coefs) {
                    *a += c * v;
                }
            }
            for a in &acc[..TP_OS - 1] {
                raise(a.abs());
            }
        }
        self.reduce(p, x, tp)
    }

    /// 区間をまとめて処理する([`Self::process`] を 1 サンプルずつ呼ぶのと同じ結果)。
    /// 補間は前のサンプルの結果を待たないので、時間の方向にまとめて計算する
    pub fn process_block(&mut self, p: &LimiterParams, l: &mut [f32], r: &mut [f32]) {
        self.set_window(p.window);
        for (l, r) in l.chunks_mut(CHUNK).zip(r.chunks_mut(CHUNK)) {
            let n = l.len();
            let mut tp = [0.0f32; CHUNK];
            // 直近 TAPS サンプルの履歴に、この区間の音を続けて並べる
            let mut ext = [[0.0f32; EXT]; 2];
            for ((ext, h), x) in ext.iter_mut().zip(&mut self.hist).zip([&*l, &*r]) {
                ext[..TAPS].copy_from_slice(&h[self.hist_pos..self.hist_pos + TAPS]);
                for (e, x) in ext[TAPS..].iter_mut().zip(x) {
                    *e = x * p.input;
                }
                raise_true_peaks(self.kernel, ext, &mut tp, n);
                let last = &ext[n..n + TAPS];
                h[..TAPS].copy_from_slice(last);
                h[TAPS..].copy_from_slice(last);
            }
            self.hist_pos = 0;
            for (i, (l, r)) in l.iter_mut().zip(r).enumerate() {
                let x = [ext[0][TAPS + i], ext[1][TAPS + i]];
                (*l, *r) = self.reduce(p, x, tp[i]);
            }
        }
    }

    /// 入力ゲインを掛けた今の音 `x` と、HALF サンプル前の True Peak `tp` から、減衰を掛けて遅らせた音を出す
    #[inline(always)]
    fn reduce(&mut self, p: &LimiterParams, x: [f32; 2], tp: f32) -> (f32, f32) {
        let w = p.window;
        // m の前後の区間の山で決める(m の前の区間は 1 つ前のフレームの値)
        let peak = tp.max(self.prev_tp);
        self.prev_tp = tp;
        let need = if peak > p.ceiling {
            p.ceiling / peak
        } else {
            1.0
        };
        // 先読みの幅の最小値(`need` は 1 以下なので、入れた数が幅に足りない間も 1 とみなしたのと同じ)
        let min = self.req.push(need, w);
        // その移動平均(山の手前から少しずつ下げる)
        let old = std::mem::replace(&mut self.mins[self.mins_pos], min);
        self.mins_pos += 1;
        if self.mins_pos >= w {
            self.mins_pos = 0;
        }
        self.mins_sum += min as f64 - old as f64;
        let smooth = (self.mins_sum / w as f64) as f32;
        // 下げるのはすぐ、戻すのはリリースで
        self.gain = if smooth < self.gain {
            smooth
        } else {
            self.gain + (smooth - self.gain) * p.release
        };
        self.gr.note_gain(self.gain);
        // 音を遅らせて掛ける。減衰は m − (w − 1) 番目のサンプルの分(m は HALF サンプル前)なので、
        // 遅れは HALF + w − 1
        self.delay[0][self.delay_pos] = x[0];
        self.delay[1][self.delay_pos] = x[1];
        let d = TP_HALF + w - 1;
        let i = (self.delay_pos + DELAY_CAP - d) % DELAY_CAP;
        self.delay_pos = (self.delay_pos + 1) % DELAY_CAP;
        (self.delay[0][i] * self.gain, self.delay[1][i] * self.gain)
    }
}

/// 1 チャンネル分の True Peak で `tp[..n]` を持ち上げる(`tp` の余りにも書く)。`ext` は直近 TAPS サンプルと、
/// 続けて今の `n` サンプル。足す順と NaN の扱いは [`LimiterState::process`] と同じ
#[inline(never)]
fn raise_true_peaks(
    kernel: &[[f32; TP_OS]; TAPS],
    ext: &[f32; EXT],
    tp: &mut [f32; CHUNK],
    n: usize,
) {
    let raise = |tp: &mut [f32], a: &[f32; LANES]| {
        for (t, a) in tp.iter_mut().zip(a) {
            let a = a.abs();
            *t = if a > *t { a } else { *t };
        }
    };
    for (g, tp) in tp
        .chunks_exact_mut(LANES)
        .enumerate()
        .take(n.div_ceil(LANES))
    {
        // i 番目のサンプルの「直近 TAPS サンプル」は ext[i + 1..]
        let recent = &ext[g * LANES + 1..][..TAPS + LANES];
        let at = |k: usize| -> [f32; LANES] { std::array::from_fn(|i| recent[k + i]) };
        raise(tp, &at(TP_HALF - 1));
        let mut acc = [[0.0f32; LANES]; TP_OS - 1];
        for (k, coefs) in kernel.iter().enumerate() {
            let v = at(k);
            for (acc, c) in acc.iter_mut().zip(coefs) {
                for (a, v) in acc.iter_mut().zip(&v) {
                    *a += c * v;
                }
            }
        }
        for a in &acc {
            raise(tp, a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 出力の True Peak(4 倍の補間で)
    fn true_peak(v: &[(f32, f32)]) -> f32 {
        let k = true_peak_kernel();
        let mut peak = 0.0f32;
        for c in 0..2 {
            let x: Vec<f32> = v.iter().map(|s| if c == 0 { s.0 } else { s.1 }).collect();
            for i in TP_HALF..x.len() - TP_HALF {
                peak = peak.max(x[i].abs());
                for phase in k {
                    let acc: f32 = phase
                        .iter()
                        .enumerate()
                        .map(|(t, c)| c * x[i + t + 1 - TP_HALF])
                        .sum();
                    peak = peak.max(acc.abs());
                }
            }
        }
        peak
    }

    /// 素直な計算(剰余で輪を読み、先読みの幅を毎回ぜんぶ見る)。以前の実装そのもの
    struct Naive {
        hist: [[f32; 2 * TP_HALF]; 2],
        hist_pos: usize,
        prev_tp: f32,
        delay: [[f32; DELAY_CAP]; 2],
        delay_pos: usize,
        req: [f32; MAX_WINDOW],
        req_pos: usize,
        mins: [f32; MAX_WINDOW],
        mins_sum: f64,
        gain: f32,
        window: usize,
    }

    impl Naive {
        fn new() -> Self {
            Naive {
                hist: [[0.0; 2 * TP_HALF]; 2],
                hist_pos: 0,
                prev_tp: 0.0,
                delay: [[0.0; DELAY_CAP]; 2],
                delay_pos: 0,
                req: [1.0; MAX_WINDOW],
                req_pos: 0,
                mins: [1.0; MAX_WINDOW],
                mins_sum: 0.0,
                gain: 1.0,
                window: 0,
            }
        }

        fn process(&mut self, p: &LimiterParams, l: f32, r: f32) -> (f32, f32) {
            let w = p.window;
            if self.window != w {
                self.window = w;
                self.req = [1.0; MAX_WINDOW];
                self.mins = [1.0; MAX_WINDOW];
                self.mins_sum = w as f64;
                self.req_pos = 0;
            }
            let (l, r) = (l * p.input, r * p.input);
            self.hist[0][self.hist_pos] = l;
            self.hist[1][self.hist_pos] = r;
            let n = 2 * TP_HALF;
            self.hist_pos = (self.hist_pos + 1) % n;
            let at = |c: usize, k: usize| self.hist[c][(self.hist_pos + k) % n];
            let mut tp = 0.0f32;
            for c in 0..2 {
                tp = tp.max(at(c, TP_HALF - 1).abs());
                for phase in true_peak_kernel() {
                    let mut acc = 0.0;
                    for (k, coef) in phase.iter().enumerate() {
                        acc += coef * at(c, k);
                    }
                    tp = tp.max(acc.abs());
                }
            }
            let peak = tp.max(self.prev_tp);
            self.prev_tp = tp;
            let need = if peak > p.ceiling {
                p.ceiling / peak
            } else {
                1.0
            };
            self.req[self.req_pos] = need;
            self.req_pos = (self.req_pos + 1) % w;
            let min = self.req[..w].iter().copied().fold(1.0f32, f32::min);
            let old = self.mins[self.req_pos];
            self.mins[self.req_pos] = min;
            self.mins_sum += min as f64 - old as f64;
            let smooth = (self.mins_sum / w as f64) as f32;
            self.gain = if smooth < self.gain {
                smooth
            } else {
                self.gain + (smooth - self.gain) * p.release
            };
            self.delay[0][self.delay_pos] = l;
            self.delay[1][self.delay_pos] = r;
            let i = (self.delay_pos + DELAY_CAP - (TP_HALF + w - 1)) % DELAY_CAP;
            self.delay_pos = (self.delay_pos + 1) % DELAY_CAP;
            (self.delay[0][i] * self.gain, self.delay[1][i] * self.gain)
        }
    }

    #[test]
    fn output_is_bit_identical_to_the_naive_algorithm() {
        // 雑音・打撃・だんだん大きくなる / 小さくなる音・無音・NaN / 無限大の混ざった列を、
        // サンプルレート(= 先読みの幅)を途中で変えながら通す
        let mut rng = 0x1234_5678u32;
        let mut rand = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        let rates = [44_100.0, 48_000.0, 4_000.0, 192_000.0, 384_000.0, 96_000.0];
        let (mut st, mut naive) = (LimiterState::default(), Naive::new());
        for (k, sr) in rates.into_iter().enumerate() {
            for (input_db, release) in [(0.0, 50.0), (18.0, 5.0)] {
                let p = LimiterParams::new(input_db, -1.0, release, sr);
                for i in 0..12_000 {
                    let env = match i / 2000 {
                        0 => 0.1,
                        1 => (i - 2000) as f32 / 1000.0,
                        2 => (6000 - i) as f32 / 1000.0,
                        3 if i % 300 < 3 => 4.0,
                        3 => 0.02,
                        4 => 0.0,
                        _ => 1.0,
                    };
                    let (mut l, r) = (rand() * env, rand() * env * 0.7);
                    if k == 5 && i == 11_000 {
                        l = f32::INFINITY;
                    }
                    if k == 5 && i == 11_500 {
                        l = f32::NAN;
                    }
                    let (a, b) = (st.process(&p, l, r), naive.process(&p, l, r));
                    assert_eq!(
                        (a.0.to_bits(), a.1.to_bits()),
                        (b.0.to_bits(), b.1.to_bits()),
                        "{sr}Hz {i}: {a:?} / {b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn sliding_min_matches_a_linear_scan() {
        for w in [1usize, 4, 48, 255, MAX_WINDOW] {
            let mut q = SlidingMin::new();
            // 番号が一周するところもまたぐ
            q.now = u32::MAX - 500;
            let mut seen: Vec<f32> = Vec::new();
            let mut x = 7u32;
            for i in 0..3000usize {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                // 同じ値の続き・増え続ける列・減り続ける列も入れる
                let v = match i / 600 {
                    0 => (x >> 16) as f32 / 65_536.0,
                    1 => ((x >> 16) % 4) as f32 / 4.0,
                    2 => (i - 1200) as f32 / 600.0,
                    3 => (2400 - i) as f32 / 600.0,
                    _ => 1.0,
                };
                seen.push(v);
                let want = seen[seen.len().saturating_sub(w)..]
                    .iter()
                    .copied()
                    .fold(f32::MAX, f32::min);
                assert_eq!(q.push(v, w), want, "幅 {w} の {i} 番目");
                assert!(q.len <= w);
            }
        }
    }

    #[test]
    fn keeps_true_peak_under_the_ceiling() {
        // fs/4 を 45° ずらした大きな音(サンプルは ±0.707 × 2、サンプルの間の山は 2.0)と、急な打撃
        let p = LimiterParams::new(0.0, -1.0, 100.0, 48_000.0);
        let mut st = LimiterState::default();
        let out: Vec<(f32, f32)> = (0..24_000)
            .map(|i| {
                let x = if i < 12_000 {
                    2.0 * (std::f32::consts::FRAC_PI_2 * i as f32 + std::f32::consts::FRAC_PI_4)
                        .sin()
                } else if i % 4800 < 10 {
                    1.8
                } else {
                    0.05
                };
                st.process(&p, x, -x)
            })
            .collect();
        let db = 20.0 * true_peak(&out).log10();
        assert!(db <= -0.9, "True Peak {db:.2} dBTP");
    }

    #[test]
    fn passes_quiet_audio_delayed_and_unchanged() {
        let p = LimiterParams::new(0.0, -1.0, 100.0, 48_000.0);
        let mut st = LimiterState::default();
        let x: Vec<f32> = (0..4800)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3)
            .collect();
        let out: Vec<f32> = x.iter().map(|v| st.process(&p, *v, *v).0).collect();
        let d = p.latency() as usize;
        for i in d..4800 {
            assert!((out[i] - x[i - d]).abs() < 1e-6, "{i}");
        }
        assert_eq!(p.latency(), 6 + 48 - 1);
    }

    #[test]
    fn input_gain_pushes_level_to_the_ceiling() {
        let p = LimiterParams::new(12.0, -1.0, 50.0, 48_000.0);
        let mut st = LimiterState::default();
        let out: Vec<(f32, f32)> = (0..48_000)
            .map(|i| {
                let x = (i as f32 * 100.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5;
                st.process(&p, x, x)
            })
            .collect();
        let tp = 20.0 * true_peak(&out[24_000..]).log10();
        assert!(tp <= -0.9 && tp > -2.0, "{tp:.2}");
    }
}
