//! Track Q 最適化の前後比較用マイクロベンチマーク & メモリサイズ計測(通常テストでは ignored)。

use glaux_core::{Articulation, Device, Effect, FxId, ParamValue};
use glaux_dsp::{
    bake_effect, bake_instrument, EffectParams, EffectState, InstrumentParams, VoiceState,
};
use std::hint::black_box;
use std::mem::size_of;
use std::time::Instant;

const SR: f32 = 48_000.0;

#[test]
#[ignore = "Track Q 最適化の前後ベンチマーク計測"]
fn bench_dsp_hot_paths_and_sizes() {
    glaux_dsp::string_pool::init();

    println!("=== Struct / Enum Sizes (bytes) ===");
    println!("  VoiceState:       {:6}", size_of::<VoiceState>());
    println!("  InstrumentParams: {:6}", size_of::<InstrumentParams>());
    println!("  EffectState:      {:6}", size_of::<EffectState>());
    println!("  EffectParams:     {:6}", size_of::<EffectParams>());
    println!(
        "  AcousticStage:    {:6}",
        size_of::<glaux_dsp::AcousticStage>()
    );

    let blocks = 800usize;
    let block_len = 256usize;
    let total_samples = (blocks * block_len) as f64;
    let mut l = vec![0.0f32; block_len];
    let mut r = vec![0.0f32; block_len];

    println!("\n=== Instrument Benchmarks (ns/sample @ 48kHz, block=256, median of 3) ===");
    let inst_cases: &[(&str, &str, Articulation)] = &[
        (
            "electric_string (Normal)",
            "electric_string",
            Articulation::Normal,
        ),
        (
            "electric_string (Trill)",
            "electric_string",
            Articulation::Trill,
        ),
        (
            "electric_string (Ghost)",
            "electric_string",
            Articulation::GhostNote,
        ),
        (
            "acoustic_string (Normal)",
            "acoustic_string",
            Articulation::Normal,
        ),
        ("acoustic_bow (Trill)", "acoustic_bow", Articulation::Trill),
        (
            "acoustic_bow (Tremolo)",
            "acoustic_bow",
            Articulation::Tremolo,
        ),
        (
            "acoustic_wind (Tremolo)",
            "acoustic_wind",
            Articulation::Tremolo,
        ),
        (
            "acoustic_perc (Tremolo)",
            "acoustic_perc",
            Articulation::Tremolo,
        ),
        ("subtractive (Trill)", "subtractive", Articulation::Trill),
    ];
    for &(label, name, art) in inst_cases {
        let d = Device::builtin(name);
        let (_, p) = bake_instrument(Some(&d));
        let mut runs = [0.0f64; 3];
        for slot in &mut runs {
            let mut v = VoiceState::start_variant(&p, 220.0, 57, 0.85, art, SR, 7);
            let t0 = Instant::now();
            for _ in 0..blocks {
                v.render_block(&p, &mut l, &mut r, false);
                black_box(&l);
            }
            *slot = t0.elapsed().as_nanos() as f64 / total_samples;
        }
        runs.sort_by(|a, b| a.total_cmp(b));
        println!("  {label:28}: {:7.1} ns/sample", runs[1]);
    }

    println!("\n=== Effect Benchmarks (ns/sample @ 48kHz, block=256, median of 3) ===");
    type FxCase<'a> = (&'a str, &'a str, &'a [(&'a str, ParamValue)]);
    let fx_cases: &[FxCase<'_>] = &[
        (
            "tube_amp (highgain mono)",
            "tube_amp",
            &[
                ("amp_model", ParamValue::Enum("modern_highgain".into())),
                ("gain", ParamValue::Float(0.75)),
                ("mix", ParamValue::Float(1.0)),
            ],
        ),
        (
            "tube_amp (highgain dry)",
            "tube_amp",
            &[
                ("amp_model", ParamValue::Enum("modern_highgain".into())),
                ("gain", ParamValue::Float(0.75)),
                ("room", ParamValue::Enum("dry_close".into())),
                ("mix", ParamValue::Float(1.0)),
            ],
        ),
        (
            "tube_amp (highgain mix0.8)",
            "tube_amp",
            &[
                ("amp_model", ParamValue::Enum("modern_highgain".into())),
                ("gain", ParamValue::Float(0.75)),
                ("mix", ParamValue::Float(0.8)),
            ],
        ),
        (
            "pedal_drive (ts_mid)",
            "pedal_drive",
            &[("pedal_model", ParamValue::Enum("ts_mid".into()))],
        ),
        (
            "pedal_drive (fuzz_ge mix0.8)",
            "pedal_drive",
            &[
                ("pedal_model", ParamValue::Enum("fuzz_ge".into())),
                ("mix", ParamValue::Float(0.8)),
            ],
        ),
        (
            "analog_comp (fet_1176)",
            "analog_comp",
            &[
                ("comp_model", ParamValue::Enum("fet_1176".into())),
                ("threshold_db", ParamValue::Float(-24.0)),
            ],
        ),
        (
            "analog_comp (vca_bus)",
            "analog_comp",
            &[
                ("comp_model", ParamValue::Enum("vca_bus".into())),
                ("threshold_db", ParamValue::Float(-24.0)),
            ],
        ),
        (
            "analog_reverb (spring)",
            "analog_reverb",
            &[("reverb_model", ParamValue::Enum("spring_tank".into()))],
        ),
        (
            "analog_reverb (emt_plate)",
            "analog_reverb",
            &[("reverb_model", ParamValue::Enum("emt_plate".into()))],
        ),
        (
            "analog_delay (tri_tap)",
            "analog_delay",
            &[
                ("delay_model", ParamValue::Enum("tape_echo".into())),
                ("head_mode", ParamValue::Enum("tri_tap".into())),
            ],
        ),
    ];
    let mut st = EffectState::default();
    let mut in_l = vec![0.0f32; block_len];
    let mut in_r = vec![0.0f32; block_len];
    for (i, (sl, sr_)) in in_l.iter_mut().zip(in_r.iter_mut()).enumerate() {
        let s = (i as f32 * 0.05).sin() * 0.4;
        *sl = s;
        *sr_ = s;
    }
    for &(label, name, ov) in fx_cases {
        let mut e = Effect::builtin(FxId::new(), name);
        for (k, v) in ov {
            e.params.insert((*k).into(), v.clone());
        }
        let p = bake_effect(&e, SR, &|_| None).unwrap();
        st.ensure_kind(&p);
        // ウォームアップ
        for _ in 0..16 {
            l.copy_from_slice(&in_l);
            r.copy_from_slice(&in_r);
            st.process_block(&p, &mut l, &mut r, None);
        }
        let mut runs = [0.0f64; 3];
        for slot in &mut runs {
            let t0 = Instant::now();
            for _ in 0..blocks {
                l.copy_from_slice(&in_l);
                r.copy_from_slice(&in_r);
                st.process_block(&p, &mut l, &mut r, None);
                black_box(&l);
            }
            *slot = t0.elapsed().as_nanos() as f64 / total_samples;
        }
        runs.sort_by(|a, b| a.total_cmp(b));
        println!("  {label:28}: {:7.1} ns/sample", runs[1]);
    }
}
