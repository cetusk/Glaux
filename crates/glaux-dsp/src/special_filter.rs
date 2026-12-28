//! 音色の共通フィルタ(subtractive・wavetable)と auto_filter が使う、癖の強い 2 種類のフィルタ。
//!
//! - **formant**: 母音の 3 つの山(F1・F2・F3)に合わせた 3 本のバンドパスを並べて足す。カットオフの高さ(対数)が
//!   A → E → I → O → U の並びの位置になり、隣り合う母音の間はなめらかにつながる。カットオフを揺らすとしゃべる
//! - **comb**: 短い遅延の帰還。カットオフの高さとその整数倍がそろって鳴り、弦・管・金属の共鳴になる
//!
//! RT セーフ: 確保しない。comb の遅延線は呼ぶ側が渡す(声は `string_pool` から借り、エフェクトは共用のバッファ)。
//! どちらも 1 サンプルずつの漸化式で、区間の切り方で音は変わらない。

/// 母音の並びの始まり(A)のカットオフ(Hz)と、5 つの母音にまたがる広さ(オクターブ)。
/// 200Hz = A、476Hz = E、1131Hz = I、2691Hz = O、6400Hz = U
const VOWEL_BASE_HZ: f32 = 200.0;
const VOWEL_OCTAVES: f32 = 5.0;

/// 母音ごとの 3 つの山: (高さ Hz, 強さ)。成人の歌声の代表的な値
const VOWELS: [[(f32, f32); 3]; 5] = [
    [(650.0, 1.0), (1080.0, 0.6), (2650.0, 0.35)], // A
    [(400.0, 1.0), (1700.0, 0.5), (2600.0, 0.35)], // E
    [(290.0, 1.0), (1870.0, 0.5), (2800.0, 0.4)],  // I
    [(400.0, 1.0), (800.0, 0.5), (2600.0, 0.2)],   // O
    [(350.0, 1.0), (600.0, 0.4), (2700.0, 0.15)],  // U
];

/// カットオフ(Hz)→ 母音の並びの位置(0 = A … 4 = U)
#[inline]
fn vowel_position(cutoff: f32) -> f32 {
    let oct = (cutoff.max(1.0) / VOWEL_BASE_HZ).log2();
    (oct / VOWEL_OCTAVES * 4.0).clamp(0.0, 4.0)
}

/// `cutoff` の位置の 3 つの山(高さ Hz と強さ)。高さは対数、強さは直線でつなぐ
fn vowel_at(cutoff: f32) -> [(f32, f32); 3] {
    let pos = vowel_position(cutoff);
    let i = (pos as usize).min(3);
    let t = pos - i as f32;
    std::array::from_fn(|k| {
        let ((f0, a0), (f1, a1)) = (VOWELS[i][k], VOWELS[i + 1][k]);
        (f0 * (f1 / f0).powf(t), a0 + (a1 - a0) * t)
    })
}

/// 山 1 本の係数(TPT の状態変数フィルタのバンドパス)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Peak {
    g: f32,
    a1: f32,
    gain: f32,
}

/// formant の係数(制御レートで更新)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FormantCoefs {
    peaks: [Peak; 3],
}

impl FormantCoefs {
    /// `resonance`(0..=0.95)が大きいほど山が細く、母音がはっきりする
    pub(crate) fn new(cutoff: f32, resonance: f32, sr: f32) -> FormantCoefs {
        let q = 3.0 + 17.0 * resonance.clamp(0.0, 0.95);
        let k = 1.0 / q;
        // 山を細くするほど通る倍音が減るので、そのぶん持ち上げる(聞こえる大きさをそろえる)
        let makeup = 1.5 * q.sqrt();
        let bands = vowel_at(cutoff);
        FormantCoefs {
            peaks: std::array::from_fn(|i| {
                let (f, amp) = bands[i];
                let g = (std::f32::consts::PI * f.min(sr * 0.45) / sr).tan();
                Peak {
                    g,
                    a1: 1.0 / (1.0 + g * (g + k)),
                    // バンドパスの頂上は 1/k。k を掛けて 1 にそろえてから強さを掛ける
                    gain: k * amp * makeup,
                }
            }),
        }
    }
}

