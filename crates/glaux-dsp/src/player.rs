//! 奏者: 音を鳴らし続ける楽器(`acoustic_bow`・`acoustic_wind`)で共通の、音程と揺れの作り方。
//!
//! - 前の音からの滑り(レガート)・はじめは揺らさない自然なビブラート・人の手のゆっくりした揺らぎ
//! - **耳**([`Ear`]): 自分の音の高さを聴き、狙いの高さからのずれを少しずつ直す。弓・リード・ジェットの
//!   非線形な帰還は、強さや圧しぐあいで音程が数セント〜数十セント動く。奏者が指や口で直すのと同じことをする
//!
//! 計算は [`TICK`] サンプルごとで、間は直線でつなぐ(定理 10.5: 両端の間から出ない)。

use crate::expr::PitchExpr;
use std::f32::consts::TAU;

/// 音程・揺れを計算し直す間隔(サンプル)
pub(crate) const TICK: u32 = 16;
/// 周期が 1 サンプルの間に動ける幅(サンプル)
const MAX_STEP: f32 = 0.3;
/// 耳が直せる幅(セント)
const EAR_RANGE: f32 = 90.0;

/// 白色雑音(−1〜1)
#[derive(Clone, Copy, Debug)]
pub(crate) struct Noise(u32);

impl Noise {
    pub(crate) fn new(seed: u32) -> Self {
        let mut n = Noise(seed.wrapping_mul(0x9e37_79b9) | 1);
        for _ in 0..3 {
            n.next();
        }
        n
    }

    #[inline(always)]
    pub(crate) fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
    }
}

/// 2 つの値の間(定理 10.5。`t` が 0〜1 なら両端の間から出ない)
#[inline(always)]
pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    (1.0 - t) * a + t * b
}

/// 弓の動き・息の強さ: 0〜1 の立ち上がりと、止めた後の下がり
#[derive(Clone, Copy, Debug)]
pub(crate) struct Gesture {
    pub level: f32,
    up: f32,
    down: f32,
}

impl Gesture {
    /// 立ち上がり・下がりの長さ(秒)
    pub(crate) fn new(up: f32, down: f32, sr: f32) -> Self {
        Gesture {
            level: 0.0,
            up: 1.0 / (up.max(1e-3) * sr),
            down: 1.0 / (down.max(1e-3) * sr),
        }
    }

    /// 途中(`level`)から始める
    pub(crate) fn from(self, level: f32) -> Self {
        Gesture { level, ..self }
    }

    #[inline(always)]
    pub(crate) fn next(&mut self, on: bool) -> f32 {
        self.level = if on {
            (self.level + self.up).min(1.0)
        } else {
            (self.level - self.down).max(0.0)
        };
        // 角を丸める
        self.level * self.level * (3.0 - 2.0 * self.level)
    }
}

/// 自分の音の高さを聴いて直す。狙いの高さの基準の波と音を掛けて位相の進みを測り、ずれを少しずつ打ち消す
#[derive(Clone, Copy, Debug)]
struct Ear {
    /// 基準の波と、1 サンプルの回転
    osc: [f32; 2],
    turn: [f32; 2],
    /// 掛けた後の低域通過(2 段 × 実部・虚部)と係数
    s: [f32; 4],
    k: f32,
    angle: f32,
    /// 今の直し(セント)
    cents: f32,
}

impl Ear {
    #[inline(always)]
    fn listen(&mut self, x: f32) {
        let [c, s] = self.osc;
        let [tc, ts] = self.turn;
        self.osc = [c * tc - s * ts, s * tc + c * ts];
        let [i1, q1, i2, q2] = &mut self.s;
        *i1 += self.k * (x * c - *i1);
        *q1 += self.k * (x * s - *q1);
        *i2 += self.k * (*i1 - *i2);
        *q2 += self.k * (*q1 - *q2);
    }

