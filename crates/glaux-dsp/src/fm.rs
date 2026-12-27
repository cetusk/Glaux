//! FM シンセ `fm`(2 オペレーター + フィードバック。DX 系の基本形)。
//!
//! モジュレーター(周波数 = キャリア × ratio)でキャリアの位相を揺らす。変調の深さ(index)に
//! 専用の減衰を持たせると、鳴り始めだけ倍音が多く・すぐ丸くなる音(エレピ・ベル・マレット)が作れる。
//! 整数比は楽器らしい倍音、非整数比(例 3.5、1.41)は金属的・鐘のような非調和な響きになる。
//! 減算式(subtractive)では作れない音色の担当。
//!
//! 声ごとのモジュレーター(mod1 / mod2。[`crate::tone`])で音程・音量・変調の深さを揺らせる。変調の深さを
//! 揺らすと倍音が開いたり閉じたりして、FM のワブル・グロウルになる。深さが全部 0 なら計算ごと省く。
//!
//! 変調が深いと側帯波がナイキストを超えて折り返すので、発振は 2 倍のレートで回して戻す(ハーフバンド)。
//!
//! RT セーフ: 値型のみでアロケーションなし。

use crate::sine::{frac, sin};
use crate::tone::{mod_amp, mods_active, ModParams, ModVoice, Ramp, MOD_CTRL};
use glaux_core::Articulation;

/// まとめて作る長さ(サンプル)
const PIECE: usize = 32;

/// 声ごとのモジュレーターの行き先(つまみの名前は `mod1_<行き先>`)
pub const MOD_DEST_NAMES: [&str; 3] = ["pitch", "amp", "index"];
/// 変調の深さ(index)の上限
pub const MAX_INDEX: f32 = 12.0;
/// 深さ 1 で変調の深さが動く幅(index の単位)
const MOD_INDEX_SPAN: f32 = 6.0;

