//! 生の弦楽器(`acoustic_string`)の実測: 強さごとの明るさ、弦の硬さによる倍音のずれ、2 段の減衰、左右の広がり、
//! ペダルの共鳴、実録の SoundFont の単音との近さ、処理の重さと置き場の大きさ。
//!
//! `cargo run --release -p glaux-dsp --example acoustic_string_report [-- <SoundFont> [WAV を書くフォルダ]]`
//! (SoundFont を省略すると `SoundFonts/FluidR3_GM.sf2`。無ければその節だけ飛ばす)

use glaux_core::{Articulation, Device, ParamValue};
use glaux_dsp::{
    bake_instrument, AcousticStringParams, AcousticStringStage, AcousticStringVoice,
    InstrumentParams, VoiceState, ACOUSTIC_STRING_MODELS,
};
use rustfft::{num_complex::Complex, FftPlanner};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::{path::PathBuf, sync::Arc, time::Instant};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
type Stereo = (Vec<f32>, Vec<f32>);

fn params(model: &str, knobs: &[(&str, f64)]) -> AcousticStringParams {
    let mut d = Device::builtin("acoustic_string");
    d.params
        .insert("model".into(), ParamValue::Enum(model.into()));
    for (k, v) in knobs {
        d.params.insert((*k).into(), ParamValue::Float(*v));
    }
    match bake_instrument(Some(&d)).1 {
        InstrumentParams::AcousticString(p) => p,
        _ => panic!("acoustic_string ではない"),
    }
}

fn freq(pitch: u8) -> f32 {
    440.0 * 2.0f32.powf((pitch as f32 - 69.0) / 12.0)
}