    /// `w` は狙いの角周波数。`level` は鳴っているとみなす大きさ
    fn adjust(&mut self, w: f32, level: f32, trust: bool) {
        let [_, _, i, q] = self.s;
        let angle = q.atan2(i);
        let mut d = angle - self.angle;
        self.angle = angle;
        if d > 0.5 * TAU {
            d -= TAU;
        } else if d < -0.5 * TAU {
            d += TAU;
        }
        if trust && i * i + q * q > level * level {
            // 基準より位相が遅れていく = 高い。`d` は(基準 − 音)の進み
            let off = -d / (TICK as f32 * w) * 1731.0;
            // 低い音は聴き取るのにも直すのにも時間がかかる
            let k = TICK as f32 * (w / (9.0 * TAU)).min(self.k);
            self.cents =
                (self.cents - off.clamp(-200.0, 200.0) * k * 0.6).clamp(-EAR_RANGE, EAR_RANGE);
        }
        let (s, c) = w.sin_cos();
        self.turn = [c, s];
        // 長く鳴らしても大きさが変わらないように
        let n = 1.5 - 0.5 * (self.osc[0] * self.osc[0] + self.osc[1] * self.osc[1]);
        self.osc = self.osc.map(|v| v * n);
    }
}

/// 奏者が今出そうとしている音程
#[derive(Clone, Copy, Debug)]
pub(crate) struct Player {
    sr: f32,
    freq: f32,
    /// 書かれた音からのずれ(セント。レガートで前の音から 0 へ滑る)と寄せる速さ
    slide: f32,
    slide_k: f32,
    /// 自然なビブラート: 位相・速さの揺れ・始まるまでの経過(サンプル)
    phase: f32,
    age: f32,
    delay: f32,
    noise: Noise,
    /// 手の揺らぎ(音程・力。どちらも −1〜1 のあたり)
    sway: [f32; 2],
    ear: Ear,
    /// 今の周期(サンプル)と、次の計算までの 1 サンプルの動き
    pub period: f32,
    step: f32,
    left: u32,
    /// ビブラートの今の値(−1〜1 × 深さ)。強さの揺れに使う
    pub swing: f32,
}

/// 自然なビブラート: 深さ(セント)と速さ(Hz)
#[derive(Clone, Copy, Debug)]
pub(crate) struct Vibrato {
    pub cents: f32,
    pub hz: f32,
}

impl Player {
    /// `delay` はビブラートが始まるまで(秒)
    pub(crate) fn new(freq: f32, delay: f32, seed: u32, sr: f32) -> Self {
        let mut noise = Noise::new(freq.to_bits() ^ seed);
        let phase = 0.1 * noise.next();
        let delay = delay * (1.0 + 0.25 * noise.next()) * sr;
        let sway = [0.4 * noise.next(), 0.4 * noise.next()];
        let w = TAU * freq / sr;
        Player {
            sr,
            freq,
            slide: 0.0,
            slide_k: 0.0,
            phase,
            age: 0.0,
            delay,
            noise,
            sway,
            ear: Ear {
                osc: [1.0, 0.0],
                turn: [w.cos(), w.sin()],
                s: [0.0; 4],
                k: Self::ear_speed(w, sr),
                angle: 0.0,
                cents: 0.0,
            },
            period: sr / freq,
            step: 0.0,
            left: 0,
            swing: 0.0,
        }
    }

    /// 耳の低域通過の係数: 音の高さの 1/6(12〜60Hz)
    fn ear_speed(w: f32, sr: f32) -> f32 {
        (w / 6.0).clamp(TAU * 8.0 / sr, TAU * 60.0 / sr)
    }

    pub(crate) fn freq(&self) -> f32 {
        self.freq
    }

    /// 鳴らしたまま次の音へ移る。`secs` は指・スライドが届くまで
    pub(crate) fn glide_to(&mut self, freq: f32, secs: f32) {
        let now = self.slide + 1200.0 * (self.freq / freq).log2();
        self.slide = now.clamp(-4800.0, 4800.0);
        // 3 回分の時定数で届く
        self.slide_k = 1.0 - (-3.0 * TICK as f32 / (secs.max(1e-3) * self.sr)).exp();
        self.freq = freq;
        self.ear.k = Self::ear_speed(TAU * freq / self.sr, self.sr);
        // つないだ音も、しばらくはまっすぐ
        self.age = self.age.min(0.4 * self.delay);
    }

    /// 今鳴らしている高さ(滑り・ビブラートを含む。Hz)
    pub(crate) fn sounding(&self) -> f32 {
        self.sr / self.period
    }

    /// 狙いの高さの波(−1〜1。奏者が頭の中で鳴らしている音)
    #[inline(always)]
    pub(crate) fn tone(&self) -> f32 {
        self.ear.osc[1]
    }

