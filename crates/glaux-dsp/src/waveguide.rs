//! 導波路(弦・管の中を往復する波)の、楽器をまたいで使う部品。
//!
//! `acoustic_string`・`acoustic_bow`・`acoustic_wind` が使う。遅延線は [`crate::string_pool`] から借りるので、
//! どれもオーディオスレッドで確保しない。

use crate::string_pool::{StringBuf, STRING_LEN};

/// 遅延線 1 本の最も長い長さ(置き場のバッファ 2 本分。96kHz でも最低音まで)
pub(crate) const LINE_MAX: usize = 2 * STRING_LEN;

/// 遅延線 1 本(置き場のバッファ 1〜2 本をつないだもの)
#[derive(Debug)]
pub(crate) struct Line {
    a: StringBuf,
    b: Option<StringBuf>,
}

impl Line {
    pub(crate) fn alloc(two: bool) -> Option<Line> {
        let a = StringBuf::alloc()?;
        let b = if two { Some(StringBuf::alloc()?) } else { None };
        Some(Line { a, b })
    }

    pub(crate) fn span(&mut self) -> Span<'_> {
        Span {
            a: self.a.as_mut_array(),
            b: match &mut self.b {
                Some(b) => b.as_mut_slice(),
                None => &mut [],
            },
        }
    }
}

/// 借りた遅延線の中身
pub(crate) struct Span<'a> {
    a: &'a mut [f32; STRING_LEN],
    b: &'a mut [f32],
}

impl Span<'_> {
    /// `i` は長さ(2 のべき乗)で折り返し済み
    #[inline(always)]
    pub(crate) fn get(&self, i: usize) -> f32 {
        if i < STRING_LEN {
            self.a[i]
        } else {
            self.b.get(i - STRING_LEN).copied().unwrap_or(0.0)
        }
    }

    #[inline(always)]
    pub(crate) fn change(&mut self, i: usize, f: impl Fn(f32) -> f32) {
        if i < STRING_LEN {
            self.a[i] = f(self.a[i]);
        } else if let Some(v) = self.b.get_mut(i - STRING_LEN) {
            *v = f(*v);
        }
    }
}

/// 1 次オールパスの 1 サンプル(定理 9.2: 出したエネルギー + 状態のエネルギーが変わらない)
#[inline(always)]
pub(crate) fn allpass(a: f32, s: &mut f32, x: f32) -> f32 {
    let y = a * x + *s;
    *s = x - a * y;
    y
}

/// 1 次オールパスの、角周波数 `w` での遅れ(サンプル)。`r = (1 − a) / (1 + a)` は直流での遅れ
pub(crate) fn allpass_delay(r: f32, w: f32) -> f32 {
    2.0 * (r * (0.5 * w).tan()).atan() / w
}

/// `t`(秒)で 60dB 減るときの、`n` サンプルあたりの倍率
pub(crate) fn decay_gain(n: f32, t: f32, sr: f32) -> f32 {
    10.0_f32.powf(-3.0 * n / (sr * t.max(1e-3)))
}

/// 小数の遅れの読み出し(前後 4 点の 3 次ラグランジュ。どの高さの音も大きくしない)
#[inline(always)]
pub(crate) fn lagrange(l: &Span, w: usize, mask: usize, delay: f32) -> f32 {
    let d = delay.clamp(2.0, (mask - 4) as f32);
    let i = d as usize;
    let t = d - i as f32;
    let y = |k: usize| l.get(w.wrapping_sub(k) & mask);
    let (tp, tm, t2) = (t + 1.0, t - 1.0, t - 2.0);
    y(i) * (0.5 * tp * tm * t2) - y(i - 1) * (t * tm * t2 / 6.0) - y(i + 1) * (0.5 * tp * t * t2)
        + y(i + 2) * (tp * t * tm / 6.0)
}

/// 1 次ローパス (1 − c) / (1 − c z⁻¹) の、角周波数 `w` での遅れ(サンプル)
pub(crate) fn one_pole_delay(c: f32, w: f32) -> f32 {
    (c * w.sin()).atan2(1.0 - c * w.cos()) / w
}

/// `w1` に対して `w2` の大きさ(2 乗)が `ratio` 倍になる 1 次ローパスの係数(0 以上 1 未満)
pub(crate) fn one_pole(w1: f32, w2: f32, ratio: f32) -> f32 {
    let q = ratio.clamp(1e-6, 0.999_99) as f64;
    let beta = ((w1 as f64).cos() - q * (w2 as f64).cos()) / (1.0 - q);
    if beta <= 1.0 {
        return 0.98;
    }
    (beta - (beta * beta - 1.0).sqrt()).clamp(0.0, 0.98) as f32
}

/// 開いた管の端(ベル・開いた音孔)。低い音は跳ね返り、高い音は外へ出る。
/// 跳ね返る分と出る分のエネルギーの和は、どの高さでも入った分とちょうど同じ(定理 10.4)
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Opening {
    c: f32,
    x1: f32,
    low: f32,
    high: f32,
}

impl Opening {
    /// `hz` より上がよく外へ出る開口
    pub(crate) fn new(hz: f32, sr: f32) -> Self {
        let t = (std::f32::consts::PI * (hz / sr).clamp(1e-4, 0.45)).tan();
        Opening {
            c: (1.0 - t) / (1.0 + t),
            ..Default::default()
        }
    }

    /// 切れ目だけ変える(状態はそのまま)
    pub(crate) fn retune(&mut self, hz: f32, sr: f32) {
        self.c = Self::new(hz, sr).c;
    }

    /// (跳ね返る波, 外へ出る波)
    #[inline(always)]
    pub(crate) fn split(&mut self, x: f32) -> (f32, f32) {
        let c = self.c;
        self.low = 0.5 * (1.0 - c) * (x + self.x1) + c * self.low;
        self.high = 0.5 * (1.0 + c) * (x - self.x1) + c * self.high;
        self.x1 = x;
        (self.low, self.high)
    }

    /// 跳ね返る波の、角周波数 `w` での大きさと遅れ(サンプル)
    pub(crate) fn reflection(&self, w: f32) -> (f32, f32) {
        let c = self.c;
        let mag = (1.0 - c) * (0.5 * w).cos() / (1.0 + c * c - 2.0 * c * w.cos()).sqrt();
        (mag, 0.5 + one_pole_delay(c, w))
    }
}

/// 前後 2 点の直線での読み出し。読んだ値は、必ずその 2 点の間に入る(定理 10.4・10.5)。
/// 遅れが音に合わせて動く所(金管の波の突っ立ち)で使う
#[inline(always)]
pub(crate) fn tap(l: &Span, w: usize, mask: usize, delay: f32) -> f32 {
    let d = delay.clamp(1.0, (mask - 2) as f32);
    let i = d as usize;
    let t = d - i as f32;
    let y = |k: usize| l.get(w.wrapping_sub(k) & mask);
    (1.0 - t) * y(i) + t * y(i + 1)
}

/// 遅延線に収まる高さへ丸める(数でない値は 440Hz)
pub(crate) fn clean_freq(freq: f32, sr: f32) -> f32 {
    if freq.is_finite() {
        freq.clamp(sr / (0.6 * LINE_MAX as f32), 0.12 * sr)
    } else {
        440.0
    }
}
