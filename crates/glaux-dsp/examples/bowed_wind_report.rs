//! 擦弦楽器(`acoustic_bow`)と管楽器(`acoustic_wind`)の実測: 音程のずれ、強さごとの音色、奇数倍音・弓の位置・
//! つなぎ目のなめらかさ、実録の SoundFont の単音との近さ、処理の重さと置き場の大きさ。
//!
//! `cargo run --release -p glaux-dsp --example bowed_wind_report [-- <SoundFont> [WAV を書くフォルダ]]`
//! (SoundFont を省略すると `SoundFonts/FluidR3_GM.sf2`。無ければその節だけ飛ばす)
//!
//! `GLAUX_REPORT_DETAIL=<楽器の名前>` で、その楽器の倍音と実録との帯域ごとの差だけを細かく出す(調整用)。
//! `GLAUX_REPORT_SCAN=<楽器の名前>`(空なら全部)で、全音域 × 強さの音程の外れだけを出す

use glaux_core::{Articulation, Device, ParamValue};
use glaux_dsp::{
    bake_instrument, AcousticBowVoice, AcousticPatch, AcousticStage, AcousticWindVoice,
    InstrumentParams, VoiceState,
};
use rustfft::{num_complex::Complex, FftPlanner};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::{path::PathBuf, sync::Arc, time::Instant};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
type Stereo = (Vec<f32>, Vec<f32>);

/// 楽器: 音源・種類・標準の音域の低い / 中くらい / 高い音・比べる GM の音色・比べる 5 つの音
struct Model {
    inst: &'static str,
    name: &'static str,
    keys: [u8; 3],
    program: i32,
    real: [u8; 5],
}

const fn model(
    inst: &'static str,
    name: &'static str,
    keys: [u8; 3],
    program: i32,
    real: [u8; 5],
) -> Model {
    Model {
        inst,
        name,
        keys,
        program,
        real,
    }
}

const MODELS: [Model; 9] = [
    model(
        "acoustic_bow",
        "violin",
        [55, 76, 93],
        40,
        [57, 64, 71, 79, 86],
    ),
    model(
        "acoustic_bow",
        "viola",
        [48, 65, 81],
        41,
        [50, 57, 64, 70, 76],
    ),
    model(
        "acoustic_bow",
        "cello",
        [36, 53, 72],
        42,
        [38, 45, 52, 59, 66],
    ),
    model(
        "acoustic_bow",
        "contrabass",
        [28, 40, 55],
        43,
        [28, 33, 40, 45, 50],
    ),
    model(
        "acoustic_wind",
        "flute",
        [60, 76, 93],
        73,
        [62, 69, 76, 83, 88],
    ),
    model(
        "acoustic_wind",
        "clarinet",
        [50, 67, 84],
        71,
        [52, 59, 66, 73, 79],
    ),
    model(
        "acoustic_wind",
        "saxophone",
        [49, 63, 80],
        65,
        [51, 57, 63, 69, 75],
    ),
    model(
        "acoustic_wind",
        "trumpet",
        [54, 67, 82],
        56,
        [57, 62, 67, 74, 79],
    ),
    model(
        "acoustic_wind",
        "french_horn",
        [41, 55, 72],
        60,
        [43, 50, 55, 62, 69],
    ),
];

fn params(m: &Model, knobs: &[(&str, f64)]) -> InstrumentParams {
    let mut d = Device::builtin(m.inst);
    d.params
        .insert("model".into(), ParamValue::Enum(m.name.into()));
    for (k, v) in knobs {
        d.params.insert((*k).into(), ParamValue::Float(*v));
    }
    bake_instrument(Some(&d)).1
}

fn freq(pitch: u8) -> f32 {
    440.0 * 2.0f32.powf((pitch as f32 - 69.0) / 12.0)
}

/// 鳴らす音: 高さ・頭と終わりの時刻(秒)。`slur` なら前の音の声のまま移る
#[derive(Clone, Copy)]
struct Note {
    key: u8,
    vel: u8,
    from: f32,
    to: f32,
    slur: bool,
}