/// 同時に弾いた音を `hold` 秒で離し、`secs` 秒ぶん鳴らす。`studio` なら共鳴弦・胴・マイクを通す
fn play(
    p: &AcousticStringParams,
    keys: &[u8],
    vel: u8,
    hold: f32,
    secs: f32,
    studio: bool,
) -> Stereo {
    let mut voices: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let v = vel as f32 / 127.0;
            AcousticStringVoice::start(p, freq(*k), v, Articulation::Normal, SR, i as u32)
        })
        .collect();
    let mut stage = AcousticStringStage::new(SR);
    let held = keys.iter().fold(0u128, |m, k| m | 1 << k);
    let n = (secs * SR) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    let mut on = true;
    let (mut a, mut b) = ([0.0; BLOCK], [0.0; BLOCK]);
    for (i, (l, r)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
        if on && (i * BLOCK) as f32 >= hold * SR {
            on = false;
            voices.iter_mut().for_each(|v| v.note_off());
        }
        let n = l.len();
        let (mut mid, mut side) = ([0.0; BLOCK], [0.0; BLOCK]);
        for v in &mut voices {
            v.render_block(p, &mut a[..n], &mut b[..n], false);
            for k in 0..n {
                mid[k] += a[k];
                side[k] += b[k];
            }
        }
        if studio {
            stage.follow(p, 0.0, if on { held } else { 0 });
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

/// 重心(Hz)と、`split` Hz より上の割合(dB)
fn colour(x: &[f32], split: f64) -> (f64, f64) {
    let s = spectrum(x, 32_768);
    let hz = SR as f64 / 32_768.0;
    let (mut sum, mut at, mut high) = (0.0, 0.0, 0.0);
    for (i, p) in s.iter().enumerate() {
        let f = i as f64 * hz;
        sum += p.sqrt();
        at += p.sqrt() * f;
        if f > split {
            high += p;
        }
    }
    (at / sum, db(high / s.iter().sum::<f64>()))
}

/// `hz` のそばの山の頂の周波数
fn peak(s: &[f64], hz: f64) -> f64 {
    let bin = SR as f64 / (2 * s.len()) as f64;
    let (a, b) = ((hz * 0.985 / bin) as usize, (hz * 1.015 / bin) as usize + 2);
    let i = (a..b.min(s.len() - 1))
        .max_by(|i, j| s[*i].total_cmp(&s[*j]))
        .unwrap_or(a);
    let [l, c, r] = [i - 1, i, i + 1].map(|i| s[i].max(1e-30).ln());
    (i as f64 + 0.5 * (l - r) / (l - 2.0 * c + r)) * bin
}

/// `a`〜`b` 秒の傾き(dB / 秒。50ms ごとの音量に直線を当てる)
fn slope(x: &[f32], a: f32, b: f32) -> f64 {
    let n = ((b - a) / 0.05) as usize;
    let pts: Vec<_> = (0..n)
        .map(|i| {
            let t = a + i as f32 * 0.05;
            (t as f64, db(energy(cut(x, t, t + 0.05))))
        })
        .collect();
    let m = |f: fn(&(f64, f64)) -> f64| pts.iter().map(f).sum::<f64>() / n as f64;
    let (mx, my) = (m(|p| p.0), m(|p| p.1));
    let top: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    top / pts.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>()
}

fn vel_report() {
    println!("\n① 強さと明るさ(grand_piano、弾いてから 1 秒)");
    println!("音 | vel | 重心 Hz | 2kHz より上の割合 dB | 音量 dB");
    for (name, key) in [("C3", 48), ("C4", 60), ("C5", 72)] {
        for vel in [30, 80, 120] {
            let x = mono(&play(
                &params("grand_piano", &[]),
                &[key],
                vel,
                9.0,
                1.0,
                true,
            ));
            let (c, h) = colour(&x, 2000.0);
            let rms = db(energy(&x) / x.len() as f64);
            println!("{name} | {vel} | {c:.0} | {h:.1} | {rms:.1}");
        }
    }
}

fn stretch_report() {
    println!("\n② 倍音のずれ(grand_piano、セント。実測 / 式 n f0 √(1 + B n²))");
    let p = params("grand_piano", &[]);
    for (name, key) in [("C2", 36), ("C4", 60), ("C6", 84)] {
        let b = p.stiffness(freq(key)) as f64;
        let x = mono(&play(&p, &[key], 90, 9.0, 3.0, false));
        let s = spectrum(cut(&x, 0.05, 2.8), 1 << 19);
        let f1 = peak(&s, freq(key) as f64);
        let cents = |r: f64| 1200.0 * r.log2();
        print!(
            "{name} | B = {b:.2e} | 基音 {:+.2}",
            cents(f1 / freq(key) as f64)
        );
        for n in 2..=8 {
            let n = n as f64;
            let want = ((1.0 + b * n * n) / (1.0 + b)).sqrt();
            let got = peak(&s, n * f1 * want) / (n * f1);
            print!(" | {n}: {:+.1} / {:+.1}", cents(got), cents(want));
        }
        println!();
    }
}

fn decay_report() {
    println!("\n③ 2 段の減衰(vel 90、鍵を押したまま、dB / 秒)");
    println!("楽器 | 音 | はじめ(0.1〜0.6 秒) | 後(2.5〜5 秒) | 比");
    for (model, keys) in [
        ("grand_piano", [36, 60, 72]),
        ("upright_piano", [36, 60, 72]),
        ("steel_guitar", [40, 52, 64]),
        ("nylon_guitar", [40, 52, 64]),
        ("upright_bass", [28, 33, 43]),
    ] {
        for key in keys {
            let x = mono(&play(&params(model, &[]), &[key], 90, 9.0, 5.1, true));
            let (a, b) = (slope(&x, 0.1, 0.6), slope(&x, 2.5, 5.0));
            println!("{model} | {key} | {a:.1} | {b:.1} | {:.1}", a / b);
        }
    }
}

fn width_report() {
    println!("\n④ 左右の広がり(vel 90、2 秒)");
    println!("楽器 | 音 | 左右の差 dB(+ は右) | 相関 | モノラルにしたときの減り dB");
    for (model, keys) in [
        ("grand_piano", [36, 48, 60, 72, 84]),
        ("upright_piano", [36, 48, 60, 72, 84]),
        ("steel_guitar", [40, 45, 52, 59, 64]),
        ("nylon_guitar", [40, 45, 52, 59, 64]),
        ("upright_bass", [28, 33, 38, 43, 48]),
    ] {
        for key in keys {
            let x = play(&params(model, &[]), &[key], 90, 9.0, 2.0, true);
            let (l, r) = (energy(&x.0), energy(&x.1));
            let c: f64 = x.0.iter().zip(&x.1).map(|(l, r)| (*l * *r) as f64).sum();
            let loss = db(energy(&mono(&x)) / (0.5 * (l + r)));
            println!(
                "{model} | {key} | {:+.1} | {:.2} | {loss:.1}",
                db(r / l),
                c / (l * r).sqrt()
            );
        }
    }
}

fn pedal_report() {
    println!("\n⑤ ペダルの共鳴(grand_piano、C3 を vel 100 で 0.3 秒。差は踏んだ − 踏まない)");
    println!("共鳴弦 | 弾いている間 dB | 離した後 0.5〜1.5 秒 dB(踏まない / 踏む) | 差 dB");
    for sym in [0.0, 0.4, 1.0] {
        let run = |pedal| {
            let p = params("grand_piano", &[("sympathetic", sym), ("pedal", pedal)]);
            mono(&play(&p, &[48], 100, 0.3, 2.0, true))
        };
        let (off, on) = (run(0.0), run(1.0));
        let e = |x: &[f32], a, b| db(energy(cut(x, a, b)) / ((b - a) * SR) as f64);
        println!(
            "{sym} | {:+.2} | {:.1} / {:.1} | {:+.1}",
            e(&on, 0.0, 0.3) - e(&off, 0.0, 0.3),
            e(&off, 0.5, 1.5),
            e(&on, 0.5, 1.5),
            e(&on, 0.5, 1.5) - e(&off, 0.5, 1.5)
        );
    }
    // 共鳴弦だけのエネルギー: 弾いた弦の同じ音との差を取る
    let part = |pedal| {
        let run = |sym| {
            let p = params(
                "grand_piano",
                &[("sympathetic", sym), ("pedal", pedal), ("preamp", 0.0)],
            );
            mono(&play(&p, &[48], 100, 9.0, 2.0, true))
        };
        let (a, b) = (run(0.4), run(0.0));
        let d: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a - b).collect();
        db(energy(&d) / energy(&b))
    };
    println!(
        "共鳴弦の分(鳴らしたまま 2 秒、弾いた弦に対して): 踏まない {:.1} dB / 踏む {:.1} dB",
        part(0.0),
        part(1.0)
    );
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

/// 1 オクターブごとの音量(dB。全体に対して)。63Hz から
fn octaves(x: &[f32]) -> Vec<f64> {
    let s = spectrum(x, 32_768);
    let bin = SR as f64 / 32_768.0;
    let sum: f64 = s.iter().sum();
    (0..9)
        .map(|i| {
            let c = 62.5 * 2.0f64.powi(i);
            let at = |f: f64| ((f / bin) as usize).min(s.len());
            db(s[at(c / 1.414)..at(c * 1.414)].iter().sum::<f64>() / sum)
        })
        .collect()
}

/// 頭(-30dB に最初に達した所)から
fn from_onset(x: &[f32]) -> &[f32] {
    let top = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let at = x.iter().position(|v| v.abs() > 0.03 * top).unwrap_or(0);
    &x[at..]
}

fn soundfont_report(path: &PathBuf, wavs: Option<&PathBuf>) {
    println!(
        "\n⑥ 実録の SoundFont の単音との隔たり(dB。帯 × 時間の差の二乗平均、1.5 秒押して 2 秒)"
    );
    let Ok(mut file) = std::fs::File::open(path) else {
        println!("({} が無いので飛ばす)", path.display());
        return;
    };
    let font = Arc::new(SoundFont::new(&mut file).expect("SoundFont を読めない"));
    let mut settings = SynthesizerSettings::new(SR as i32);
    settings.enable_reverb_and_chorus = false;
    let verbose = std::env::var("GLAUX_REPORT_DETAIL").is_ok();
    // アップライトは GM に無いので、中くらいのピアノ(Bright)を当てる
    for (model, program, keys) in [
        ("grand_piano", 0, [36u8, 48, 60, 72, 84]),
        ("upright_piano", 1, [36, 48, 60, 72, 84]),
        ("steel_guitar", 25, [40, 47, 55, 64, 72]),
        ("nylon_guitar", 24, [40, 47, 55, 64, 72]),
        ("upright_bass", 32, [28, 33, 38, 43, 50]),
    ] {
        let mut all = Vec::new();
        for key in keys {
            for vel in [50u8, 100] {
                let mut s = Synthesizer::new(&font, &settings).expect("SoundFont を鳴らせない");
                s.process_midi_message(0, 0xC0, program, 0);
                s.note_on(0, key as i32, vel as i32);
                let n = (2.2 * SR) as usize;
                let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
                let off = (1.5 * SR) as usize;
                s.render(&mut l[..off], &mut r[..off]);
                s.note_off(0, key as i32);
                s.render(&mut l[off..], &mut r[off..]);
                let real = (l, r);
                let ours = play(&params(model, &[]), &[key], vel, 1.5, 2.2, true);
                if let Some(dir) = wavs {
                    for (who, x) in [("sf2", &real), ("glaux", &ours)] {
                        wav(&dir.join(format!("{model}_{key}_{vel}_{who}.wav")), x);
                    }
                }
                let (a, b) = (mono(&real), mono(&ours));
                let (a, b) = (from_onset(&a), from_onset(&b));
                let n = a.len().min(b.len()).min((2.0 * SR) as usize);
                let d = distance(&a[..n], &b[..n]);
                all.push(d);
                if verbose {
                    let rms = |x| db(energy(cut(x, 0.0, 0.5)) / (0.5 * SR) as f64);
                    let peak = b.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                    println!(
                        "{model} {key} {vel}: 隔たり {d:.1} 音量 {:.1} / {:.1} 頂 {peak:.2}",
                        rms(a),
                        rms(b)
                    );
                    for (name, from, to) in [("頭", 0.0, 0.12), ("中", 0.3, 0.8), ("後", 1.0, 1.4)]
                    {
                        let (oa, ob) = (octaves(cut(a, from, to)), octaves(cut(b, from, to)));
                        let lv = |x, t| db(energy(cut(x, from, to)) / t as f64) - rms(x);
                        let t = (to - from) * SR;
                        print!("   {name} {:>5.1}/{:>5.1} |", lv(a, t), lv(b, t));
                        for (x, y) in oa.iter().zip(&ob) {
                            print!(" {x:>4.0}/{y:<4.0}");
                        }
                        println!();
                    }
                }
            }
        }
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        let list: Vec<_> = all.iter().map(|d| format!("{d:.1}")).collect();
        println!("{model} | 平均 {mean:.1} | {}", list.join(" "));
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
    println!("\n⑦ 処理の重さ(6 音の和音を 10 秒)と置き場");
    for model in ACOUSTIC_STRING_MODELS {
        let keys: [u8; 6] = match model {
            "grand_piano" | "upright_piano" => [36, 48, 55, 60, 64, 67],
            "upright_bass" => [28, 33, 38, 43, 45, 50],
            _ => [40, 47, 52, 56, 59, 64],
        };
        let p = params(model, &[]);
        let time = |studio| {
            (0..3)
                .map(|_| {
                    let t = Instant::now();
                    let x = play(&p, &keys, 90, 9.5, 10.0, studio);
                    std::hint::black_box(x);
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .fold(f64::MAX, f64::min)
        };
        let (dry, all) = (time(false), time(true));
        println!(
            "{model} | 弦 6 本 {dry:.0} ms | 共鳴弦・胴・録音 {:.0} ms | 合計 {all:.0} ms(実時間の {:.2}%)",
            all - dry,
            all / 100.0
        );
    }
    println!(
        "置き場: 声 {} B(声の共用体 {} B)/ トラックの段 {:.1} KB",
        std::mem::size_of::<AcousticStringVoice>(),
        std::mem::size_of::<VoiceState>(),
        AcousticStringStage::new(SR).bytes() as f64 / 1024.0
    );
}

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let font = args
        .next()
        .unwrap_or_else(|| "SoundFonts/FluidR3_GM.sf2".into());
    let wavs = args.next();
    if std::env::var("GLAUX_REPORT_DETAIL").is_err() {
        vel_report();
        stretch_report();
        decay_report();
        width_report();
        pedal_report();
        cost_report();
    }
    soundfont_report(&font, wavs.as_ref());
}
