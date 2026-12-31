//! 打楽器とフォーリー(`acoustic_perc`)の実測: 膜の張りによる音程の下がり、響き線の接触と打つ位置、シンバルのきらめき、
//! ティンパニ・マリンバの音程、材質ごとの長さと明るさ、連打、実録の SoundFont との近さ、処理の重さと置き場の大きさ。
//!
//! `cargo run --release -p glaux-dsp --example acoustic_perc_report [-- <SoundFont> [WAV を書くフォルダ]]`
//! (SoundFont を省略すると `SoundFonts/FluidR3_GM.sf2`。無ければその節だけ飛ばす)
//!
//! WAV を書くフォルダを渡すと、8 つの楽器の試聴用のフレーズ(`demo_<楽器>.wav`)と、実録と比べた単音の組を書く。
//! `GLAUX_REPORT_DETAIL=<楽器の名前>` で、その楽器の実録との帯域・時間ごとの差だけを細かく出す(調整用)。
//! `GLAUX_REPORT_LISTEN=1` で、試聴で指摘された 4 点の確かめ(⑧)と試聴用の WAV だけを出す

use glaux_core::{Articulation, Device, ParamValue};
use glaux_dsp::{
    bake_instrument, AcousticPatch, AcousticPercVoice, AcousticStage, InstrumentParams, VoiceState,
};
use rustfft::{num_complex::Complex, FftPlanner};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
type Stereo = (Vec<f32>, Vec<f32>);
type Knobs<'a> = &'a [(&'a str, f64)];

fn params(model: &str, knobs: Knobs) -> InstrumentParams {
    let mut d = Device::builtin("acoustic_perc");
    d.params
        .insert("model".into(), ParamValue::Enum(model.into()));
    for (k, v) in knobs {
        d.params.insert((*k).into(), ParamValue::Float(*v));
    }
    bake_instrument(Some(&d)).1
}

fn freq(pitch: u8) -> f32 {
    440.0 * 2.0f32.powf((pitch as f32 - 69.0) / 12.0)
}

#[derive(Clone, Copy)]
struct Hit {
    key: u8,
    vel: u8,
    from: f32,
    to: f32,
    art: Articulation,
}

const fn hit(key: u8, vel: u8, from: f32, to: f32) -> Hit {
    Hit {
        key,
        vel,
        from,
        to,
        art: Articulation::Normal,
    }
}

/// 鳴らす。`studio` なら胴とマイクを通す
fn play(p: &InstrumentParams, hits: &[Hit], secs: f32, studio: bool) -> Stereo {
    let mut voices: Vec<Option<VoiceState>> = hits.iter().map(|_| None).collect();
    // 0 = まだ、1 = 鳴っている、2 = 離した
    let mut state = vec![0u8; hits.len()];
    let mut stage = AcousticStage::new(SR);
    let patch = AcousticPatch::of(p).expect("生楽器の音源ではない");
    let n = (secs * SR) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    let (mut a, mut b) = ([0.0; BLOCK], [0.0; BLOCK]);
    for (i, (l, r)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
        let t = (i * BLOCK) as f32 / SR;
        for (k, h) in hits.iter().enumerate() {
            if state[k] == 0 && t >= h.from - 1e-4 {
                let vel = h.vel as f32 / 127.0;
                let f = freq(h.key);
                voices[k] = Some(VoiceState::start_variant(
                    p, f, h.key, vel, h.art, SR, k as u32,
                ));
                state[k] = 1;
            }
            if state[k] == 1 && t >= h.to {
                state[k] = 2;
                if let Some(v) = &mut voices[k] {
                    v.note_off();
                }
            }
        }
        let n = l.len();
        let (mut mid, mut side) = ([0.0; BLOCK], [0.0; BLOCK]);
        for slot in &mut voices {
            let Some(v) = slot else { continue };
            let done = v.render_block(p, &mut a[..n], &mut b[..n], true).frames;
            for k in 0..done {
                mid[k] += a[k];
                side[k] += b[k];
            }
            if done < n {
                *slot = None;
            }
        }
        if studio {
            stage.follow(patch, 0.0, 0);
            stage.process_block(&mut mid[..n], &mut side[..n]);
        }
        for k in 0..n {
            l[k] = mid[k] + side[k];
            r[k] = mid[k] - side[k];
        }
    }
    (l, r)
}

fn mono((l, r): &Stereo) -> Vec<f32> {
    l.iter().zip(r).map(|(l, r)| 0.5 * (l + r)).collect()
}

/// 録った 1 打
fn wet(model: &str, knobs: Knobs, key: u8, vel: u8, hold: f32, secs: f32) -> Vec<f32> {
    let p = params(model, knobs);
    mono(&play(&p, &[hit(key, vel, 0.0, hold)], secs, true))
}

/// 声だけの 1 打(部屋の響き無し)
fn dry(model: &str, knobs: Knobs, key: u8, vel: u8, hold: f32, secs: f32) -> Vec<f32> {
    let p = params(model, knobs);
    mono(&play(&p, &[hit(key, vel, 0.0, hold)], secs, false))
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum()
}

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// `a`〜`b` 秒の切り出し
fn cut(x: &[f32], a: f32, b: f32) -> &[f32] {
    let at = |t: f32| ((t * SR) as usize).min(x.len());
    &x[at(a)..at(b)]
}

/// 窓を掛けたパワースペクトル(`size` は 2 のべき乗。足りない分は 0 詰め)
fn spectrum(x: &[f32], size: usize) -> Vec<f64> {
    let n = x.len().min(size);
    let mut buf = vec![Complex::new(0.0f64, 0.0); size];
    for (i, (b, v)) in buf.iter_mut().zip(&x[..n]).enumerate() {
        let t = std::f64::consts::TAU * (i as f64 + 0.5) / n as f64;
        b.re = *v as f64 * (0.5 - 0.5 * t.cos());
    }
    FftPlanner::new().plan_fft_forward(size).process(&mut buf);
    buf[..size / 2].iter().map(|c| c.norm_sqr()).collect()
}

/// `lo`〜`hi` Hz の割合(dB)
fn share(x: &[f32], lo: f64, hi: f64) -> f64 {
    let s = spectrum(x, 32_768);
    let hz = SR as f64 / 32_768.0;
    let part: f64 = s
        .iter()
        .enumerate()
        .filter(|(i, _)| (lo..hi).contains(&(*i as f64 * hz)))
        .map(|(_, p)| p)
        .sum();
    db(part / s.iter().sum::<f64>())
}

/// 重心(Hz。パワーで重み付け)
fn centroid(x: &[f32]) -> f64 {
    let s = spectrum(x, 65_536);
    let hz = SR as f64 / 65_536.0;
    let sum: f64 = s.iter().sum();
    s.iter()
        .enumerate()
        .map(|(i, p)| i as f64 * hz * p)
        .sum::<f64>()
        / sum
}

/// `near` の前後 `width` の割合の中で、いちばん強い山の高さ(Hz)
fn top_near(x: &[f32], near: f64, width: f64) -> f64 {
    const SIZE: usize = 1 << 19;
    let s = spectrum(x, SIZE);
    let hz = SR as f64 / SIZE as f64;
    let (a, b) = (near * (1.0 - width) / hz, near * (1.0 + width) / hz);
    let i = (a as usize..=b as usize)
        .max_by(|i, j| s[*i].total_cmp(&s[*j]))
        .unwrap_or(1);
    let [l, c, r] = [s[i - 1].ln(), s[i].ln(), s[i + 1].ln()];
    (i as f64 + 0.5 * (l - r) / (l - 2.0 * c + r)) * hz
}

fn cents(a: f64, b: f64) -> f64 {
    1200.0 * (a / b).log2()
}

/// 60dB 減る長さに直した減衰(秒)。残りのエネルギーの曲線の −5〜−35dB の傾きの 2 倍(T30)
fn t30(x: &[f32]) -> f64 {
    let mut left = 0.0;
    let mut curve: Vec<f64> = x
        .iter()
        .rev()
        .map(|v| {
            left += (*v as f64).powi(2);
            left
        })
        .collect();
    curve.reverse();
    let all = curve[0];
    let at = |d: f64| {
        curve
            .iter()
            .position(|e| db(e / all) < d)
            .unwrap_or(x.len())
    };
    2.0 * (at(-35.0) - at(-5.0)) as f64 / SR as f64
}

/// 基音の付近だけを取り出して、瞬間の高さ(Hz)を時刻ごとに測る(複素の帯域通過 → 位相の進み)
fn instant(x: &[f32], near: f64, times: &[f32]) -> Vec<f64> {
    let size = x.len().next_power_of_two();
    let mut buf: Vec<Complex<f64>> = x
        .iter()
        .map(|v| Complex::new(*v as f64, 0.0))
        .chain(std::iter::repeat(Complex::new(0.0, 0.0)))
        .take(size)
        .collect();
    let mut plan = FftPlanner::new();
    plan.plan_fft_forward(size).process(&mut buf);
    let hz = SR as f64 / size as f64;
    for (i, c) in buf.iter_mut().enumerate() {
        // 正の周波数の、基音の 0.6〜1.45 倍だけ(端はなめらかに)
        let r = i as f64 * hz / near;
        let w = ((r - 0.45) / 0.2).clamp(0.0, 1.0) * ((1.55 - r) / 0.2).clamp(0.0, 1.0);
        *c *= if i < size / 2 {
            w * w * (3.0 - 2.0 * w)
        } else {
            0.0
        };
    }
    plan.plan_fft_inverse(size).process(&mut buf);
    let half = (0.35 * SR as f64 / near) as usize;
    times
        .iter()
        .map(|t| {
            let i = (t * SR) as usize;
            let (a, b) = (i.saturating_sub(half), i + half);
            let turn: Complex<f64> = (a..b).map(|k| buf[k + 1] * buf[k].conj()).sum();
            turn.arg() / std::f64::consts::TAU * SR as f64
        })
        .collect()
}

fn drop_report() {
    println!(
        "① 張りによる音程の下がり(基音の瞬間の高さ、Hz。まんなかを叩く。`tension_drop` 0.4 / 0.8)"
    );
    println!("楽器と音 | 強さ | 25ms | 50ms | 100ms | 200ms | 200ms からの差(セント、25ms)");
    // キックの基音は 1 周 15ms なので、25ms より前の「瞬間の高さ」は決まらない
    let times = [0.025, 0.05, 0.1, 0.2];
    for (model, key, near, drop) in [
        ("kick_tom", 36u8, 65.4, 0.4),
        ("kick_tom", 36, 65.4, 0.8),
        ("kick_tom", 45, 110.0, 0.4),
        ("snare_drum", 38, 186.0, 0.4),
        ("snare_drum", 38, 186.0, 0.8),
    ] {
        for vel in [30u8, 120] {
            let knobs = [
                ("tension_drop", drop),
                ("snare_buzz", 0.0),
                ("strike_pos", 0.0),
                ("noise_detail", 0.0),
            ];
            let x = dry(model, &knobs, key, vel, 2.0, 2.0);
            let f = instant(&x, near, &times);
            let row: Vec<_> = f.iter().map(|f| format!("{f:.1}")).collect();
            println!(
                "{model} {key}(drop {drop}) | {vel} | {} | {:+.0}",
                row.join(" | "),
                cents(f[0], f[3])
            );
        }
    }
}

fn snare_report() {
    println!("\n② 響き線の接触と、打つ位置(スネア 38)");
    println!("snare_buzz | 強さ | 2kHz より上の割合 dB(20〜200ms) | 音量 dB");
    for vel in [40u8, 100] {
        for buzz in [0.0, 0.4, 0.8] {
            let x = wet("snare_drum", &[("snare_buzz", buzz)], 38, vel, 1.0, 1.0);
            let s = cut(&x, 0.02, 0.2);
            println!(
                "{buzz} | {vel} | {:.1} | {:.1}",
                share(s, 2000.0, 24_000.0),
                db(energy(s) / s.len() as f64)
            );
        }
    }
    println!("strike_pos | 重心 Hz(0〜120ms) | 700Hz より上の割合 dB(snare_buzz 0、強さ 100)");
    for pos in [0.0, 0.35, 0.7, 1.0] {
        let knobs = [("snare_buzz", 0.0), ("strike_pos", pos)];
        let x = wet("snare_drum", &knobs, 38, 100, 1.0, 1.0);
        let s = cut(&x, 0.0, 0.12);
        println!(
            "{pos} | {:.0} | {:.1}",
            centroid(s),
            share(s, 700.0, 24_000.0)
        );
    }
}

fn shimmer_report() {
    println!("\n③ シンバルのきらめき(49、強さ 100。4〜12kHz の割合 dB)");
    println!(
        "shimmer | 0〜15ms | 15〜30ms | 30〜120ms | 120〜400ms | 直後からの増え方 dB(30〜120ms)"
    );
    for shimmer in [0.0, 0.5, 1.0] {
        let x = dry("cymbal", &[("shimmer", shimmer)], 49, 100, 3.0, 3.0);
        let s = [(0.0, 0.015), (0.015, 0.03), (0.03, 0.12), (0.12, 0.4)]
            .map(|(a, b)| share(cut(&x, a, b), 4000.0, 12_000.0));
        println!(
            "{shimmer} | {:.1} | {:.1} | {:.1} | {:.1} | {:+.1}",
            s[0],
            s[1],
            s[2],
            s[3],
            s[2] - s[0]
        );
    }
    println!("止め方(強さ 100、0.3 秒で離す): 0.3〜0.5 秒 → 1.0〜1.2 秒の減り dB");
    for (name, damping, art) in [
        ("damping 0.2(普通。鳴るに任せる)", 0.2, Articulation::Normal),
        ("damping 0.6", 0.6, Articulation::Normal),
        ("奏法 staccato(手で掴む)", 0.2, Articulation::Staccato),
    ] {
        let h = Hit {
            art,
            ..hit(49, 100, 0.0, 0.3)
        };
        let p = params("cymbal", &[("damping", damping)]);
        let x = mono(&play(&p, &[h], 1.5, false));
        let at = |a, b| db(energy(cut(&x, a, b)));
        println!("{name} | {:.1}", at(1.0, 1.2) - at(0.3, 0.5));
    }
}

fn tuning_report() {
    println!("\n④ 音程(基音の山の、狙いからのずれ、セント。0.1〜1.1 秒。強さ 40 / 80 / 120)");
    let mut worst = [0.0f64; 3];
    for (i, (name, model, material, keys)) in [
        ("ティンパニ", "timpani", 0.0, [38u8, 43, 48, 53, 60]),
        ("マリンバ", "marimba_vibe", 0.0, [41, 53, 65, 77, 89]),
        ("ビブラフォン", "marimba_vibe", 1.0, [53, 60, 67, 77, 89]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut row = String::new();
        for key in keys {
            let off = [40u8, 80, 120].map(|vel| {
                let x = dry(model, &[("material", material)], key, vel, 1.5, 1.5);
                let f = freq(key) as f64;
                let off = cents(top_near(cut(&x, 0.1, 1.1), f, 0.04), f);
                worst[i] = worst[i].max(off.abs());
                format!("{off:+.1}")
            });
            row += &format!(" | {key}: {}", off.join(" / "));
        }
        println!("{name}{row} | 最大 {:.1}", worst[i]);
    }
    let ratios = |model, material, key: u8, want: &[f64]| {
        let x = dry(
            model,
            &[("material", material), ("strike_pos", 0.6)],
            key,
            90,
            1.5,
            1.5,
        );
        let f = freq(key) as f64;
        want.iter()
            .map(|r| format!("{:.3}", top_near(cut(&x, 0.0, 0.6), f * r, 0.03) / f))
            .collect::<Vec<_>>()
            .join(" / ")
    };
    println!(
        "鳴りの比: ティンパニ 43 = {}、マリンバ 53 = {}",
        ratios("timpani", 0.0, 43, &[1.0, 1.5, 2.0, 2.5]),
        ratios("marimba_vibe", 0.0, 53, &[1.0, 4.0, 10.0])
    );
}

fn material_report() {
    println!("\n⑤ 材質(wood_metal_hit 60、強さ 90、破片無し。声だけ)");
    println!("material | T30(秒) | 重心 Hz(0〜100ms)");
    for (name, m) in [
        ("0 木", 0.0),
        ("0.17", 0.17),
        ("0.33 石", 0.33),
        ("0.5", 0.5),
        ("0.66 ガラス", 0.66),
        ("0.83", 0.83),
        ("1 金属", 1.0),
    ] {
        let knobs = [("material", m), ("snare_buzz", 0.0), ("shimmer", 0.0)];
        let x = dry("wood_metal_hit", &knobs, 60, 90, 6.0, 6.0);
        println!(
            "{name} | {:.2} | {:.0}",
            t30(&x),
            centroid(cut(&x, 0.0, 0.1))
        );
    }
    println!("連打(同じ高さ・強さ 90 を 16 分・120 BPM = 125ms ごとに 8 回。声だけ、1 打ごとの 125ms の波形)");
    println!("楽器 | 1 打目との波形の相関 | 隣どうしの相関の最大 | 音量の幅 dB | 2 打目の頭に残っている前の響き dB");
    for (model, key) in [
        ("snare_drum", 38u8),
        ("kick_tom", 45),
        ("cymbal", 49),
        ("timpani", 43),
        ("marimba_vibe", 60),
        ("wood_metal_hit", 60),
        ("footstep_scrape", 48),
        ("mechanical_foley", 60),
    ] {
        // 区間の頭にそろえる
        let step = 47.0 * BLOCK as f32 / SR;
        let hits: Vec<_> = (0..8)
            .map(|i| hit(key, 90, i as f32 * step, i as f32 * step + 0.06))
            .collect();
        let x = mono(&play(&params(model, &[]), &hits, 8.0 * step, false));
        let one: Vec<&[f32]> = x.chunks_exact(47 * BLOCK).collect();
        let like = |a: &[f32], b: &[f32]| {
            let dot: f64 = a.iter().zip(b).map(|(a, b)| (a * b) as f64).sum();
            dot / (energy(a) * energy(b)).sqrt()
        };
        let first: Vec<_> = one[1..]
            .iter()
            .map(|b| format!("{:.2}", like(one[0], b)))
            .collect();
        let near = one
            .windows(2)
            .map(|w| like(w[0], w[1]))
            .fold(-1.0, f64::max);
        let level: Vec<f64> = one.iter().map(|x| db(energy(x))).collect();
        let (lo, hi) = level
            .iter()
            .fold((1e9f64, -1e9f64), |(l, h), v| (l.min(*v), h.max(*v)));
        let alone = mono(&play(&params(model, &[]), &hits[..1], 2.0 * step, false));
        let rest = cut(&alone, step, 2.0 * step);
        println!(
            "{model} | {} | {near:.3} | {:.1} | {:.1}",
            first.join(" "),
            hi - lo,
            db(energy(rest) / energy(cut(&alone, 0.0, step)))
        );
    }
}

/// 対数の周波数の帯(50Hz〜12kHz、1 オクターブに 3 本)× 時間(21ms ごと)の音量(dB。最大から −60 まで)
fn bands(x: &[f32]) -> Vec<Vec<f64>> {
    const SIZE: usize = 4096;
    let edge = |i: usize| 50.0 * 2.0f64.powf(i as f64 / 3.0);
    let bin = SR as f64 / SIZE as f64;
    let mut out: Vec<Vec<f64>> = x
        .windows(SIZE)
        .step_by(1024)
        .map(|w| {
            let s = spectrum(w, SIZE);
            (0..24)
                .map(|i| {
                    let (a, b) = (edge(i) / bin, edge(i + 1) / bin);
                    let hi = (b as usize).max(a as usize + 1);
                    db(s[a as usize..hi].iter().sum::<f64>())
                })
                .collect()
        })
        .collect();
    let top = out.iter().flatten().fold(-300.0f64, |m, v| m.max(*v));
    for v in out.iter_mut().flatten() {
        *v = (*v - top).max(-60.0);
    }
    out
}

/// 2 つの音の隔たり(dB)。音量の差を除いた、帯 × 時間の差の二乗平均
fn distance(a: &[f32], b: &[f32]) -> f64 {
    let (a, b) = (bands(a), bands(b));
    let d: Vec<f64> = a
        .iter()
        .flatten()
        .zip(b.iter().flatten())
        .filter(|(a, b)| **a > -60.0 || **b > -60.0)
        .map(|(a, b)| a - b)
        .collect();
    let mean = d.iter().sum::<f64>() / d.len() as f64;
    (d.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / d.len() as f64).sqrt()
}

/// 頭(-30dB に最初に達した所)から。前に 20ms の無音を付けて、叩いた瞬間も窓に入るようにする
fn from_onset(x: &[f32]) -> Vec<f32> {
    let top = peak(x);
    let at = x.iter().position(|v| v.abs() > 0.03 * top).unwrap_or(0);
    let mut out = vec![0.0; 960];
    out.extend_from_slice(&x[at..]);
    out
}

/// 比べる実録: 名前・楽器・つまみ・GM の音色(−1 = ドラムのチャンネル)・音・比べる長さ(秒)
struct Pair {
    name: &'static str,
    model: &'static str,
    knobs: &'static [(&'static str, f64)],
    program: i32,
    keys: &'static [u8],
    secs: f32,
}

const PAIRS: [Pair; 8] = [
    Pair {
        name: "snare",
        model: "snare_drum",
        knobs: &[],
        program: -1,
        keys: &[38, 40],
        secs: 0.8,
    },
    Pair {
        name: "kick",
        model: "kick_tom",
        knobs: &[],
        program: -1,
        keys: &[35, 36],
        secs: 0.8,
    },
    Pair {
        name: "tom",
        model: "kick_tom",
        knobs: &[],
        program: -1,
        keys: &[41, 45, 50],
        secs: 1.2,
    },
    // GM のタムのキー番号は高さを表さない(45 番は 78Hz、50 番は 114Hz)。同じ高さの音とも比べる
    Pair {
        name: "tuned_tom",
        model: "kick_tom",
        knobs: &[],
        program: -1,
        keys: &[45, 50],
        secs: 1.2,
    },
    Pair {
        name: "cymbal",
        model: "cymbal",
        knobs: &[],
        program: -1,
        keys: &[49, 57],
        secs: 2.0,
    },
    Pair {
        name: "timpani",
        model: "timpani",
        knobs: &[],
        program: 47,
        keys: &[38, 43, 48, 53],
        secs: 2.0,
    },
    Pair {
        name: "marimba",
        model: "marimba_vibe",
        knobs: &[],
        program: 12,
        keys: &[45, 57, 69, 81],
        secs: 1.2,
    },
    Pair {
        name: "vibraphone",
        model: "marimba_vibe",
        knobs: &[("material", 1.0), ("mallet_hardness", 0.35)],
        program: 11,
        keys: &[53, 60, 69, 81],
        secs: 2.0,
    },
];

fn sampled(font: &Arc<SoundFont>, program: i32, key: u8, vel: u8, secs: f32) -> Stereo {
    let mut settings = SynthesizerSettings::new(SR as i32);
    settings.enable_reverb_and_chorus = false;
    let mut s = Synthesizer::new(font, &settings).expect("SoundFont を鳴らせない");
    let ch = if program < 0 { 9 } else { 0 };
    s.process_midi_message(ch, 0xC0, program.max(0), 0);
    s.note_on(ch, key as i32, vel as i32);
    let n = ((secs + 0.3) * SR) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    let off = (0.75 * secs * SR) as usize;
    s.render(&mut l[..off], &mut r[..off]);
    s.note_off(ch, key as i32);
    s.render(&mut l[off..], &mut r[off..]);
    (l, r)
}

fn soundfont_report(font: &Arc<SoundFont>, wavs: Option<&PathBuf>, only: Option<&str>) {
    println!("\n⑥ 実録の SoundFont の単音との隔たり(dB。帯 × 時間の差の二乗平均、強さ 50 と 100)");
    for m in &PAIRS {
        if only.is_some_and(|o| !m.name.contains(o)) {
            continue;
        }
        let mut all = Vec::new();
        for key in m.keys {
            for vel in [50u8, 100] {
                let real = sampled(font, m.program, *key, vel, m.secs);
                let same = match (m.name, *key) {
                    ("tuned_tom", 45) => 39,
                    ("tuned_tom", _) => 46,
                    (_, key) => key,
                };
                let note = hit(same, vel, 0.0, 0.75 * m.secs);
                let ours = play(&params(m.model, m.knobs), &[note], m.secs + 0.3, true);
                if let Some(dir) = wavs {
                    for (who, x) in [("sf2", &real), ("glaux", &ours)] {
                        wav(&dir.join(format!("{}_{key}_{vel}_{who}.wav", m.name)), x);
                    }
                }
                let (a, b) = (mono(&real), mono(&ours));
                let (a, b) = (from_onset(&a), from_onset(&b));
                let n = a.len().min(b.len()).min((m.secs * SR) as usize);
                all.push(distance(&a[..n], &b[..n]));
                if only.is_some() {
                    println!(
                        "{key} {vel}: {:.1} | 頂 実録 {:.2} / Glaux {:.2}",
                        all[all.len() - 1],
                        peak(&a),
                        peak(&b)
                    );
                    let (p, q) = (bands(&a[..n]), bands(&b[..n]));
                    for t in [0usize, 2, 5, 10, 20, 40, 70] {
                        if t >= p.len().min(q.len()) {
                            break;
                        }
                        for (who, x) in [("実", &p), ("G ", &q)] {
                            print!("  {:4}ms {who}", t * 1024 / 48);
                            x[t].iter().for_each(|v| print!(" {v:3.0}"));
                            println!();
                        }
                    }
                }
            }
        }
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        let list: Vec<_> = all.iter().map(|d| format!("{d:.1}")).collect();
        println!("{} | 平均 {mean:.1} | {}", m.name, list.join(" "));
    }
}

fn wav(path: &PathBuf, (l, r): &Stereo) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("WAV を書けない");
    for v in l.iter().zip(r).flat_map(|(l, r)| [*l, *r]) {
        w.write_sample((v.clamp(-1.0, 1.0) * 32_767.0) as i16)
            .expect("WAV を書けない");
    }
    w.finalize().expect("WAV を書けない");
}

