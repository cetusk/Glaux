//! ノート単位のピッチ表現(ビブラート / チョーキング)。
//!
//! `Articulation::Vibrato` / `Articulation::Bend` と、ノートに描かれた連続
//! ピッチカーブ([`PitchCurve`])をボイス内の周波数比の時間変化として実装する。
//! subtractive / pluck / sampler / sf2 が共用する。

use glaux_core::Articulation;

/// ボイスが持つ固定長のピッチカーブ(サンプル位置, セント)と区間の曲がり方。
/// `glaux_core::Note::pitch_curve` をエンジンがサンプル位置に換算したもの。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PitchCurve {
    pub pts: [(f32, f32); glaux_core::MAX_PITCH_POINTS],
    /// 点 i から次の点までの曲がり方(`glaux_core::CurveShape::code`)
    pub shapes: [u8; glaux_core::MAX_PITCH_POINTS],
    pub len: u8,
}

impl PitchCurve {
    /// 点の無い曲線
    pub const EMPTY: PitchCurve = PitchCurve {
        pts: [(0.0, 0.0); glaux_core::MAX_PITCH_POINTS],
        shapes: [0; glaux_core::MAX_PITCH_POINTS],
        len: 0,
    };

    /// (ノート先頭からのサンプル数, セント) の列から作る(区間は直線)。上限を超えた分は捨てる。
    pub fn from_points(points: &[(f32, f32)]) -> PitchCurve {
        let mut c = PitchCurve::default();
        for (i, p) in points.iter().take(glaux_core::MAX_PITCH_POINTS).enumerate() {
            c.pts[i] = *p;
            c.len = (i + 1) as u8;
        }
        c
    }

    /// (サンプル数, セント, 曲がり方) の列から作る。
    pub fn from_shaped(points: &[(f32, f32, glaux_core::CurveShape)]) -> PitchCurve {
        let mut c = PitchCurve::default();
        for (i, p) in points.iter().take(glaux_core::MAX_PITCH_POINTS).enumerate() {
            c.pts[i] = (p.0, p.1);
            c.shapes[i] = p.2.code();
            c.len = (i + 1) as u8;
        }
        c
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// `age`(サンプル)でのセント値。区間は点の曲がり方で補間、両端は保持。
    pub fn cents_at(&self, age: f32) -> f32 {
        let n = self.len as usize;
        if n == 0 {
            return 0.0;
        }
        let pts = &self.pts[..n];
        if age <= pts[0].0 {
            return pts[0].1;
        }
        for i in 0..n - 1 {
            let (t0, c0) = pts[i];
            let (t1, c1) = pts[i + 1];
            if age < t1 {
                let span = (t1 - t0).max(1.0);
                let x = glaux_core::CurveShape::from_code(self.shapes[i]).apply((age - t0) / span);
                return c0 + (c1 - c0) * x;
            }
        }
        pts[n - 1].1
    }
}

/// ノートのビブラート(サンプル単位に換算済み)。深さ 0 なら無効。
/// 位相はノートの頭で 0。速さは頭の `rate` から終わりの `rate_end` へ直線で変わる
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VibratoSpec {
    /// 深さ(セント、片側)
    pub cents: f32,
    /// 速さ(Hz)の頭と終わり
    pub rate: f32,
    pub rate_end: f32,
    /// 揺れ始めるまで・全深度になるまで・終わりで消す長さ(サンプル)
    pub delay: f32,
    pub fade_in: f32,
    pub fade_out: f32,
    /// ノートの長さ(サンプル)
    pub len: f32,
}

impl VibratoSpec {
    /// ビブラート無し
    pub const NONE: VibratoSpec = VibratoSpec {
        cents: 0.0,
        rate: 0.0,
        rate_end: 0.0,
        delay: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        len: 0.0,
    };

    pub fn is_active(&self) -> bool {
        self.cents != 0.0
    }