/// 焼き込み済みパラメータ(1 トラック分)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FmParams {
    /// モジュレーターの周波数比(キャリアに対する)
    pub ratio: f32,
    /// 変調の深さの最大値(ラジアン相当。0 = 正弦波)
    pub index: f32,
    /// 変調の深さが残る分まで減る時間(秒。この時間でほぼ落ち着く)
    pub index_decay: f32,
    /// 減った後に残る変調の深さ(index に対する割合)
    pub index_sustain: f32,
    /// モジュレーターの自己フィードバック 0..=1(上げるとノコギリ波寄りのざらつき)
    pub feedback: f32,
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    /// リニアゲイン(dB から変換済み)
    pub gain: f32,
    /// 声ごとのモジュレーター([`MOD_DEST_NAMES`]。深さが全部 0 なら掛からない)
    pub mods: [ModParams; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct FmVoice {
    freq: f32,
    car_phase: f32,
    mod_phase: f32,
    /// 直前 2 サンプルのモジュレーター出力の平均(フィードバック用。発振を抑える)
    fb_hist: [f32; 2],
    /// 変調の深さの包絡(1 → index_sustain)
    mod_env: f32,
    /// 振幅の包絡
    amp_env: f32,
    stage: Stage,
    vel: f32,
    /// ベロシティで変わる変調の深さの倍率(強く弾くと明るい)
    index_scale: f32,
    decay_mul: f32,
    pub(crate) expr: crate::expr::PitchExpr,
    /// 2 倍のレートから戻すハーフバンド
    hb: crate::oversample::Halfband,
    sample_rate: f32,
    mods: ModVoice,
    /// 揺れを次に求め直すまでの残り(サンプル)と、もう求めたか
    mod_left: u32,
    mod_started: bool,
    /// 今の揺れ: 音程の倍率・音量の倍率・変調の深さに足す分
    mod_pitch: f32,
    mod_amp: Ramp,
    mod_index: Ramp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Attack,
    Decay,
    Release,
}

impl FmVoice {
    pub fn start(
        p: &FmParams,
        freq: f32,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
    ) -> Self {
        Self::start_seeded(p, freq, vel, articulation, sample_rate, freq.to_bits())
    }

    /// モジュレーターの乱数の形の種を渡して鳴らす
    pub fn start_seeded(
        p: &FmParams,
        freq: f32,
        vel: f32,
        articulation: Articulation,
        sample_rate: f32,
        seed: u32,
    ) -> Self {
        let (vel, decay_mul) = match articulation {
            Articulation::Accent => ((vel * 1.3).min(1.0), 1.0),
            // ミュート: 減衰を速く
            Articulation::PalmMute => (vel, 0.25),
            _ => (vel, 1.0),
        };
        let mut mods = ModVoice::new(seed);
        mods.start(&p.mods);
        FmVoice {
            freq,
            car_phase: 0.0,
            mod_phase: 0.0,
            fb_hist: [0.0; 2],
            mod_env: 1.0,
            amp_env: 0.0,
            stage: Stage::Attack,
            vel,
            index_scale: 0.4 + 0.6 * vel,
            decay_mul,
            expr: crate::expr::PitchExpr::new(articulation, sample_rate),
            hb: Default::default(),
            sample_rate,
            mods,
            mod_left: 0,
            mod_started: false,
            mod_pitch: 1.0,
            mod_amp: Ramp::new(1.0),
            mod_index: Ramp::new(0.0),
        }
    }

    /// レガートで次の音へ移る: 発音し直さず(エンベロープ・波の位相・フィルタはそのまま)高さだけを変える。
    /// 音程の表現(奏法のビブラートなど)は次の音のものにする
    pub fn glide_to(
        &mut self,
        freq: f32,
        articulation: glaux_core::Articulation,
        sample_rate: f32,
    ) {
        self.freq = freq;
        self.expr = crate::expr::PitchExpr::new(articulation, sample_rate);
    }

    pub fn note_off(&mut self) {
        self.stage = Stage::Release;
    }

    /// レガート: 立ち上がりを飛ばして、鳴り続けている状態(サスティン。減衰しきる音は 0.35、
    /// 変調の深さも落ち着いた値)から始める
    pub fn skip_attack(&mut self, p: &FmParams) {
        self.amp_env = p.sustain.clamp(0.35, 1.0);
        self.mod_env = p.index_sustain;
        self.stage = Stage::Decay;
    }

    pub fn finished(&self) -> bool {
        self.stage == Stage::Release && self.amp_env < 1e-4
    }

    /// `out` をまとめて作る(`stop` なら鳴り終わる手前で止める)。返り値は作ったサンプル数
    pub fn render_block(&mut self, p: &FmParams, out: &mut [f32], stop: bool) -> usize {
        let mut done = 0;
        if !mods_active(&p.mods) {
            for part in out.chunks_mut(PIECE) {
                let n = self.piece::<false>(p, part, stop);
                done += n;
                if n < part.len() {
                    break;
                }
            }
            // 揺れは掛かっていないが、曲の位置は進める(途中で掛け始めても拍に合うように)
            let mut n = done as u32;
            while n > 0 {
                self.refresh_mods(p);
                let k = n.min(self.mod_left);
                self.mod_left -= k;
                n -= k;
            }
            return done;
        }
        // 揺れを求め直すまでの間をまとめて作る
        while done < out.len() {
            if stop && self.finished() {
                break;
            }
            self.refresh_mods(p);
            let want = (self.mod_left as usize).min(PIECE).min(out.len() - done);
            let n = self.piece::<true>(p, &mut out[done..done + want], stop);
            self.mod_left -= n as u32;
            done += n;
            if n < want {
                break;
            }
        }
        done
    }

    /// 区間([`MOD_CTRL`] サンプル)の頭なら、揺れを求め直す
    #[inline]
    fn refresh_mods(&mut self, p: &FmParams) {
        if self.mod_left > 0 {
            return;
        }
        self.mod_left = MOD_CTRL;
        let (mut semi, mut amp, mut index) = (0.0f32, 1.0f32, 0.0f32);
        let dt = MOD_CTRL as f32 / self.sample_rate;
        self.mods.advance(&p.mods, dt, |v, d| {
            semi += v * d[0] * 12.0;
            amp *= mod_amp(v, d[1]);
            index += v * d[2] * MOD_INDEX_SPAN;
        });
        self.mod_pitch = if semi == 0.0 {
            1.0
        } else {
            2f32.powf(semi / 12.0)
        };
        let first = !self.mod_started;
        self.mod_amp.aim(amp, first);
        self.mod_index.aim(index, first);
        self.mod_started = true;
    }

    /// 1 サンプル作る([`Self::render_block`] の 1 サンプル版)
    pub fn next(&mut self, p: &FmParams) -> f32 {
        let mut out = [0.0];
        self.render_block(p, &mut out, false);
        out[0]
    }

    /// [`PIECE`] サンプルまでをまとめて作る。包絡 → 位相 → モジュレーター → キャリア → 戻すフィルタの順に、
    /// それぞれを通しで計算する(前のサンプルを待つのは包絡・位相・フィルタだけで、重い正弦はベクトル化される)。
    /// `MOD` は声ごとのモジュレーターを掛けるか(掛けないなら、その分の計算はコードごと消える)
    fn piece<const MOD: bool>(&mut self, p: &FmParams, out: &mut [f32], stop: bool) -> usize {
        let sr = self.sample_rate;
        // 揺れの区間の中の位置(掛けないときは使わない)
        let at = MOD_CTRL.saturating_sub(self.mod_left);
        // ---- 包絡。「その時間でほぼ消える(-60dB)」係数は、つまみが変わらない間は同じ ----
        let attack = 1.0 / (p.attack.max(0.0005) * sr);
        let decay = (6.9 / ((p.decay * self.decay_mul).max(0.005) * sr)).min(1.0);
        let release = (6.9 / ((p.release * self.decay_mul).max(0.005) * sr)).min(1.0);
        // 変調の深さの包絡(1 → sustain へ指数で。index_decay でほぼ落ち着く)
        let mcoef = (3.0 / ((p.index_decay * self.decay_mul).max(0.002) * sr)).min(1.0);
        let mut amp = [0.0f32; PIECE];
        let mut index = [0.0f32; PIECE];
        let mut n = out.len().min(PIECE);
        for (k, (amp, index)) in amp.iter_mut().zip(&mut index).take(n).enumerate() {
            if stop && self.finished() {
                n = k;
                break;
            }
            // 振幅の包絡(attack は線形、decay / release は指数)
            match self.stage {
                Stage::Attack => {
                    self.amp_env += attack;
                    if self.amp_env >= 1.0 {
                        self.amp_env = 1.0;
                        self.stage = Stage::Decay;
                    }
                }
                Stage::Decay => self.amp_env += (p.sustain - self.amp_env) * decay,
                Stage::Release => self.amp_env -= self.amp_env * release,
            }
            self.mod_env += (p.index_sustain - self.mod_env) * mcoef;
            if MOD {
                let i = at + k as u32;
                *amp = self.amp_env * self.mod_amp.at(i);
                *index = (p.index * self.mod_env + self.mod_index.at(i)).clamp(0.0, MAX_INDEX)
                    * self.index_scale;
            } else {
                *amp = self.amp_env;
                *index = p.index * self.mod_env * self.index_scale;
            }
        }

        // ---- 位相。発振は 2 倍のレートで回す(深い変調の折り返しを抑える) ----
        let rate = sr * 2.0;
        let tau = std::f32::consts::TAU;
        let mut car = [0.0f32; PIECE * 2];
        let mut modu = [0.0f32; PIECE * 2];
        let (mut cp, mut mp) = (self.car_phase, self.mod_phase);
        let bent = self.expr.is_active();
        let base = if MOD {
            self.freq * self.mod_pitch
        } else {
            self.freq
        };
        let mut f = base;
        let (mut ci, mut mi) = (f / rate, f * p.ratio / rate);
        for (c, m) in car
            .chunks_exact_mut(2)
            .zip(modu.chunks_exact_mut(2))
            .take(n)
        {
            if bent {
                f = base * self.expr.next_ratio(sr);
                (ci, mi) = (f / rate, f * p.ratio / rate);
            }
            for (c, m) in c.iter_mut().zip(m) {
                *c = tau * cp;
                *m = tau * mp;
                cp = frac(cp + ci);
                mp = frac(mp + mi);
            }
        }
        (self.car_phase, self.mod_phase) = (cp, mp);
        let (car, modu) = (&mut car[..n * 2], &mut modu[..n * 2]);

        // ---- モジュレーター。自分を揺らす分があるときだけ、前の結果を待って 1 つずつ ----
        if p.feedback == 0.0 {
            for m in modu.iter_mut() {
                *m = sin(*m);
            }
            if n > 0 {
                self.fb_hist = [modu[n * 2 - 2], modu[n * 2 - 1]];
            }
        } else {
            for m in modu.iter_mut() {
                let fb = p.feedback * 0.5 * (self.fb_hist[0] + self.fb_hist[1]);
                *m = sin(*m + fb * std::f32::consts::PI);
                self.fb_hist = [self.fb_hist[1], *m];
            }
        }
        // ---- キャリア ----
        for ((c, m), index) in car
            .chunks_exact_mut(2)
            .zip(modu.chunks_exact(2))
            .zip(&index)
        {
            c[0] += index * m[0];
            c[1] += index * m[1];
        }
        for c in car.iter_mut() {
            *c = sin(*c);
        }
        for ((out, c), amp) in out[..n].iter_mut().zip(car.chunks_exact(2)).zip(&amp) {
            *out = self.hb.down(c[0], c[1]) * amp * self.vel * p.gain;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> FmParams {
        FmParams {
            ratio: 1.0,
            index: 3.0,
            index_decay: 0.3,
            index_sustain: 0.2,
            feedback: 0.0,
            attack: 0.002,
            decay: 1.0,
            sustain: 0.5,
            release: 0.2,
            gain: 0.5,
            mods: Default::default(),
        }
    }

    fn render(p: &FmParams, n: usize) -> Vec<f32> {
        let mut v = FmVoice::start(p, 220.0, 0.8, Articulation::Normal, 48_000.0);
        (0..n).map(|_| v.next(p)).collect()
    }

    /// 零交差の数から、ざっくり高い倍音の多さを測る
    fn crossings(x: &[f32]) -> usize {
        x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    #[test]
    fn index_zero_is_a_sine_and_modulation_adds_brightness() {
        let mut sine = params();
        sine.index = 0.0;
        let s = render(&sine, 4800);
        // 0.1 秒で 220Hz ≈ 22 周期
        assert!((crossings(&s) as i32 - 22).abs() <= 1, "{}", crossings(&s));
        let mut bright = params();
        bright.index = 8.0;
        bright.ratio = 1.0;
        bright.index_sustain = 1.0;
        let b = render(&bright, 4800);
        assert!(crossings(&b) > crossings(&s) + 5, "変調で倍音が増える");
    }

    #[test]
    fn modulation_decays_like_an_electric_piano() {
        // 鳴り始めは明るく、後半は丸くなる(変調の深さが減る)
        let p = params();
        let x = render(&p, 48_000);
        let head = crossings(&x[..2400]);
        let tail = crossings(&x[43_200..45_600]);
        assert!(head > tail, "{head} vs {tail}");
    }

    #[test]
    fn releases_and_finishes() {
        let p = params();
        let mut v = FmVoice::start(&p, 440.0, 1.0, Articulation::Normal, 48_000.0);
        for _ in 0..4800 {
            v.next(&p);
        }
        v.note_off();
        for _ in 0..48_000 {
            v.next(&p);
        }
        assert!(v.finished());
    }
}