/// 8 つの楽器の試聴用のフレーズ
fn demos(dir: &Path) {
    // 高さ・強さ・頭・長さ
    let seq = |list: &[(u8, u8, f32, f32)]| -> Vec<Hit> {
        list.iter()
            .map(|(k, v, a, d)| hit(*k, *v, *a, a + d))
            .collect()
    };
    let run = |keys: &[u8], step: f32, len: f32| -> Vec<Hit> {
        let up = keys.iter().enumerate();
        up.map(|(i, k)| {
            let t = i as f32 * step;
            hit(*k, 60 + (i * 47 % 55) as u8, t, t + len)
        })
        .collect()
    };
    // 弱い → 強い、続けてロール
    let roll = |key: u8, gap: f32| -> Vec<Hit> {
        let slow =
            (0..5).map(|i| hit(key, 30 + 22 * i as u8, i as f32 * 0.5, i as f32 * 0.5 + 0.4));
        let fast = (0..20).map(|i| {
            let t = 2.6 + i as f32 * gap;
            hit(key, 40 + 4 * i as u8, t, t + gap)
        });
        slow.chain(fast).collect()
    };
    let steps: Vec<Hit> = (0..6)
        .map(|i| {
            hit(
                48,
                70 + (i % 2) as u8 * 20,
                i as f32 * 0.55,
                i as f32 * 0.55 + 0.12,
            )
        })
        .collect();
    let all: [(&str, &str, Knobs, Vec<Hit>); 14] = [
        ("snare_drum", "snare_drum", &[], roll(38, 0.07)),
        (
            "kick_tom",
            "kick_tom",
            &[],
            seq(&[
                (36, 110, 0.0, 0.3),
                (36, 70, 0.5, 0.3),
                (50, 100, 1.0, 0.3),
                (50, 80, 1.25, 0.3),
                (47, 100, 1.5, 0.3),
                (45, 105, 1.75, 0.3),
                (41, 115, 2.0, 0.6),
                (36, 120, 2.5, 0.6),
            ]),
        ),
        (
            "cymbal",
            "cymbal",
            &[],
            seq(&[(49, 50, 0.0, 1.8), (49, 110, 2.0, 3.0), (57, 90, 5.0, 3.0)]),
        ),
        (
            "timpani",
            "timpani",
            &[],
            seq(&[
                (43, 110, 0.0, 0.9),
                (38, 100, 1.0, 0.9),
                (43, 60, 2.0, 0.4),
                (45, 75, 2.5, 0.4),
                (47, 90, 3.0, 0.4),
                (48, 115, 3.5, 2.0),
            ]),
        ),
        (
            "marimba_vibe",
            "marimba_vibe",
            &[],
            run(
                &[48, 55, 60, 64, 67, 72, 76, 79, 84, 79, 76, 72],
                0.18,
                0.17,
            ),
        ),
        (
            "marimba_vibe_vibraphone",
            "marimba_vibe",
            &[("material", 1.0), ("mallet_hardness", 0.35)],
            run(&[53, 60, 64, 67, 71, 76, 79, 83], 0.35, 0.9),
        ),
        ("wood_metal_hit_wood", "wood_metal_hit", &[], roll(60, 0.1)),
        (
            "wood_metal_hit_stone",
            "wood_metal_hit",
            &[("material", 0.33)],
            roll(60, 0.1),
        ),
        (
            "wood_metal_hit_glass",
            "wood_metal_hit",
            &[("material", 0.66), ("snare_buzz", 0.9)],
            seq(&[(60, 60, 0.0, 0.5), (60, 120, 1.0, 2.0)]),
        ),
        (
            "wood_metal_hit_metal",
            "wood_metal_hit",
            &[("material", 1.0), ("snare_buzz", 0.0)],
            seq(&[(60, 60, 0.0, 0.8), (55, 100, 1.0, 1.0), (43, 120, 2.0, 3.0)]),
        ),
        ("footstep_scrape", "footstep_scrape", &[], steps),
        (
            "footstep_scrape_gravel",
            "footstep_scrape",
            &[("material", 0.33), ("snare_buzz", 0.9)],
            seq(&[(48, 80, 0.0, 0.3), (48, 90, 0.6, 0.3), (48, 90, 1.3, 1.8)]),
        ),
        (
            "footstep_scrape_creak",
            "footstep_scrape",
            &[("tension_drop", 1.0), ("snare_buzz", 0.15)],
            seq(&[(48, 90, 0.0, 1.4), (52, 70, 1.8, 1.0)]),
        ),
        (
            "mechanical_foley",
            "mechanical_foley",
            &[("material", 0.6)],
            seq(&[(60, 90, 0.0, 0.07), (60, 90, 0.6, 1.4), (52, 110, 2.4, 0.1)]),
        ),
    ];
    for (name, model, knobs, hits) in all {
        let secs = hits.iter().fold(0.0f32, |m, h| m.max(h.to)) + 1.5;
        let x = play(&params(model, knobs), &hits, secs, true);
        println!("demo_{name}.wav: 頂 {:.2}", peak(&x.0).max(peak(&x.1)));
        wav(&dir.join(format!("demo_{name}.wav")), &x);
    }
}