    /// `age`(サンプル)でのセント値
    pub fn cents_at(&self, age: f32, sample_rate: f32) -> f32 {
        if self.cents == 0.0 || age < self.delay {
            return 0.0;
        }
        let t = age / sample_rate;
        let len_s = (self.len / sample_rate).max(1e-3);
        // 速さを直線で変えたときの位相(速さの積分)
        let phase = self.rate * t + (self.rate_end - self.rate) * t * t / (2.0 * len_s);
        let mut env = if self.fade_in > 0.0 {
            ((age - self.delay) / self.fade_in).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if self.fade_out > 0.0 && self.len > 0.0 {
            env *= ((self.len - age) / self.fade_out).clamp(0.0, 1.0);
        }
        self.cents * env * (std::f32::consts::TAU * phase).sin()
    }
}

/// ノートの音量・明るさの曲線(サンプル位置に換算済み)を、ボイスの出口にかける。
/// 音量は dB の曲線、明るさは −1〜1(負は 1 次の低域通過で暗く、正は 1.5kHz より上を足して明るく)。
/// どの音源にも同じように効く。状態は低域通過の 1 つだけ(固定長。オーディオスレッドで確保しない)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoteShape {
    /// 音量(dB)
    pub volume: PitchCurve,
    /// 明るさ(−1〜1)
    pub bright: PitchCurve,
    lp: f32,
    /// 左右の差の成分の低域通過の状態(左右に広がる音源のとき)
    lp_side: f32,
    /// 前のサンプルの (明るさ, 低域通過の係数) と (音量 dB, 倍率)。曲線の平らな所では `exp` を省く
    /// (未計算は f32::MAX)
    lp_coef: (f32, f32),
    gain: (f32, f32),
}

impl NoteShape {
    /// 曲線の無い(何もしない)もの
    pub const NONE: NoteShape = NoteShape {
        volume: PitchCurve::EMPTY,
        bright: PitchCurve::EMPTY,
        lp: 0.0,
        lp_side: 0.0,
        lp_coef: (f32::MAX, 0.0),
        gain: (f32::MAX, 1.0),
    };

    pub fn new(volume: PitchCurve, bright: PitchCurve) -> NoteShape {
        NoteShape {
            volume,
            bright,
            ..NoteShape::NONE
        }
    }

    pub fn is_active(&self) -> bool {
        !self.volume.is_empty() || !self.bright.is_empty()
    }

    /// `age`(サンプル)での音量の倍率
    pub fn gain_at(&self, age: f32) -> f32 {
        if self.volume.is_empty() {
            1.0
        } else {
            (self.volume.cents_at(age) * (std::f32::consts::LN_10 / 20.0)).exp()
        }
    }

    /// `age` での明るさ(−1〜1)
    pub fn brightness_at(&self, age: f32) -> f32 {
        if self.bright.is_empty() {
            0.0
        } else {
            self.bright.cents_at(age).clamp(-1.0, 1.0)
        }
    }

    /// 1 サンプルを通す
    /// (中央, 左右の差) の両方に同じ曲線を掛ける
    pub fn process_stereo(
        &mut self,
        mid: f32,
        side: f32,
        age: f32,
        sample_rate: f32,
    ) -> (f32, f32) {
        if side == 0.0 && self.lp_side == 0.0 {
            return (self.process(mid, age, sample_rate), 0.0);
        }
        let mut s = side;
        if !self.bright.is_empty() {
            // 係数は中央の処理(process)が求める。ここでは同じ係数で左右の差を通す
            let m = self.process(mid, age, sample_rate);
            let (b, a) = self.lp_coef;
            self.lp_side += a * (s - self.lp_side);
            if b < 0.0 {
                s = self.lp_side;
            } else {
                s += b * 1.5 * (s - self.lp_side);
            }
            if !self.volume.is_empty() {
                s *= self.gain.1;
            }
            return (m, s);
        }
        let m = self.process(mid, age, sample_rate);
        if !self.volume.is_empty() {
            s *= self.gain.1;
        }
        (m, s)
    }