    /// 弓・息の強さの揺らぎ(−1〜1 のあたり)
    pub(crate) fn force_sway(&self) -> f32 {
        self.sway[1]
    }

    /// 1 サンプル進める。`heard` は鳴っている音(直前の値)、`level` は鳴っているとみなす大きさ。
    /// 計算し直したとき true
    #[inline(always)]
    pub(crate) fn step(
        &mut self,
        heard: f32,
        level: f32,
        trust: bool,
        vib: Vibrato,
        expr: &mut PitchExpr,
        ratio: &mut f32,
    ) -> bool {
        self.ear.listen(heard);
        if expr.is_active() {
            *ratio = expr.next_ratio(self.sr);
        }
        if self.left == 0 {
            self.tick(level, trust, vib, expr, *ratio);
            self.left = TICK - 1;
            true
        } else {
            self.left -= 1;
            self.period += self.step;
            false
        }
    }

    fn tick(&mut self, level: f32, trust: bool, vib: Vibrato, expr: &PitchExpr, ratio: f32) {
        let dt = TICK as f32 / self.sr;
        self.age += TICK as f32;
        self.slide -= self.slide * self.slide_k;
        if self.slide.abs() < 0.05 {
            self.slide = 0.0;
        }
        // 手の揺らぎ(約 0.4 秒の時定数の、ゆっくりした乱れ)
        let k = dt / 0.4;
        for s in &mut self.sway {
            *s = (*s + k * (45.0 * self.noise.next() - *s)).clamp(-1.5, 1.5);
        }
        // 書かれたビブラート・描いた音程があれば、そちらに任せる
        let depth = if expr.has_vibrato() {
            0.0
        } else {
            ((self.age - self.delay) / (0.35 * self.sr)).clamp(0.0, 1.0)
        };
        self.phase = (self.phase + vib.hz * (1.0 + 0.06 * self.sway[1]) * dt).fract();
        self.swing = depth * (TAU * self.phase).sin();
        let wanted = self.slide + vib.cents * self.swing + 1.5 * self.sway[0];
        let hz = self.freq * ratio * 2.0_f32.powf(wanted / 1200.0);
        self.ear.adjust(TAU * hz / self.sr, level, trust);
        let to = self.sr / (hz * 2.0_f32.powf(self.ear.cents / 1200.0));
        // 線の読む場所が書く場所に追いつきそうな速さでは動かさない(下へ大きく跳ぶつなぎで音が裂けないように)
        self.step = ((to - self.period) / TICK as f32).clamp(-MAX_STEP, MAX_STEP);
        if self.age <= TICK as f32 {
            self.period = to;
            self.step = 0.0;
        }
        self.period += self.step;
    }

    #[cfg(test)]
    pub(crate) fn ear_cents(&self) -> f32 {
        self.ear.cents
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lerp_stays_between_its_ends() {
        // 定理 10.5
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            let v = lerp(-0.8, 0.5, t);
            assert!((-0.8..=0.5).contains(&v), "{t}: {v}");
        }
        assert_eq!((lerp(2.0, 3.0, 0.0), lerp(2.0, 3.0, 1.0)), (2.0, 3.0));
    }

    /// 鳴る高さが狙いから外れる「楽器」(周期に比例してずれる)を、耳が合わせる
    #[test]
    fn the_ear_brings_a_detuned_instrument_into_tune() {
        let sr = 48_000.0;
        for (freq, off) in [
            (55.0f32, 25.0f32),
            (220.0, -40.0),
            (880.0, 60.0),
            (2200.0, -30.0),
        ] {
            let mut p = Player::new(freq, 9.0, 3, sr);
            let mut expr = PitchExpr::new(glaux_core::Articulation::Normal, sr);
            let (mut ph, mut x, mut ratio) = (0.0f32, 0.0, 1.0);
            let vib = Vibrato {
                cents: 0.0,
                hz: 5.0,
            };
            for _ in 0..(1.5 * sr) as usize {
                p.step(x, 0.01, true, vib, &mut expr, &mut ratio);
                ph = (ph + 2.0_f32.powf(off / 1200.0) / p.period).fract();
                // 倍音の多い波でも
                x = (TAU * ph).sin() + 0.8 * (2.0 * TAU * ph).sin() + 0.1;
            }
            assert!(
                (p.ear_cents() + off).abs() < 4.0,
                "{freq}: {}",
                p.ear_cents()
            );
        }
    }
}