fn play(p: &InstrumentParams, notes: &[Note], secs: f32, studio: bool) -> Stereo {
    let mut voices: Vec<Option<VoiceState>> = notes.iter().map(|_| None).collect();
    let mut off = vec![false; notes.len()];
    let mut stage = AcousticStage::new(SR);
    let patch = AcousticPatch::of(p).expect("生楽器の音源ではない");
    let n = (secs * SR) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    let (mut a, mut b) = ([0.0; BLOCK], [0.0; BLOCK]);
    for (i, (l, r)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
        let t = (i * BLOCK) as f32 / SR;
        for (k, note) in notes.iter().enumerate() {
            if voices[k].is_none() && !off[k] && t >= note.from {
                if note.slur && k > 0 {
                    voices[k] = voices[k - 1].take();
                    off[k - 1] = true;
                    if let Some(v) = &mut voices[k] {
                        v.glide_to(freq(note.key), Articulation::Legato, SR);
                    }
                } else {
                    voices[k] = Some(VoiceState::start_variant(
                        p,
                        freq(note.key),
                        note.key,
                        note.vel as f32 / 127.0,
                        Articulation::Normal,
                        SR,
                        k as u32 + seed(),
                    ));
                }
            }
            let last = notes.get(k + 1).map_or(true, |n| !n.slur);
            if last && !off[k] && t >= note.to {
                off[k] = true;
                if let Some(v) = &mut voices[k] {
                    v.note_off();
                }
            }
        }
        let n = l.len();
        let (mut mid, mut side) = ([0.0; BLOCK], [0.0; BLOCK]);
        for v in voices.iter_mut().flatten() {
            v.render_block(p, &mut a[..n], &mut b[..n], false);
            for k in 0..n {
                mid[k] += a[k];
                side[k] += b[k];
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

/// 音ごとのばらつきの種(`GLAUX_REPORT_SEED`)
fn seed() -> u32 {
    let s = std::env::var("GLAUX_REPORT_SEED").ok();
    s.and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn one(p: &InstrumentParams, key: u8, vel: u8, hold: f32, secs: f32) -> Vec<f32> {
    let note = Note {
        key,
        vel,
        from: 0.0,
        to: hold,
        slur: false,
    };
    mono(&play(p, &[note], secs, true))
}

fn mono((l, r): &Stereo) -> Vec<f32> {
    l.iter().zip(r).map(|(l, r)| 0.5 * (l + r)).collect()
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum()
}

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-30).log10()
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
        b.re = *v as f64 * (0.42 - 0.5 * t.cos() + 0.08 * (2.0 * t).cos());
    }
    FftPlanner::new().plan_fft_forward(size).process(&mut buf);
    buf[..size / 2].iter().map(|c| c.norm_sqr()).collect()
}

/// 重心(Hz)と、2kHz より上の割合(dB)
fn colour(x: &[f32]) -> (f64, f64) {
    let s = spectrum(x, 32_768);
    let hz = SR as f64 / 32_768.0;
    let (mut sum, mut at, mut high) = (0.0, 0.0, 0.0);
    for (i, p) in s.iter().enumerate() {
        let f = i as f64 * hz;
        sum += p.sqrt();
        at += p.sqrt() * f;
        if f > 2000.0 {
            high += p;
        }
    }
    (at / sum, db(high / s.iter().sum::<f64>()))
}

/// 音の高さ(Hz)。自己相関(FFT で求めて正規化)の、いちばん短い強い山から、長い遅れの山をたどって細かく測る
fn pitch(x: &[f32], near: f64) -> f64 {
    let size = (2 * x.len()).next_power_of_two();
    let mut buf: Vec<_> = x
        .iter()
        .map(|v| Complex::new(*v as f64, 0.0))
        .chain(std::iter::repeat(Complex::new(0.0, 0.0)))
        .take(size)
        .collect();
    let mut plan = FftPlanner::new();
    plan.plan_fft_forward(size).process(&mut buf);
    buf.iter_mut().for_each(|c| *c = c.norm_sqr().into());
    plan.plan_fft_inverse(size).process(&mut buf);
    let ac = |i: usize| buf[i].re / (x.len() - i) as f64;
    let sr = SR as f64;
    let top = |a: f64, b: f64| {
        (a.max(2.0) as usize..=b as usize)
            .max_by(|i, j| ac(*i).total_cmp(&ac(*j)))
            .unwrap_or(2)
    };
    let fine = |i: usize| {
        let [l, c, r] = [ac(i - 1), ac(i), ac(i + 1)];
        i as f64 + 0.5 * (l - r) / (l - 2.0 * c + r)
    };
    let p = sr / near;
    let best = ac(top(0.4 * p, 3.3 * p));
    // いちばん強い山の 9 割に届く、いちばん短い遅れ
    let mut i = (0.4 * p).max(2.0) as usize;
    while i < (3.3 * p) as usize
        && !(ac(i) > 0.9 * best && ac(i) >= ac(i - 1) && ac(i) >= ac(i + 1))
    {
        i += 1;
    }
    let mut lag = fine(i);
    let mut n = 1.0;
    while lag / n * (n * 2.0) < 0.25 * sr && lag / n * (n * 2.0) < 0.4 * x.len() as f64 {
        n *= 2.0;
        let c = lag * 2.0;
        lag = fine(top(c - 0.12 * p, c + 0.12 * p));
    }
    sr * n / lag
}

fn cents(a: f64, b: f64) -> f64 {
    1200.0 * (a / b).log2()
}

/// 狙いからのずれ(セント)。ビブラートで揺れていても測れるように、短い窓で測った高さの平均
fn off_pitch(x: &[f32], f: f64) -> f64 {
    let len = ((6.0 / f).max(0.06) * SR as f64) as usize;
    let all: Vec<f64> = x
        .windows(len)
        .step_by(480)
        .map(|w| cents(pitch(w, f), f))
        .collect();
    all.iter().sum::<f64>() / all.len() as f64
}

/// 倍音の大きさ(dB、いちばん強い倍音に対して)
fn partials(x: &[f32], f0: f64, n: usize) -> Vec<f64> {
    let s = spectrum(x, 65_536);
    let hz = SR as f64 / 65_536.0;
    let p: Vec<f64> = (1..=n)
        .map(|k| {
            let f = k as f64 * f0;
            let (a, b) = ((f * 0.98 / hz) as usize, (f * 1.02 / hz) as usize + 1);
            s[a.min(s.len() - 1)..b.min(s.len())].iter().sum::<f64>()
        })
        .collect();
    let top = p.iter().fold(0.0f64, |m, v| m.max(*v));
    p.iter().map(|v| db(v / top)).collect()
}

/// 大きさが落ち着いた値の 7 割に届くまで(ミリ秒)
fn onset(x: &[f32]) -> f64 {
    let rms = |i: usize| energy(&x[i..i + 480]).sqrt();
    let steady = energy(cut(x, 0.6, 1.0)).sqrt() / 40.0f64.sqrt();
    (0..x.len() - 480)
        .step_by(48)
        .find(|i| rms(*i) > 0.7 * steady)
        .map_or(f64::NAN, |i| i as f64 / 48.0)
}

fn detail(m: &Model, real: Option<&Arc<SoundFont>>) {
    println!("== {}", m.name);
    for key in m.real {
        for vel in [30u8, 70, 100, 120] {
            let x = one(&params(m, &[("vibrato", 0.0)]), key, vel, 1.5, 2.0);
            let f = freq(key) as f64;
            let s = cut(&x, 0.5, 1.4);
            let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let early = cents(pitch(cut(&x, 0.1, 0.25), f), f);
            print!(
                "{key} {vel:>3}: 音程 {:+6.1} (はじめ {early:+6.1}) 音量 {:5.1} 頂 {peak:.2} 立上り {:3.0}ms |",
                cents(pitch(s, f), f),
                db(energy(s) / s.len() as f64),
                onset(&x)
            );
            for p in partials(s, f, 10) {
                print!(" {p:4.0}");
            }
            if let Some(font) = real {
                let y = mono(&sampled(font, m.program, key, vel));
                let s = cut(&y, 0.5, 1.4);
                print!(" || {:5.1}|", db(energy(s) / s.len() as f64));
                for p in partials(s, f, 10) {
                    print!(" {p:4.0}");
                }
            }
            println!();
        }
    }
}

fn tuning_report() {
    println!("\n① 音程のずれ(セント。0.4〜1.4 秒。弱 = 40 / 中 = 80 / 強 = 115)");
    println!("楽器 | 低い音 | 中くらいの音 | 高い音 | 最大");
    for m in &MODELS {
        let mut worst = 0.0f64;
        let mut row = String::new();
        for key in m.keys {
            let f = freq(key) as f64;
            let off = [40u8, 80, 115].map(|vel| {
                let x = one(&params(m, &[]), key, vel, 1.5, 1.6);
                off_pitch(cut(&x, 0.4, 1.4), f)
            });
            worst = off.iter().fold(worst, |m, v| m.max(v.abs()));
            let [a, b, c] = off;
            row += &format!(" | {key}: {a:+.1} / {b:+.1} / {c:+.1}");
        }
        println!("{}{row} | {worst:.1}", m.name);
    }
}

/// 音域の端から端まで、2 半音ごと・4 つの強さで、`limit` セントより外れた条件だけを出す(調整用)
fn scan(m: &Model, limit: f64) {
    // `GLAUX_REPORT_KNOB=bow_pressure=1` のように、つまみを 1 つ変えて走査する
    let knob = std::env::var("GLAUX_REPORT_KNOB").ok();
    let knob = knob
        .as_deref()
        .and_then(|k| k.split_once('='))
        .and_then(|(k, v)| Some((k, v.parse::<f64>().ok()?)));
    let (mut all, mut worst) = (0, 0.0f64);
    for vibrato in [0.0, 0.4] {
        for key in (m.keys[0]..=m.keys[2]).step_by(2) {
            let f = freq(key) as f64;
            for vel in [30u8, 60, 90, 120] {
                let knobs: Vec<_> = [("vibrato", vibrato)].into_iter().chain(knob).collect();
                let x = one(&params(m, &knobs), key, vel, 1.5, 1.6);
                let off = off_pitch(cut(&x, 0.4, 1.4), f);
                let head = cents(pitch(cut(&x, 0.15, 0.4), f), f);
                all += 1;
                worst = worst.max(off.abs());
                if off.abs() > limit || head.abs() > 5.0 * limit {
                    println!("  {key} vel {vel} ビブラート {vibrato}: {off:+.1}(頭 {head:+.1})");
                }
            }
        }
    }
    println!("{}: {all} 条件、最大 {worst:.1} セント", m.name);
}

fn dynamics_report() {
    println!("\n② 強さと音色(中くらいの高さの音、0.4〜1.4 秒)");
    println!("楽器 | 重心 Hz(pp 30 / mf 75 / ff 120) | 2kHz より上 dB | 音量 dB");
    for m in &MODELS {
        let s = [30u8, 75, 120].map(|vel| {
            let x = one(&params(m, &[]), m.keys[1], vel, 1.5, 1.6);
            let x = cut(&x, 0.4, 1.4);
            let (c, h) = colour(x);
            (c, h, db(energy(x) / x.len() as f64))
        });
        println!(
            "{} | {:.0} / {:.0} / {:.0} | {:.1} / {:.1} / {:.1} | {:.1} / {:.1} / {:.1}",
            m.name, s[0].0, s[1].0, s[2].0, s[0].1, s[1].1, s[2].1, s[0].2, s[1].2, s[2].2
        );
    }
    println!("\nつまみ(vel 80、つまみ 0.15 / 0.5 / 0.85): 重心 Hz と 2kHz より上 dB");
    for (i, knob) in [
        (0, "bow_pressure"),
        (0, "bow_position"),
        (4, "breath"),
        (7, "breath"),
        (7, "bell_flare"),
    ] {
        let m = &MODELS[i];
        let s = [0.15, 0.5, 0.85].map(|v| {
            let x = one(&params(m, &[(knob, v)]), m.keys[1], 80, 1.5, 1.6);
            colour(cut(&x, 0.4, 1.4))
        });
        println!(
            "{} {knob} | {:.0} / {:.0} / {:.0} | {:.1} / {:.1} / {:.1}",
            m.name, s[0].0, s[1].0, s[2].0, s[0].1, s[1].1, s[2].1
        );
    }
}

/// 続いて鳴っている音の途中での、いちばん大きい段差(2 回差分の頂 ÷ 前後のふつうの頂。1 前後ならなめらか)
fn jump(x: &[f32], at: f32) -> f64 {
    let bend = |x: &[f32]| {
        x.windows(3)
            .map(|w| (w[0] - 2.0 * w[1] + w[2]).abs() as f64)
            .fold(0.0, f64::max)
    };
    bend(cut(x, at - 0.01, at + 0.05))
        / bend(cut(x, at - 0.25, at - 0.05)).max(bend(cut(x, at + 0.15, at + 0.35)))
}

fn physics_report() {
    println!("\n③ 物理の性質");
    println!("奇数倍音(vel 80。第 3 倍音 − 第 2 倍音、dB)");
    for (i, keys) in [(5, [50u8, 55, 62]), (6, [49, 55, 62]), (4, [60, 65, 72])] {
        let m = &MODELS[i];
        let odd = keys.map(|key| {
            let x = one(&params(m, &[("vibrato", 0.0)]), key, 80, 1.5, 1.6);
            let p = partials(cut(&x, 0.4, 1.4), freq(key) as f64, 5);
            format!("{key}: {:+.1}", p[2] - p[1])
        });
        println!("{} | {}", m.name, odd.join(" | "));
    }
    println!("弓の位置(vel 80。倍音 1〜8、dB)");
    for (name, v) in [("指板の上 0", 0.0), ("普通 0.5", 0.5), ("駒のそば 1", 1.0)] {
        let p = params(&MODELS[0], &[("vibrato", 0.0), ("bow_position", v)]);
        let x = one(&p, 62, 80, 1.5, 1.6);
        let x = cut(&x, 0.4, 1.4);
        let (c, h) = colour(x);
        let list: Vec<_> = partials(x, freq(62) as f64, 8)
            .iter()
            .map(|p| format!("{p:.0}"))
            .collect();
        println!(
            "{name} | {} | 重心 {c:.0} Hz | 2kHz より上 {h:.1} dB",
            list.join(" ")
        );
    }
    println!("つなぎ目(vel 90 のスラー: 長 3 度上 → オクターブ下。段差の比 / 移った後の音程 / つなぎ目のへこみ dB)");
    for m in &MODELS {
        let k = m.keys[1];
        let note = |key, from, to| Note {
            key,
            vel: 90,
            from,
            to,
            slur: from > 0.0,
        };
        let notes = [
            note(k, 0.0, 0.7),
            note(k + 4, 0.7, 1.4),
            note(k - 8, 1.4, 2.2),
        ];
        let x = mono(&play(&params(m, &[]), &notes, 2.4, true));
        let f = |key| freq(key) as f64;
        let after = [
            cents(pitch(cut(&x, 0.85, 1.35), f(k + 4)), f(k + 4)),
            cents(pitch(cut(&x, 1.6, 2.15), f(k - 8)), f(k - 8)),
        ];
        let level = |t: f32| energy(cut(&x, t - 0.01, t + 0.01));
        let dip = [0.7f32, 1.4].map(|t| {
            let low = (0..10)
                .map(|i| level(t + i as f32 * 0.01))
                .fold(f64::MAX, f64::min);
            db(low / level(t - 0.1).min(level(t + 0.25)))
        });
        println!(
            "{} | {:.2} / {:.2} | {:+.1} / {:+.1} | {:.1} / {:.1}",
            m.name,
            jump(&x, 0.7),
            jump(&x, 1.4),
            after[0],
            after[1],
            dip[0],
            dip[1]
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

/// 頭(-30dB に最初に達した所)から
fn from_onset(x: &[f32]) -> &[f32] {
    let top = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let at = x.iter().position(|v| v.abs() > 0.03 * top).unwrap_or(0);
    &x[at..]
}

fn sampled(font: &Arc<SoundFont>, program: i32, key: u8, vel: u8) -> Stereo {
    let mut settings = SynthesizerSettings::new(SR as i32);
    settings.enable_reverb_and_chorus = false;
    let mut s = Synthesizer::new(font, &settings).expect("SoundFont を鳴らせない");
    s.process_midi_message(0, 0xC0, program, 0);
    s.note_on(0, key as i32, vel as i32);
    let n = (2.2 * SR) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    let off = (1.5 * SR) as usize;
    s.render(&mut l[..off], &mut r[..off]);
    s.note_off(0, key as i32);
    s.render(&mut l[off..], &mut r[off..]);
    (l, r)
}

fn soundfont_report(font: &Arc<SoundFont>, wavs: Option<&PathBuf>, only: Option<&str>) {
    println!(
        "\n④ 実録の SoundFont の単音との隔たり(dB。帯 × 時間の差の二乗平均、1.5 秒押して 2 秒)"
    );
    for m in &MODELS {
        if only.is_some_and(|o| !m.name.contains(o)) {
            continue;
        }
        let mut all = Vec::new();
        let mut diff = [0.0f64; 24];
        for key in m.real {
            for vel in [50u8, 100] {
                let real = sampled(font, m.program, key, vel);
                let note = Note {
                    key,
                    vel,
                    from: 0.0,
                    to: 1.5,
                    slur: false,
                };
                let ours = play(&params(m, &[]), &[note], 2.2, true);
                if let Some(dir) = wavs {
                    for (who, x) in [("sf2", &real), ("glaux", &ours)] {
                        wav(&dir.join(format!("{}_{key}_{vel}_{who}.wav", m.name)), x);
                    }
                }
                let (a, b) = (mono(&real), mono(&ours));
                let (a, b) = (from_onset(&a), from_onset(&b));
                let n = a.len().min(b.len()).min((2.0 * SR) as usize);
                all.push(distance(&a[..n], &b[..n]));
                if only.is_some() {
                    let mean = |x: &[f32]| {
                        let b = bands(cut(x, 0.3, 1.3));
                        (0..24)
                            .map(|i| b.iter().map(|r| r[i]).sum::<f64>() / b.len() as f64)
                            .collect::<Vec<_>>()
                    };
                    let (ma, mb) = (mean(a), mean(b));
                    print!("{key} {vel:>3} {:5.1} |", all[all.len() - 1]);
                    for i in 3..24 {
                        print!(" {:3.0}", ma[i] - mb[i]);
                        diff[i] += (ma[i] - mb[i]) / 10.0;
                    }
                    println!();
                }
            }
        }
        if only.is_some() {
            print!("平均(実録 − Glaux)|");
            diff[3..].iter().for_each(|d| print!(" {d:3.0}"));
            println!();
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

fn cost_report() {
    println!("\n⑤ 処理の重さ(10 秒。3 回のうちいちばん速い回)と置き場");
    println!("楽器 | 単音: 声 / 胴と録音 / 合計(実時間に対して) | 4 声: 声 / 合計");
    for m in &MODELS {
        let p = params(m, &[]);
        let time = |keys: &[u8], studio| {
            let notes: Vec<_> = keys
                .iter()
                .map(|k| Note {
                    key: *k,
                    vel: 90,
                    from: 0.0,
                    to: 9.5,
                    slur: false,
                })
                .collect();
            (0..3)
                .map(|_| {
                    let t = Instant::now();
                    std::hint::black_box(play(&p, &notes, 10.0, studio));
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .fold(f64::MAX, f64::min)
        };
        let k = m.keys[1];
        let chord = [k - 5, k, k + 4, k + 7];
        let (a, b) = (time(&[k], false), time(&[k], true));
        let (c, d) = (time(&chord, false), time(&chord, true));
        println!(
            "{} | {a:.0} / {:.0} / {b:.0} ms({:.2}%) | {c:.0} / {d:.0} ms({:.2}%)",
            m.name,
            b - a,
            b / 100.0,
            d / 100.0
        );
    }
    println!(
        "置き場: 弓の声 {} B・管の声 {} B(声の共用体 {} B)/ トラックの段 {:.1} KB",
        std::mem::size_of::<AcousticBowVoice>(),
        std::mem::size_of::<AcousticWindVoice>(),
        std::mem::size_of::<VoiceState>(),
        AcousticStage::new(SR).bytes() as f64 / 1024.0
    );
}

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let path = args
        .next()
        .unwrap_or_else(|| "SoundFonts/FluidR3_GM.sf2".into());
    let wavs = args.next();
    let font = std::fs::File::open(&path)
        .ok()
        .map(|mut f| Arc::new(SoundFont::new(&mut f).expect("SoundFont を読めない")));
    if let Ok(only) = std::env::var("GLAUX_REPORT_DETAIL") {
        for m in MODELS.iter().filter(|m| m.name.contains(&only)) {
            detail(m, font.as_ref());
        }
        if let Some(font) = &font {
            soundfont_report(font, wavs.as_ref(), Some(&only));
        }
        return;
    }
    if let Ok(only) = std::env::var("GLAUX_REPORT_SCAN") {
        for m in MODELS.iter().filter(|m| m.name.contains(&only)) {
            scan(m, 8.0);
        }
        return;
    }
    tuning_report();
    dynamics_report();
    physics_report();
    match &font {
        Some(font) => soundfont_report(font, wavs.as_ref(), None),
        None => println!("\n④ {} が無いので飛ばす", path.display()),
    }
    cost_report();
}