    pub fn process(&mut self, x: f32, age: f32, sample_rate: f32) -> f32 {
        let mut y = x;
        if !self.bright.is_empty() {
            let b = self.brightness_at(age);
            if self.lp_coef.0 != b {
                let tau = std::f32::consts::TAU;
                // 暗く: 18kHz(b = 0)から 280Hz(b = −1)まで / 明るく: 1.5kHz より上を足す
                let fc = if b < 0.0 {
                    18_000.0 * (b * 6.0).exp2()
                } else {
                    1500.0
                };
                self.lp_coef = (b, 1.0 - (-tau * fc / sample_rate).exp());
            }
            let a = self.lp_coef.1;
            self.lp += a * (y - self.lp);
            if b < 0.0 {
                y = self.lp;
            } else {
                y += b * 1.5 * (y - self.lp);
            }
        }
        if !self.volume.is_empty() {
            let db = self.volume.cents_at(age);
            if self.gain.0 != db {
                self.gain = (db, (db * (std::f32::consts::LN_10 / 20.0)).exp());
            }
            y *= self.gain.1;
        }
        y
    }
}

/// 奏法による音程の変化(セント)を、ノート先頭からの経過 `age`(サンプル)で求める。
/// 内蔵音源の [`PitchExpr`] と同じ形(ビブラート: 5.5Hz・±30 セント、0.12 秒後から 0.25 秒で全深度 /
/// ベンド: 全音下から約 0.22 秒で到達)。CLAP 音源へ 1 音ごとの音程変化として送るのに使う。
/// ビブラートの位相はノート先頭で 0。効果の無い奏法は 0。
pub fn articulation_cents(a: Articulation, age: f32, sample_rate: f32) -> f32 {
    match a {
        Articulation::Vibrato => {
            let secs = age / sample_rate;
            let onset = ((secs - 0.12) / 0.25).clamp(0.0, 1.0);
            30.0 * onset * (std::f32::consts::TAU * 5.5 * secs).sin()
        }
        Articulation::Bend => {
            let t = (age / (0.22 * sample_rate)).min(1.0);
            let ease = t * (2.0 - t);
            // 周波数比で線形に補間しているのと同じ形(内蔵音源と揃える)
            let start = (2.0_f32).powf(-2.0 / 12.0);
            let ratio = start + (1.0 - start) * ease;
            1200.0 * ratio.log2()
        }
        // しゃくり(定理 15.1): -120c から 0.085 秒の鋭い EaseOut で書かれた音程へ着地
        Articulation::Scoop => {
            let t = (age / (0.085 * sample_rate)).clamp(0.0, 1.0);
            let ease = t * (2.0 - t);
            -120.0 * (1.0 - ease)
        }
        // フォール(定理 15.1): 0.14 秒保持のあと 0.28 秒かけて -350c へ EaseIn 下降
        Articulation::Fall => {
            let secs = age / sample_rate;
            let t = ((secs - 0.14) / 0.28).clamp(0.0, 1.0);
            -350.0 * t * t
        }
        // トリル / 左手指トレモロ(定理 15.2): 0.04 秒後から 8.0 Hz で 0 ↔ +200c を完全 50:50 対称 S 字(約 8ms)で往復
        Articulation::Trill => {
            let secs = age / sample_rate;
            if secs < 0.04 {
                return 0.0;
            }
            let p = ((secs - 0.04) * 8.0).fract();
            let lin = if p < 0.5 {
                (p * 15.0).clamp(0.0, 1.0)
            } else {
                (1.0 - (p - 0.5) * 15.0).clamp(0.0, 1.0)
            };
            let u = lin * lin * (3.0 - 2.0 * lin);
            200.0 * u
        }
        _ => 0.0,
    }
}

/// 奏法が音程を動かすか(CLAP 音源へ音程の変化を送る必要があるか)。
pub fn articulation_moves_pitch(a: Articulation) -> bool {
    matches!(
        a,
        Articulation::Vibrato
            | Articulation::Bend
            | Articulation::Scoop
            | Articulation::Fall
            | Articulation::Trill
    )
}

/// 奏法固有の追加ピッチモード(Scoop / Fall / Trill)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExtraPitchMode {
    None,
    Scoop,
    Fall,
    Trill,
}

/// ピッチの時間変化。1 サンプルごとに `next_ratio` で周波数比を得る。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PitchExpr {
    /// ビブラートの深さ(セント)。0 なら無効
    vib_cents: f32,
    /// ビブラート LFO の 1 サンプルあたりの位相増分
    vib_inc: f32,
    /// ベンドの開始周波数比。1.0 なら無効
    bend_start: f32,
    /// ベンドが目標(1.0)に到達するまでのサンプル数
    bend_samples: f32,
    /// Scoop / Fall / Trill などの追加奏法モード
    extra: ExtraPitchMode,
    phase: f32,
    age: f32,
    /// ノートに描かれた連続ピッチカーブ(空なら無効)
    curve: PitchCurve,
    /// ノートのビブラートの引数(深さ 0 なら無効。あれば奏法のビブラートの代わり)
    vib: VibratoSpec,
    /// モジュレーションホイール(CC1)のビブラート: いまの深さ・目標(セント)と位相。両方 0 なら無効
    wheel: f32,
    wheel_to: f32,
    wheel_phase: f32,
}

