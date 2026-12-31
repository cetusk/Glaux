//! `acoustic_bow` と `acoustic_wind` の試験で使う、鳴らし方と測り方。

use crate::{bake_instrument, AcousticPatch, AcousticStage, InstrumentParams, VoiceState};
use glaux_core::{Articulation, Device, ParamValue};
use std::f32::consts::TAU;

pub(crate) const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

pub(crate) fn params(inst: &str, model: &str, knobs: &[(&str, f64)]) -> InstrumentParams {
    let mut d = Device::builtin(inst);
    d.params
        .insert("model".into(), ParamValue::Enum(model.into()));
    let specs = crate::instrument_params(inst).unwrap();
    for (k, v) in knobs {
        assert!(specs.iter().any(|s| s.name == *k), "{k}");
        d.params.insert((*k).into(), ParamValue::Float(*v));
    }
    bake_instrument(Some(&d)).1
}

pub(crate) fn hz(key: u8) -> f32 {
    440.0 * 2.0_f32.powf((key as f32 - 69.0) / 12.0)
}

/// 1 音(か、`slur` の時刻に次の高さへつなぐ 1 声)を鳴らす
pub(crate) struct Play<'a> {
    pub p: &'a InstrumentParams,
    pub key: u8,
    pub vel: f32,
    pub art: Articulation,
    pub hold: f32,
    pub secs: f32,
    pub slur: &'a [(f32, u8)],
}

impl<'a> Play<'a> {
    pub fn new(p: &'a InstrumentParams, key: u8, vel: f32) -> Self {
        Play {
            p,
            key,
            vel,
            art: Articulation::Normal,
            hold: 99.0,
            secs: 1.0,
            slur: &[],
        }
    }

    pub fn voice(&self) -> VoiceState {
        VoiceState::start_variant(self.p, hz(self.key), self.key, self.vel, self.art, SR, 1)
    }

    /// 声だけの音(2 か所の平均)
    pub fn dry(&self) -> Vec<f32> {
        self.run(false).0
    }

    /// 録った音(左, 右)
    pub fn wet(&self) -> (Vec<f32>, Vec<f32>) {
        let (m, s) = self.run(true);
        let l = m.iter().zip(&s).map(|(m, s)| m + s).collect();
        (l, m.iter().zip(&s).map(|(m, s)| m - s).collect())
    }

    fn run(&self, studio: bool) -> (Vec<f32>, Vec<f32>) {
        let n = (self.secs * SR) as usize;
        let (mut m, mut s) = (vec![0.0; n], vec![0.0; n]);
        let mut v = self.voice();
        let mut stage = AcousticStage::new(SR);
        let patch = AcousticPatch::of(self.p).unwrap();
        let (mut slur, mut on) = (self.slur.iter().peekable(), true);
        for (i, (m, s)) in m.chunks_mut(BLOCK).zip(s.chunks_mut(BLOCK)).enumerate() {
            let t = (i * BLOCK) as f32 / SR;
            if let Some((_, key)) = slur.next_if(|(at, _)| *at <= t) {
                assert!(v.can_glide());
                v.glide_to(hz(*key), Articulation::Legato, SR);
            }
            if on && t >= self.hold {
                v.note_off();
                on = false;
            }
            v.render_block(self.p, m, s, false);
            if studio {
                stage.follow(patch, 0.0, 0);
                stage.process_block(m, s);
            }
        }
        (m, s)
    }
}

pub(crate) fn cut(x: &[f32], a: f32, b: f32) -> &[f32] {
    &x[(a * SR) as usize..((b * SR) as usize).min(x.len())]
}

pub(crate) fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

pub(crate) fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

/// 狙いの高さ `f` からのずれ(セント)。自己相関の、いちばん短い強い山。上や下の倍音で鳴っていれば大きく外れる
pub(crate) fn off_tune(x: &[f32], f: f32) -> f64 {
    let ac = |lag: usize, n: usize| -> f64 {
        let n = n.min(x.len() - lag);
        let (mut s, mut a, mut b) = (0.0f64, 1e-20f64, 1e-20f64);
        for (u, v) in x[..n].iter().zip(&x[lag..lag + n]) {
            let (u, v) = (*u as f64, *v as f64);
            s += u * v;
            a += u * u;
            b += v * v;
        }
        s / (a * b).sqrt()
    };
    let p = SR / f;
    let len = (12.0 * p) as usize;
    let (from, to) = ((0.3 * p) as usize, (3.2 * p) as usize);
    let c: Vec<f64> = (from..=to).map(|lag| ac(lag, len)).collect();
    let best = c.iter().fold(0.0f64, |m, v| m.max(*v));
    let first = (1..c.len() - 1)
        .find(|i| c[*i] > 0.93 * best && c[*i] >= c[i - 1] && c[*i] >= c[i + 1])
        .unwrap_or(1);
    // 長い遅れの山までたどって細かく測る
    let mut lag = (from + first) as f64;
    let mut n = 1.0;
    let fine = |near: f64| {
        let r = (0.03 * p as f64).max(2.0);
        let at = ((near - r) as usize..=(near + r) as usize)
            .max_by(|a, b| ac(*a, 9600).total_cmp(&ac(*b, 9600)))
            .unwrap();
        let [a, b, c] = [ac(at - 1, 9600), ac(at, 9600), ac(at + 1, 9600)];
        at as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)
    };
    lag = fine(lag);
    while lag * 2.0 < 0.1 * SR as f64 {
        lag = fine(lag * 2.0);
        n *= 2.0;
    }
    1200.0 * (SR as f64 * n / lag / f as f64).log2()
}

