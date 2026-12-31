//! 音源のブロック生成の試験で使う、内蔵の全音源 × いろいろなつまみの組(決まった乱数で作る)。

// 試験のファイルごとに使う部品が違う
#![allow(dead_code)]

use glaux_core::{Articulation, CurveShape, Device, ParamMap, ParamRange, ParamValue};
use glaux_dsp::{
    bake_granular, bake_instrument, bake_sampler, bake_sf2, instrument_params, InstrumentParams,
    PitchCurve, SampleData, VibratoSpec, VoiceState, Wave, Zone, ZoneEnv, ZoneMod, ZonePlay,
};
use std::sync::Arc;

pub const SR: f32 = 48_000.0;
/// 1 音の長さと、離す位置(サンプル)
pub const LEN: usize = 14_000;
pub const OFF: usize = 9_001;

pub struct Rng(pub u32);
impl Rng {
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next() * n as f32) as usize).min(n - 1)
    }
}

/// 鳴らす 1 音
pub struct Case {
    pub name: String,
    pub params: InstrumentParams,
    pub pitch: u8,
    pub vel: f32,
    pub art: Articulation,
    pub curve: bool,
    pub vibrato: bool,
    pub seed: u32,
}

impl Case {
    pub fn start(&self) -> VoiceState {
        let freq = 440.0 * 2f32.powf((self.pitch as f32 - 69.0) / 12.0);
        let mut v = VoiceState::start_variant(
            &self.params,
            freq,
            self.pitch,
            self.vel,
            self.art,
            SR,
            self.seed,
        );
        if self.curve {
            v.set_curve(&PitchCurve::from_shaped(&[
                (0.0, -300.0, CurveShape::Linear),
                (2_000.0, 0.0, CurveShape::Linear),
                (5_000.0, 700.0, CurveShape::Linear),
            ]));
        }
        if self.vibrato {
            v.set_vibrato(&VibratoSpec {
                cents: 40.0,
                rate: 5.0,
                rate_end: 7.0,
                delay: 1_000.0,
                fade_in: 1_000.0,
                fade_out: 500.0,
                len: 8_000.0,
            });
        }
        v
    }
}

/// つまみを乱数で決める(`k` が 0 なら既定のまま)
fn random_params(name: &str, k: usize, rng: &mut Rng) -> ParamMap {
    let mut m = ParamMap::new();
    if k == 0 {
        return m;
    }
    for spec in instrument_params(name).unwrap_or(&[]) {
        // 半分ほどは既定のまま(どの組でも全部のつまみが動いていると、既定の近道を通らない)
        if rng.next() < 0.5 {
            continue;
        }
        let v = match &spec.range {
            ParamRange::Float { min, max, skew, .. } => {
                let x = rng.next() as f64;
                let x = skew.map_or(x, |s| x.powf(1.0 / s));
                ParamValue::Float(*min + (*max - *min) * x)
            }
            ParamRange::Enum { choices: [], .. } => continue,
            ParamRange::Enum { choices, .. } => {
                ParamValue::Enum(choices[rng.below(choices.len())].into())
            }
            ParamRange::Bool { .. } => ParamValue::Bool(rng.next() < 0.5),
            ParamRange::Int { min, max, .. } => {
                ParamValue::Float((*min + rng.below((*max - *min + 1) as usize) as i64) as f64)
            }
        };
        m.insert(spec.name.into(), v);
    }
    m
}

fn wave(n: usize, f: f32) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f32 / SR * std::f32::consts::TAU * f;
            0.4 * t.sin() + 0.2 * (t * 5.3).sin() + 0.1 * (t * 17.1).sin()
        })
        .collect()
}