/// CC1 を上げきったときのビブラートの深さ(セント。SoundFont の既定と同じ)と速さ(Hz)
const WHEEL_CENTS: f32 = 50.0;
const WHEEL_HZ: f32 = 5.5;

const INERT: PitchExpr = PitchExpr {
    vib_cents: 0.0,
    vib_inc: 0.0,
    bend_start: 1.0,
    bend_samples: 1.0,
    extra: ExtraPitchMode::None,
    phase: 0.0,
    age: 0.0,
    curve: PitchCurve::EMPTY,
    vib: VibratoSpec::NONE,
    wheel: 0.0,
    wheel_to: 0.0,
    wheel_phase: 0.0,
};

impl PitchExpr {
    pub(crate) fn new(a: Articulation, sample_rate: f32) -> PitchExpr {
        match a {
            // 5.5Hz・±30 セント。出だしは揺らさず後半に深くなる(歌・ギターの慣例)
            Articulation::Vibrato => PitchExpr {
                vib_cents: 30.0,
                vib_inc: 5.5 / sample_rate,
                ..INERT
            },
            // チョーキング: 全音(200 セント)下から約 0.22 秒で書かれた音程へ滑り上がる
            Articulation::Bend => PitchExpr {
                bend_start: (2.0_f32).powf(-2.0 / 12.0),
                bend_samples: 0.22 * sample_rate,
                ..INERT
            },
            Articulation::Scoop => PitchExpr {
                extra: ExtraPitchMode::Scoop,
                ..INERT
            },
            Articulation::Fall => PitchExpr {
                extra: ExtraPitchMode::Fall,
                ..INERT
            },
            Articulation::Trill => PitchExpr {
                extra: ExtraPitchMode::Trill,
                ..INERT
            },
            _ => INERT,
        }
    }

    /// ピッチカーブを付ける(奏法の効果と掛け合わせ)。
    pub(crate) fn set_curve(&mut self, curve: &PitchCurve) {
        self.curve = *curve;
    }

    /// ノートのビブラートを付ける(奏法のビブラートの代わりになる)。
    pub(crate) fn set_vibrato(&mut self, v: &VibratoSpec) {
        if v.is_active() {
            self.vib = *v;
            self.vib_cents = 0.0;
        }
    }

    /// モジュレーションホイール(0〜1)。上げるほどビブラートが深くなる(他の表現に重ねる)
    pub(crate) fn set_wheel(&mut self, v: f32) {
        self.wheel_to = v.clamp(0.0, 1.0) * WHEEL_CENTS;
    }

    fn wheel_on(&self) -> bool {
        self.wheel != 0.0 || self.wheel_to != 0.0
    }

    /// ノートに書かれた(奏法・引数の)ビブラートを持つか
    pub(crate) fn has_vibrato(&self) -> bool {
        self.vib_cents != 0.0 || self.vib.is_active()
    }

    /// トリル中なら現在の指状態(Some(true) = 上の指を押弦中、Some(false) = 開放側)を返す
    pub(crate) fn trill_state(&self, sample_rate: f32) -> Option<bool> {
        if self.extra != ExtraPitchMode::Trill {
            return None;
        }
        let secs = self.age / sample_rate;
        if secs < 0.04 {
            return Some(false);
        }
        let p = ((secs - 0.04) * 8.0).fract();
        Some(p < 0.5)
    }

    /// 効果を持つか(持たないボイスは呼び出しを省ける)。
    pub(crate) fn is_active(&self) -> bool {
        self.vib_cents != 0.0
            || self.bend_start != 1.0
            || self.extra != ExtraPitchMode::None
            || !self.curve.is_empty()
            || self.vib.is_active()
            || self.wheel_on()
    }
}

