//! 楽器のボイス 1 個の処理時間(ns/サンプル)。`cargo run --release -p glaux-dsp --example voice_bench`

use glaux_core::{Articulation, Device, ParamValue};
use glaux_dsp::{bake_instrument, VoiceState};
use std::time::Instant;

/// エンジンがボイスごとにまとめて描く長さの上限(`render.rs` の VOICE_SEG)
const BLOCK: usize = 128;

fn bench(label: &str, device: Device, pitch: u8) {
    let (_, params) = bake_instrument(Some(&device));
    bench_params(label, params, pitch);
}

fn bench_params(label: &str, params: glaux_dsp::InstrumentParams, pitch: u8) {
    let sr = 48_000.0;
    let n = 48_000 * 4 / BLOCK * BLOCK;
    let freq = 440.0 * 2f32.powf((pitch as f32 - 69.0) / 12.0);
    let mut acc = 0.0f32;
    let mut best = f64::MAX;
    let (mut mid, mut side) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for _ in 0..5 {
        let mut v = VoiceState::start(&params, freq, pitch, 0.8, Articulation::Normal, sr);
        let t = Instant::now();
        // エンジンと同じく、まとめて作る
        for i in (0..n).step_by(BLOCK) {
            if i == n / BLOCK * 3 / 4 * BLOCK {
                v.note_off();
            }
            v.render_block(&params, &mut mid, &mut side, false);
            acc += mid.iter().sum::<f32>();
        }
        best = best.min(t.elapsed().as_nanos() as f64 / n as f64);
    }
    println!("{label:<22} {best:6.1} ns/サンプル  ({acc:.1})");
}

fn with(name: &str, kv: &[(&str, f64)]) -> Device {
    let mut d = Device::builtin(name);
    for (k, v) in kv {
        d.params.insert((*k).into(), ParamValue::Float(*v));
    }
    d
}

/// エンジンのオーディオスレッドと同じく、ごく小さい値(デノーマル)を 0 にする。
/// しないと、離した後の消えかけの音だけが何倍も重く測れる
fn flush_denormals() {
    #[cfg(target_arch = "x86_64")]
    #[allow(deprecated)]
    unsafe {
        use std::arch::x86_64::{_mm_getcsr, _mm_setcsr};
        _mm_setcsr(_mm_getcsr() | 0x8040);
    }
}