fn zones(k: usize, rng: &mut Rng) -> Vec<Zone> {
    let mut out = Vec::new();
    for j in 0..1 + k % 4 {
        let n = [40_000, 9_000, 3_000][rng.below(3)];
        let data = Wave::from_f32(&wave(n, 220.0 * (j + 1) as f32), 44_100.0);
        data.prepare_mips(rng.below(5));
        let plain = k == 0 || rng.next() < 0.3;
        let looped = rng.next() < 0.6;
        out.push(Zone {
            key_lo: 0,
            key_hi: 127,
            vel_lo: 0,
            vel_hi: 127,
            start: rng.below(200),
            end: n - rng.below(300),
            data: Arc::new(data),
            loop_range: looped.then(|| (500.0, 500.0 + 700.5 + rng.below(1500) as f64)),
            loop_until_release: rng.next() < 0.4,
            root: 55.0 + rng.below(20) as f32,
            gain: 0.3 + rng.next(),
            env: ZoneEnv {
                attack: rng.next() * 0.05,
                hold: rng.next() * 0.03,
                decay: 0.05 + rng.next() * 0.6,
                sustain: [0.0, 0.4, 1.0][rng.below(3)],
                release: 0.02 + rng.next() * 0.2,
            },
            modu: if plain {
                ZoneMod::default()
            } else {
                ZoneMod {
                    cutoff_hz: 300.0 + rng.next() * 14_000.0,
                    q_db: rng.next() * 20.0,
                    vib_to_pitch: rng.next() * 60.0,
                    mod_to_pitch: rng.next() * 30.0,
                    mod_to_filter: rng.next() * 2_000.0,
                    env_to_pitch: rng.next() * 100.0,
                    env_to_filter: rng.next() * 3_000.0,
                    env_decay: 0.1,
                    env_sustain: 0.3,
                    env_release: 0.1,
                    ..ZoneMod::default()
                }
            },
            play: ZonePlay {
                one_shot: rng.next() < 0.2,
                veltrack: (rng.next() < 0.3).then_some(0.8),
                ..ZonePlay::default()
            },
            cc: None,
        });
    }
    out
}

/// 全音源 × `variants` 通り(0 番目は既定のつまみ)
pub fn cases(variants: usize) -> Vec<Case> {
    let arts = [
        Articulation::Normal,
        Articulation::Vibrato,
        Articulation::Accent,
        Articulation::PalmMute,
        Articulation::Bend,
        Articulation::Staccato,
    ];
    let sample = Arc::new(SampleData::stereo(
        &wave(30_000, 220.0),
        &wave(30_000, 331.0),
        44_100.0,
    ));
    sample.prepare_mips();
    let mut out = Vec::new();
    let names = [
        "subtractive",
        "wavetable",
        "fm",
        "fm4",
        "additive",
        "pluck",
        "drum",
        "sampler",
        "granular",
        "sf2",
        "acoustic_string",
        "acoustic_bow",
        "acoustic_wind",
        "acoustic_perc",
    ];
    for (ni, name) in names.into_iter().enumerate() {
        let mut rng = Rng(0x1234_5678 ^ ((ni as u32 + 1).wrapping_mul(0x9e37_79b9)));
        for k in 0..variants {
            let map = random_params(name, k, &mut rng);
            let params = match name {
                "sampler" => InstrumentParams::Sampler(bake_sampler(&map, sample.clone(), SR)),
                "granular" => InstrumentParams::Granular(bake_granular(&map, Some(sample.clone()))),
                "sf2" => {
                    let z = zones(k, &mut rng);
                    InstrumentParams::Sf2(bake_sf2(&map, Arc::new(z)))
                }
                _ => {
                    let mut d = Device::builtin(name);
                    d.params = map;
                    bake_instrument(Some(&d)).1
                }
            };
            out.push(Case {
                name: format!("{name} {k}"),
                params,
                pitch: if name == "drum" {
                    35 + (k % 47) as u8
                } else {
                    [60, 36, 84, 72, 48, 100][k % 6]
                },
                vel: 0.3 + 0.7 * rng.next(),
                art: arts[k % arts.len()],
                curve: k % 5 == 3,
                vibrato: k % 7 == 5,
                seed: (k as u32) << 16 | k as u32,
            });
        }
    }
    out
}

/// 1 サンプルずつ鳴らした音(中央, 左右の差)。鳴り終わったら止める
pub fn one_by_one(c: &Case) -> Vec<(f32, f32)> {
    let mut v = c.start();
    let mut out = Vec::with_capacity(LEN);
    for i in 0..LEN {
        if i == OFF {
            v.note_off();
        }
        if v.finished(&c.params) {
            break;
        }
        out.push(v.next_stereo(&c.params));
    }
    out
}