/// 高速な `2^x` 近似(音程比用: ±5 オクターブ全域で誤差 0.005 セント未満、libm `expf` 不使用)
#[inline(always)]
fn fast_exp2_pitch(x: f32) -> f32 {
    let x = x.clamp(-16.0, 16.0);
    let xi = x.floor();
    let k = xi as i32;
    let f = x - xi;
    // 5 次多項式で [0, 1] の 2^f を近似(端点 f=0→1.0, f=1→2.0)
    let p = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5 + f * (0.055_504_11 + f * (0.009_618_13 + f * 0.001_504_09))));
    f32::from_bits(((k + 127) as u32) << 23) * p
}

impl PitchExpr {
    /// 現在の周波数比を返し、時間を 1 サンプル進める。
    #[inline]
    pub(crate) fn next_ratio(&mut self, sample_rate: f32) -> f32 {
        self.age += 1.0;
        let mut ratio = 1.0;
        let mut cents = 0.0f32;
        if self.bend_start != 1.0 {
            let t = (self.age / self.bend_samples).min(1.0);
            let ease = t * (2.0 - t); // 減速しながら到達(指の押し込みの感じ)
            ratio *= self.bend_start + (1.0 - self.bend_start) * ease;
        }
        if self.extra != ExtraPitchMode::None {
            let art = match self.extra {
                ExtraPitchMode::Scoop => Articulation::Scoop,
                ExtraPitchMode::Fall => Articulation::Fall,
                ExtraPitchMode::Trill => Articulation::Trill,
                ExtraPitchMode::None => Articulation::Normal,
            };
            cents += articulation_cents(art, self.age, sample_rate);
        }
        if self.vib_cents != 0.0 {
            self.phase += self.vib_inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            // 0.12 秒までは揺らさず、その後 0.25 秒かけて全深度へ
            let onset = ((self.age / sample_rate - 0.12) / 0.25).clamp(0.0, 1.0);
            cents += self.vib_cents * onset * (self.phase * std::f32::consts::TAU).sin();
        }
        if self.vib.is_active() {
            cents += self.vib.cents_at(self.age, sample_rate);
        }
        if !self.curve.is_empty() {
            cents += self.curve.cents_at(self.age);
        }
        if self.wheel_on() {
            // 深さは約 20ms で寄せる(CC の段差をそのまま音程にしない)
            self.wheel += (self.wheel_to - self.wheel) * (50.0 / sample_rate).min(1.0);
            if (self.wheel_to - self.wheel).abs() < 0.01 {
                self.wheel = self.wheel_to;
            }
            self.wheel_phase = (self.wheel_phase + WHEEL_HZ / sample_rate).fract();
            cents += self.wheel * (self.wheel_phase * std::f32::consts::TAU).sin();
        }
        if cents != 0.0 {
            ratio *= fast_exp2_pitch(cents * (1.0 / 1200.0));
        }
        ratio
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_interpolates_and_holds_ends() {
        let c = PitchCurve::from_points(&[(0.0, -200.0), (100.0, 0.0), (200.0, 100.0)]);
        assert_eq!(c.cents_at(0.0), -200.0);
        assert!((c.cents_at(50.0) - -100.0).abs() < 1e-3);
        assert!((c.cents_at(150.0) - 50.0).abs() < 1e-3);
        assert_eq!(c.cents_at(999.0), 100.0, "最後の点より後は保持");
        let late = PitchCurve::from_points(&[(100.0, 50.0)]);
        assert_eq!(late.cents_at(0.0), 50.0, "最初の点より前は保持");
    }

    #[test]
    fn shaped_curves_and_vibrato_params() {
        use glaux_core::CurveShape;
        let c = PitchCurve::from_shaped(&[
            (0.0, -200.0, CurveShape::EaseOut),
            (100.0, 0.0, CurveShape::Hold),
            (200.0, 100.0, CurveShape::Linear),
        ]);
        // ease_out は前半で多く進む、hold は次の点まで保持
        assert!(c.cents_at(50.0) > -100.0 + 20.0);
        assert_eq!(c.cents_at(150.0), 0.0);
        assert_eq!(c.cents_at(200.0), 100.0);
        let sr = 48_000.0;
        let v = VibratoSpec {
            cents: 60.0,
            rate: 5.0,
            rate_end: 5.0,
            delay: 0.25 * sr,
            fade_in: 0.2 * sr,
            fade_out: 0.1 * sr,
            len: 2.0 * sr,
        };
        assert_eq!(v.cents_at(0.1 * sr, sr), 0.0, "始まるまでは揺らさない");
        let peak = (0..(2.0 * sr) as u32)
            .map(|i| v.cents_at(i as f32, sr).abs())
            .fold(0.0f32, f32::max);
        assert!(peak > 55.0 && peak <= 60.0, "{peak}");
        assert!(v.cents_at(1.999 * sr, sr).abs() < 2.0, "終わりで消える");
        // ボイスでは奏法のビブラートの代わりになる
        let mut e = PitchExpr::new(Articulation::Vibrato, sr);
        e.set_vibrato(&v);
        for i in 1..(sr as u32) {
            let r = e.next_ratio(sr);
            if i % 1009 == 0 {
                let c = 1200.0 * r.log2();
                assert!((c - v.cents_at(i as f32, sr)).abs() < 0.5, "{i}");
            }
        }
    }

    #[test]
    fn note_shape_scales_and_darkens() {
        let sr = 48_000.0;
        // 0 dB → −20 dB に下がる音量
        let vol = PitchCurve::from_points(&[(0.0, 0.0), (1000.0, -20.0)]);
        let mut s = NoteShape::new(vol, PitchCurve::default());
        assert!((s.process(1.0, 0.0, sr) - 1.0).abs() < 1e-4);
        assert!((s.process(1.0, 1000.0, sr) - 0.1).abs() < 1e-3);
        // 暗くすると高い周波数(交互の ±1)が弱まる、明るくすると強まる
        let energy = |b: f32| {
            let mut n = NoteShape::new(PitchCurve::default(), PitchCurve::from_points(&[(0.0, b)]));
            let mut e = 0.0;
            for i in 0..4800 {
                let x = if i % 2 == 0 { 1.0 } else { -1.0 };
                let y = n.process(x, i as f32, sr);
                if i > 100 {
                    e += y * y;
                }
            }
            e
        };
        assert!(energy(-0.8) < energy(0.0) * 0.1);
        assert!(energy(0.8) > energy(0.0));
        assert!(!NoteShape::default().is_active());
    }

    #[test]
    fn articulation_cents_matches_the_voice_expression() {
        let sr = 48_000.0;
        for a in [
            Articulation::Vibrato,
            Articulation::Bend,
            Articulation::Scoop,
            Articulation::Fall,
            Articulation::Trill,
        ] {
            let mut e = PitchExpr::new(a, sr);
            for i in 1..40_000u32 {
                let r = e.next_ratio(sr);
                if i % 997 == 0 {
                    let c = articulation_cents(a, i as f32, sr);
                    let from_ratio = 1200.0 * r.log2();
                    assert!(
                        (c - from_ratio).abs() < 1.0,
                        "{a:?} {i}: {c} vs {from_ratio}"
                    );
                }
            }
        }
        assert_eq!(articulation_cents(Articulation::Staccato, 1000.0, sr), 0.0);
        assert!((articulation_cents(Articulation::Bend, 0.0, sr) + 200.0).abs() < 0.1);
        // トリルは上下の音程が完全 50:50 対称(波の偏り無し)であること
        for k in 0..8 {
            let t_hi = 0.04 + (0.25 + k as f32) / 8.0;
            let t_lo = 0.04 + (0.75 + k as f32) / 8.0;
            assert!((articulation_cents(Articulation::Trill, t_hi * sr, sr) - 200.0).abs() < 1e-3);
            assert!(articulation_cents(Articulation::Trill, t_lo * sr, sr).abs() < 1e-3);
        }
    }

    #[test]
    fn curve_changes_frequency_ratio() {
        let mut e = PitchExpr::new(Articulation::Normal, 48_000.0);
        assert!(!e.is_active());
        e.set_curve(&PitchCurve::from_points(&[(0.0, -1200.0), (480.0, 0.0)]));
        assert!(e.is_active());
        let first = e.next_ratio(48_000.0);
        assert!((first - 0.5).abs() < 0.01, "1 オクターブ下から: {first}");
        for _ in 0..600 {
            e.next_ratio(48_000.0);
        }
        let last = e.next_ratio(48_000.0);
        assert!((last - 1.0).abs() < 1e-4, "書かれた音程へ到達: {last}");
    }
}