fn cost_report() {
    println!("\n⑦ 処理の重さ(10 秒。3 回のうちいちばん速い回)と置き場");
    println!("楽器 | 1 打を 10 秒: 声 / 胴と録音 / 合計(実時間に対して) | 16 分・120 BPM の連打(80 打): 声 / 合計");
    for (model, key) in [
        ("snare_drum", 38u8),
        ("kick_tom", 45),
        ("cymbal", 49),
        ("timpani", 43),
        ("marimba_vibe", 60),
        ("wood_metal_hit", 60),
        ("footstep_scrape", 48),
        ("mechanical_foley", 60),
    ] {
        let p = params(model, &[]);
        let time = |hits: &[Hit], studio| {
            (0..3)
                .map(|_| {
                    let t = Instant::now();
                    std::hint::black_box(play(&p, hits, 10.0, studio));
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .fold(f64::MAX, f64::min)
        };
        let single = [hit(key, 100, 0.0, 9.5)];
        let many: Vec<_> = (0..80)
            .map(|i| hit(key, 100, i as f32 * 0.125, i as f32 * 0.125 + 0.1))
            .collect();
        let (a, b) = (time(&single, false), time(&single, true));
        let (c, d) = (time(&many, false), time(&many, true));
        println!(
            "{model} | {a:.1} / {:.1} / {b:.1} ms({:.2}%) | {c:.0} / {d:.0} ms({:.2}%)",
            b - a,
            b / 100.0,
            d / 100.0
        );
    }
    println!(
        "置き場: 声 {} B(声の共用体 {} B)/ トラックの段 {:.1} KB",
        std::mem::size_of::<AcousticPercVoice>(),
        std::mem::size_of::<VoiceState>(),
        AcousticStage::new(SR).bytes() as f64 / 1024.0
    );
}

/// `from` Hz より上の成分だけを、1ms ごとの大きさ(dB)にする(4 次の高域通過)
fn quiet_steps(x: &[f32], from: f32) -> Vec<f64> {
    let k = 1.0 - (-std::f32::consts::TAU * from / SR).exp();
    let mut s = [0.0f32; 4];
    let y: Vec<f32> = x
        .iter()
        .map(|v| {
            s.iter_mut().fold(*v, |y, s| {
                *s += k * (y - *s);
                y - *s
            })
        })
        .collect();
    y.chunks((0.001 * SR) as usize)
        .map(|c| db(energy(c) / c.len() as f64))
        .collect()
}

/// いちばん強い 1 つの山(前後 1.5%)が全体に占める割合(dB)と、その高さ(Hz)。`lo`〜`hi` Hz の中で探す
fn lone_peak(x: &[f32], lo: f64, hi: f64) -> (f64, f64) {
    const SIZE: usize = 65_536;
    let s = spectrum(x, SIZE);
    let hz = SR as f64 / SIZE as f64;
    let i = ((lo / hz) as usize..(hi / hz) as usize)
        .max_by(|i, j| s[*i].total_cmp(&s[*j]))
        .unwrap_or(1);
    let near = s[(i as f64 * 0.985) as usize..=(i as f64 * 1.015) as usize + 1]
        .iter()
        .sum::<f64>();
    (db(near / s.iter().sum::<f64>()), i as f64 * hz)
}

/// 針のような折れ(2 階差分の最大 ÷ 頂)と、頂と実効値の差(dB。鳴っている頭の 50ms)
fn spikes(x: &[f32]) -> (f32, f64) {
    let bend = x
        .windows(3)
        .fold(0.0f32, |m, w| m.max((w[0] - 2.0 * w[1] + w[2]).abs()));
    let top = peak(x);
    let at = x.iter().position(|v| v.abs() == top).unwrap_or(0);
    let near = &x[at.saturating_sub(480)..(at + 1920).min(x.len())];
    let crest = 2.0 * db(top as f64) - db(energy(near) / near.len() as f64);
    (bend / top, crest)
}

/// 試聴で指摘された 4 点: シンバルの鐘のような音・ティンパニの弦のような倍音・音割れに聞こえる針・機械の「シャー」
fn listening_report(font: Option<&Arc<SoundFont>>) {
    println!("\n⑧ 試聴で指摘された 4 点の確かめ(録った音、強さ 100)");
    println!("シンバル | 1.2kHz より下の割合 dB(0〜0.5 秒 / 0.5〜1.5 秒)| 1.5kHz より下でいちばん強い 1 つの山 dB(Hz)| 全体でいちばん強い山 dB(Hz)、0.2〜1.5 秒");
    let row = |name: &str, x: &[f32]| {
        let x = from_onset(x);
        let late = cut(&x, 0.2, 1.5);
        let (low, low_hz) = lone_peak(late, 60.0, 1500.0);
        let (any, any_hz) = lone_peak(late, 60.0, 18_000.0);
        println!(
            "{name} | {:.1} / {:.1} | {low:.1}({low_hz:.0})| {any:.1}({any_hz:.0})",
            share(cut(&x, 0.0, 0.5), 0.0, 1200.0),
            share(cut(&x, 0.5, 1.5), 0.0, 1200.0),
        );
    };
    for key in [49u8, 57] {
        row(
            &format!("Glaux {key}"),
            &wet("cymbal", &[], key, 100, 2.0, 2.0),
        );
        if let Some(font) = font {
            row(
                &format!("実録 {key}"),
                &mono(&sampled(font, -1, key, 100, 2.0)),
            );
        }
    }
    println!("ティンパニ | 基音の 2.4 倍より上の割合 dB(0〜50ms / 50〜150ms / 150〜500ms / 0.5〜1 秒)| 重心 Hz(0〜50ms / 150〜500ms)");
    let row = |name: &str, x: &[f32], f: f64| {
        let x = from_onset(x);
        let part = |a, b| share(cut(&x, a, b), 2.4 * f, 24_000.0);
        println!(
            "{name} | {:.1} / {:.1} / {:.1} / {:.1} | {:.0} / {:.0}",
            part(0.0, 0.07),
            part(0.07, 0.17),
            part(0.17, 0.52),
            part(0.52, 1.02),
            centroid(cut(&x, 0.0, 0.07)),
            centroid(cut(&x, 0.17, 0.52)),
        );
    };
    for key in [38u8, 43, 48, 53] {
        let f = freq(key) as f64;
        row(
            &format!("Glaux {key}"),
            &wet("timpani", &[], key, 100, 2.0, 2.0),
            f,
        );
        if let Some(font) = font {
            row(
                &format!("実録 {key}"),
                &mono(&sampled(font, 47, key, 100, 2.0)),
                f,
            );
        }
    }
    println!("打撃・足音 | 折れ(2 階差分の最大 ÷ 頂)| 頂と実効値の差 dB(頂の前後 50ms)| 頂 | 8kHz より上の割合 dB");
    let list: [(&str, &str, Knobs, u8, f32); 11] = [
        ("木", "wood_metal_hit", &[], 60, 0.4),
        ("石", "wood_metal_hit", &[("material", 0.33)], 60, 0.4),
        (
            "ガラス(破片無し)",
            "wood_metal_hit",
            &[("material", 0.66), ("snare_buzz", 0.0)],
            60,
            0.4,
        ),
        (
            "ガラス(割る)",
            "wood_metal_hit",
            &[("material", 0.66), ("snare_buzz", 0.9)],
            60,
            1.0,
        ),
        (
            "金属",
            "wood_metal_hit",
            &[("material", 1.0), ("snare_buzz", 0.0)],
            60,
            1.0,
        ),
        ("足音", "footstep_scrape", &[], 48, 0.12),
        (
            "砂利",
            "footstep_scrape",
            &[("material", 0.33), ("snare_buzz", 0.9)],
            48,
            0.8,
        ),
        (
            "きしみ",
            "footstep_scrape",
            &[("tension_drop", 1.0), ("snare_buzz", 0.15)],
            48,
            1.0,
        ),
        ("機械", "mechanical_foley", &[("material", 0.6)], 60, 1.0),
        ("機械(樹脂)", "mechanical_foley", &[], 60, 1.0),
        (
            "機械(厚い鋼)",
            "mechanical_foley",
            &[("material", 1.0)],
            52,
            1.0,
        ),
    ];
    for (name, model, knobs, key, hold) in list {
        let x = wet(model, knobs, key, 100, hold, hold + 0.5);
        let (bend, crest) = spikes(&x);
        println!(
            "{name} | {bend:.2} | {crest:.1} | {:.2} | {:.1}",
            peak(&x),
            share(cut(&x, 0.0, 0.3), 8000.0, 24_000.0)
        );
    }
    println!("機械のクリックの間(0.4〜1.4 秒、1kHz より上を 1ms ごとに。いちばん大きい 1ms を 0 dB)| 静かな 1 割 | 静かな 5 割 | 山の数");
    for (name, knobs, key) in [
        ("普通(樹脂)", &[][..], 60u8),
        ("金属 0.6", &[("material", 0.6)][..], 60),
        ("厚い鋼 1.0", &[("material", 1.0)][..], 52),
    ] {
        let x = wet("mechanical_foley", knobs, key, 90, 1.5, 1.5);
        let steps = quiet_steps(cut(&x, 0.4, 1.4), 1000.0);
        let mut sorted = steps.clone();
        sorted.sort_by(f64::total_cmp);
        let top = sorted[sorted.len() - 1];
        let mut last = -99isize;
        let mut clicks = 0;
        for (i, v) in steps.iter().enumerate() {
            if *v > top - 12.0 && i as isize - last > 8 {
                clicks += 1;
                last = i as isize;
            }
        }
        println!(
            "{name} | {:.1} | {:.1} | {clicks}",
            sorted[sorted.len() / 10] - top,
            sorted[sorted.len() / 2] - top
        );
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let path = args
        .next()
        .unwrap_or_else(|| "SoundFonts/FluidR3_GM.sf2".into());
    let wavs = args.next();
    if let Some(dir) = &wavs {
        std::fs::create_dir_all(dir).expect("WAV を書くフォルダを作れない");
    }
    let font = std::fs::File::open(&path)
        .ok()
        .map(|mut f| Arc::new(SoundFont::new(&mut f).expect("SoundFont を読めない")));
    if let Ok(only) = std::env::var("GLAUX_REPORT_DETAIL") {
        if let Some(font) = &font {
            soundfont_report(font, wavs.as_ref(), Some(&only));
        }
        return;
    }
    if std::env::var_os("GLAUX_REPORT_LISTEN").is_some() {
        listening_report(font.as_ref());
        if let Some(dir) = &wavs {
            demos(dir);
        }
        return;
    }
    drop_report();
    snare_report();
    shimmer_report();
    tuning_report();
    material_report();
    match &font {
        Some(font) => soundfont_report(font, wavs.as_ref(), None),
        None => println!("\n⑥ {} が無いので飛ばす", path.display()),
    }
    cost_report();
    listening_report(font.as_ref());
    if let Some(dir) = &wavs {
        println!("\n試聴用の WAV({})", dir.display());
        demos(dir);
    }
}