/// formant の状態(1 チャンネル分)
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FormantState {
    ic: [[f32; 2]; 3],
}

impl FormantState {
    #[inline]
    pub(crate) fn tick(&mut self, c: &FormantCoefs, x: f32) -> f32 {
        let mut out = 0.0;
        for (p, ic) in c.peaks.iter().zip(&mut self.ic) {
            let v1 = p.a1 * (ic[0] + p.g * (x - ic[1]));
            let v2 = ic[1] + p.g * v1;
            ic[0] = 2.0 * v1 - ic[0];
            ic[1] = 2.0 * v2 - ic[1];
            out += v1 * p.gain;
        }
        out
    }
}

/// comb の帰還の上限(これ以上は止まらない余韻になる)
const COMB_MAX_FEEDBACK: f32 = 0.98;
/// いちばん短い遅延(サンプル。補間の 4 点に足りる長さ)
const COMB_MIN_DELAY: f32 = 2.0;
/// 帰還のローパス(高い倍音ほど早く消える。弦・管の自然な減り方)
const COMB_DAMP_HZ: f32 = 8000.0;

/// comb の係数(制御レートで更新)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CombCoefs {
    /// 遅延(サンプル。帰還のローパスの遅れを引いた値)
    delay: f32,
    feedback: f32,
    /// 帰還のローパスの係数
    damp: f32,
    /// 余韻の長さで大きさが変わりすぎないようにする倍率
    norm: f32,
    /// 遅延と帰還の動きをなめらかにする係数(約 2ms)
    smooth: f32,
}

impl CombCoefs {
    /// `len` は遅延線の長さ(サンプル)。低すぎて入らない高さは、入るまで 1 オクターブずつ上げる
    pub(crate) fn new(cutoff: f32, resonance: f32, sr: f32, len: usize) -> CombCoefs {
        let damp = (-std::f32::consts::TAU * COMB_DAMP_HZ.min(sr * 0.4) / sr).exp();
        let lag = damp / (1.0 - damp);
        let max = (len.max(8) - 4) as f32;
        let mut delay = sr / cutoff.max(1.0) - lag;
        while delay > max {
            delay = (delay + lag) * 0.5 - lag;
        }
        let feedback = (resonance.clamp(0.0, 0.95) * 1.04).min(COMB_MAX_FEEDBACK);
        CombCoefs {
            delay: delay.max(COMB_MIN_DELAY),
            feedback,
            damp,
            // 雑音のコムの利得は √(2/(1−g))。帰還は飽和で頭打ちになるので、余韻が長い所は控えめに下げる
            norm: ((1.0 - feedback) * 0.5).powf(0.35),
            smooth: 1.0 - (-1.0 / (0.002 * sr)).exp(),
        }
    }
}

/// comb の状態(1 チャンネル分。遅延線は呼ぶ側が持つ)
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CombState {
    at: u32,
    lp: f32,
    /// いまの遅延・帰還・倍率(0 = まだ決めていない)
    delay: f32,
    feedback: f32,
    norm: f32,
}