/// 倍音 `k` の大きさ(窓を掛けた 1 点の変換)
pub(crate) fn partial(x: &[f32], f: f32, k: usize) -> f32 {
    let w = (TAU * f * k as f32 / SR) as f64;
    let n = x.len() as f64;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let i = i as f64;
        let win = 0.5 - 0.5 * (std::f64::consts::TAU * i / n).cos();
        re += *v as f64 * win * (w * i).cos();
        im += *v as f64 * win * (w * i).sin();
    }
    ((re * re + im * im).sqrt() * 4.0 / n) as f32
}

pub(crate) fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// 倍音 5〜16 番の、1〜4 番に対する大きさ(dB)
pub(crate) fn shine(x: &[f32], f: f32) -> f32 {
    let sum = |r: std::ops::RangeInclusive<usize>| {
        r.filter(|k| f * (*k as f32) < 0.45 * SR)
            .map(|k| partial(x, f, k).powi(2))
            .sum::<f32>()
            .sqrt()
    };
    db(sum(5..=16) / sum(1..=4))
}

/// 隣のサンプルとの差の最大
pub(crate) fn step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

/// 全部のつまみを端から端へ乱暴に動かしながら 10 秒弾き続ける(つなぎ・弾き直し・離すを混ぜる)。
/// 声と録った音の最大を返す(有限でなければ止まる)
pub(crate) fn torture(inst: &str, model: &str, seed: u32) -> (f32, f32) {
    let mut p = params(inst, model, &[]);
    let specs = crate::instrument_params(inst).unwrap();
    let mut rng = seed.wrapping_mul(0x9e37_79b9) | 1;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        (rng >> 8) as f32 / (1u32 << 24) as f32
    };
    let mut v = VoiceState::start_variant(&p, 220.0, 57, 1.0, Articulation::Accent, SR, seed);
    let mut stage = AcousticStage::new(SR);
    let (mut m, mut s) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let (mut dry, mut wet) = (0.0f32, 0.0f32);
    for block in 0..(10.0 * SR) as usize / BLOCK {
        if block % 9 == 0 {
            for spec in specs {
                let glaux_core::ParamRange::Float { min, max, .. } = spec.range else {
                    continue;
                };
                // 両端が多い
                let t = (1.6 * next() - 0.3).clamp(0.0, 1.0);
                if spec.name != "gain_db" && spec.name != "distance_m" {
                    assert!(p.set_continuous(spec.name, min as f32 + t * (max - min) as f32));
                }
            }
        }
        if block % 47 == 46 {
            // 音域の外まで
            let f = 15.0 * 2.0_f32.powf(10.0 * next());
            match (4.0 * next()) as u32 {
                0 => v.note_off(),
                1 | 2 if v.can_glide() => assert!(v.glide_to(f, Articulation::Legato, SR)),
                _ => {
                    let art = [
                        Articulation::Accent,
                        Articulation::Harmonic,
                        Articulation::PalmMute,
                    ][(3.0 * next()) as usize % 3];
                    v = VoiceState::start_variant(&p, f, 60, next(), art, SR, block as u32);
                }
            }
        }
        v.render_block(&p, &mut m, &mut s, false);
        assert!(m.iter().chain(&s).all(|x| x.is_finite()), "{model}");
        dry = dry.max(peak(&m)).max(peak(&s));
        stage.follow(AcousticPatch::of(&p).unwrap(), 0.0, 0);
        stage.process_block(&mut m, &mut s);
        assert!(m.iter().chain(&s).all(|x| x.is_finite()), "{model}");
        wet = wet.max(peak(&m)).max(peak(&s));
    }
    (dry, wet)
}