fn main() {
    flush_denormals();
    bench("subtractive", with("subtractive", &[]), 60);
    // 声ごとのモジュレーター 2 本(カーブの形・複数の行き先)
    let mut wob = with(
        "subtractive",
        &[
            ("mod1_rate", 3.0),
            ("mod1_cutoff", 0.6),
            ("mod1_res", 0.2),
            ("mod1_drive", 0.3),
            ("mod2_rate", 0.5),
            ("mod2_pitch", 0.05),
            ("mod2_amp", 0.3),
        ],
    );
    wob.params
        .insert("mod1_shape".into(), ParamValue::Enum("yoi".into()));
    wob.params.insert(
        "mod2_shape".into(),
        ParamValue::Enum("saw_down_curve".into()),
    );
    bench("subtractive ワブル", wob.clone(), 36);
    let mut wt = wob.clone();
    wt.source = glaux_core::PluginSource::Builtin {
        name: "wavetable".into(),
    };
    wt.params
        .insert("mod1_position".into(), ParamValue::Float(0.5));
    wt.params.insert("mod2_warp".into(), ParamValue::Float(0.4));
    wt.params
        .insert("warp".into(), ParamValue::Enum("fm".into()));
    bench("wavetable", with("wavetable", &[]), 36);
    bench("wavetable ワブル", wt, 36);
    bench(
        "subtractive unison7",
        with("subtractive", &[("unison", 7.0)]),
        60,
    );
    bench(
        "subtractive 生きた音",
        with(
            "subtractive",
            &[
                ("unison", 7.0),
                ("spread", 0.8),
                ("analog", 0.4),
                ("drive", 0.3),
                ("lfo1_depth", 0.2),
                ("lfo2_depth", 0.2),
                ("filter_decay", 0.3),
            ],
        ),
        60,
    );
    // 2 本目のオシレータ・パルス幅・ハードシンクと、母音・コムのフィルタ
    let choose = |mut d: Device, kv: &[(&str, &str)]| {
        for (k, v) in kv {
            d.params
                .insert((*k).into(), ParamValue::Enum((*v).to_owned()));
        }
        d
    };
    let osc2 = [("osc2_level", 0.8), ("mod1_pw", 0.4), ("mod1_hz", 0.5)];
    let two = choose(with("subtractive", &osc2), &[("waveform", "square")]);
    bench("subtractive osc2+PWM", two.clone(), 60);
    let mut sync = two;
    sync.params.insert("unison".into(), ParamValue::Float(7.0));
    sync.params
        .insert("osc2_sync".into(), ParamValue::Bool(true));
    bench("subtractive sync unison7", sync, 60);
    for f in ["formant", "comb"] {
        let d = choose(with("subtractive", &[]), &[("filter_type", f)]);
        bench(&format!("subtractive {f}"), d, 60);
    }
    bench("wavetable", with("wavetable", &[]), 60);
    bench(
        "wavetable unison7",
        with("wavetable", &[("unison", 7.0)]),
        60,
    );
    bench("fm", with("fm", &[]), 60);
    bench("fm4", with("fm4", &[]), 60);
    bench(
        "fm4 直列+feedback",
        with("fm4", &[("algorithm", 1.0), ("feedback", 0.5)]),
        60,
    );
    // 声ごとのモジュレーター 2 本(行き先は音源ごと)
    let wob = |name: &str, kv: &[(&str, f64)]| {
        let mut d = with(name, &[("mod1_rate", 3.0), ("mod2_rate", 0.5)]);
        for (k, v) in kv {
            d.params.insert((*k).into(), ParamValue::Float(*v));
        }
        d.params
            .insert("mod1_shape".into(), ParamValue::Enum("yoi".into()));
        d
    };
    bench(
        "fm ワブル",
        wob(
            "fm",
            &[("mod1_index", 0.6), ("mod2_pitch", 0.05), ("mod2_amp", 0.3)],
        ),
        36,
    );
    bench(
        "fm4 ワブル",
        wob(
            "fm4",
            &[
                ("mod1_index", 0.6),
                ("mod1_feedback", 0.4),
                ("mod2_pitch", 0.05),
                ("mod2_amp", 0.3),
            ],
        ),
        36,
    );
    bench(
        "additive 32 ワブル",
        wob(
            "additive",
            &[
                ("formant_db", 12.0),
                ("mod1_formant", 0.5),
                ("mod1_tilt", 0.4),
                ("mod2_pitch", 0.05),
                ("mod2_amp", 0.3),
            ],
        ),
        48,
    );
    bench("additive 16", with("additive", &[("partials", 16.0)]), 48);
    bench("additive 32", with("additive", &[]), 48);
    bench("additive 64", with("additive", &[("partials", 64.0)]), 48);
    bench(
        "additive 64 全部入り",
        with(
            "additive",
            &[
                ("partials", 64.0),
                ("formant_db", 12.0),
                ("damping", 0.5),
                ("inharmonic", 0.3),
                ("wobble", 0.5),
            ],
        ),
        48,
    );
    // 素材を使う音源: 2 秒のステレオの合成音
    let sr = 48_000.0f32;
    let l: Vec<f32> = (0..96_000)
        .map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / sr).sin() * 0.5)
        .collect();
    let r: Vec<f32> = (0..96_000)
        .map(|i| (i as f32 * 331.0 * std::f32::consts::TAU / sr).sin() * 0.5)
        .collect();
    let data = std::sync::Arc::new(glaux_dsp::SampleData::stereo(&l, &r, sr));
    let map = |kv: &[(&str, ParamValue)]| {
        let mut m = glaux_core::ParamMap::new();
        for (k, v) in kv {
            m.insert((*k).into(), v.clone());
        }
        m
    };
    bench_params(
        "sampler",
        glaux_dsp::InstrumentParams::Sampler(glaux_dsp::bake_sampler(&map(&[]), data.clone(), sr)),
        67,
    );
    bench_params(
        "sampler ループ+フィルタ+ステレオ",
        glaux_dsp::InstrumentParams::Sampler(glaux_dsp::bake_sampler(
            &map(&[
                ("loop", ParamValue::Bool(true)),
                ("loop_start", ParamValue::Float(0.2)),
                ("loop_end", ParamValue::Float(0.4)),
                ("filter_type", ParamValue::Enum("lp24".into())),
                ("cutoff", ParamValue::Float(2000.0)),
                ("stereo", ParamValue::Bool(true)),
            ]),
            data.clone(),
            sr,
        )),
        67,
    );
    bench_params(
        "granular(既定)",
        glaux_dsp::InstrumentParams::Granular(glaux_dsp::bake_granular(
            &map(&[]),
            Some(data.clone()),
        )),
        67,
    );
    bench_params(
        "granular 密(200/s・150ms)",
        glaux_dsp::InstrumentParams::Granular(glaux_dsp::bake_granular(
            &map(&[
                ("density", ParamValue::Float(200.0)),
                ("grain_ms", ParamValue::Float(150.0)),
            ]),
            Some(data),
        )),
        67,
    );
    bench("drum kick", with("drum", &[]), 36);
    bench("drum snare", with("drum", &[]), 38);
    bench("drum hat", with("drum", &[]), 42);
    bench("drum clap", with("drum", &[]), 39);
}