impl CombState {
    /// `line` の長さは 2 のべき乗
    #[inline]
    pub(crate) fn tick(&mut self, c: &CombCoefs, line: &mut [f32], x: f32) -> f32 {
        if self.delay == 0.0 {
            self.delay = c.delay;
            self.feedback = c.feedback;
            self.norm = c.norm;
        }
        self.delay += (c.delay - self.delay) * c.smooth;
        self.feedback += (c.feedback - self.feedback) * c.smooth;
        self.norm += (c.norm - self.norm) * c.smooth;
        let at = self.at as usize & (line.len() - 1);
        let y = crate::resonator::read(line, at, self.delay);
        self.lp = y + (self.lp - y) * c.damp;
        // 帰還は ±1 に収まる飽和を通すので、どんな入力・つまみでも発散しない
        let w = x + crate::resonator::soft(self.lp * self.feedback);
        line[at] = w;
        self.at = (at as u32).wrapping_add(1);
        (w + self.lp) * self.norm
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SR: f32 = 48_000.0;

    /// 正弦を通したときの大きさ
    fn gain(f: f32, mut tick: impl FnMut(f32) -> f32) -> f32 {
        let (mut e, n) = (0.0f32, 24_000);
        for i in 0..n * 2 {
            let y = tick((std::f32::consts::TAU * (f * i as f32 / SR).fract()).sin() * 0.05);
            if i >= n {
                e += y * y;
            }
        }
        (e / n as f32).sqrt() / (0.05 / 2f32.sqrt())
    }

    #[test]
    fn formant_peaks_follow_the_vowel_table_and_morph_between() {
        for (v, bands) in VOWELS.iter().enumerate() {
            let fc = VOWEL_BASE_HZ * 2f32.powf(VOWEL_OCTAVES * v as f32 / 4.0);
            assert!((vowel_position(fc) - v as f32).abs() < 1e-3);
            for (got, want) in vowel_at(fc).iter().zip(bands) {
                assert!((got.0 / want.0 - 1.0).abs() < 0.01 && (got.1 - want.1).abs() < 0.01);
            }
            let c = FormantCoefs::new(fc, 0.8, SR);
            let g = |f: f32| {
                let mut st = FormantState::default();
                gain(f, |x| st.tick(&c, x))
            };
            // F1 と F2 の山は、その外側より強い
            assert!(g(bands[0].0) > 3.0 * g(100.0), "母音 {v}");
            assert!(g(bands[1].0) > 1.5 * g(5000.0), "母音 {v}");
        }
        // 並びの外は端の母音のまま
        assert_eq!(vowel_at(40.0), vowel_at(VOWEL_BASE_HZ));
        assert_eq!(vowel_position(20_000.0), 4.0);
        // 途中の高さは 2 つの母音の間
        let mid = vowel_at(300.0);
        assert!(mid[0].0 < 650.0 && mid[0].0 > 400.0 && mid[1].0 > 1080.0 && mid[1].0 < 1700.0);
    }

    #[test]
    fn comb_rings_at_the_cutoff_and_its_multiples() {
        for fc in [110.0f32, 261.63, 880.0] {
            let c = CombCoefs::new(fc, 0.9, SR, 2048);
            let g = |f: f32| {
                let mut line = vec![0.0; 2048];
                let mut st = CombState::default();
                gain(f, |x| st.tick(&c, &mut line, x))
            };
            for k in [1.0, 2.0, 3.0] {
                assert!(g(fc * k) > 5.0 * g(fc * (k + 0.5)), "{fc} × {k}");
            }
            // 山は ±1%(約 17 セント)の外より高い = 音程が合っている
            assert!(g(fc) > g(fc * 1.01) && g(fc) > g(fc * 0.99), "{fc}");
        }
    }

    #[test]
    fn comb_never_blows_up() {
        // 遅延線に入らない低さ・最大の帰還・大きすぎる入力でも収まる
        for (fc, len) in [(20.0f32, 2048usize), (21_000.0, 2048), (30.0, 512)] {
            let c = CombCoefs::new(fc, 1.0, SR, len);
            let mut line = vec![0.0; len];
            let mut st = CombState::default();
            let mut peak = 0.0f32;
            for i in 0..96_000 {
                let x = if (i / 50) % 2 == 0 { 4.0 } else { -4.0 };
                peak = peak.max(
                    st.tick(&c, &mut line, if i < 48_000 { x } else { 0.0 })
                        .abs(),
                );
            }
            assert!(peak.is_finite() && peak < 4.0, "{fc}: {peak}");
        }
    }
}
