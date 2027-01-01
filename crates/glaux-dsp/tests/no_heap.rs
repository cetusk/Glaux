//! 内蔵の音源・エフェクトと畳み込みリバーブの処理は、オーディオスレッドで呼ばれるのでヒープを使わない。

mod common;

use glaux_core::{Effect, FxId};
use glaux_dsp::convolver::ConvEngine;
use glaux_dsp::{
    bake_effect, bake_instrument, effect_catalog, AcousticStage, EffectState, InstrumentParams,
    VoiceState, ACOUSTIC_BOW_MODELS, ACOUSTIC_PERC_MODELS, ACOUSTIC_STRING_MODELS,
    ACOUSTIC_WIND_MODELS, ELECTRIC_STRING_MODELS,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// 数えている間の、このスレッドの確保と解放の回数
struct Counting;
thread_local! {
    static WATCH: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}
fn note_heap_use() {
    if WATCH.try_with(Cell::get).unwrap_or(false) {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
    }
}
// 確保と解放は System にそのまま任せ、回数だけ数える
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note_heap_use();
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        note_heap_use();
        System.dealloc(p, l)
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

/// `f` の間にこのスレッドがヒープを使った回数
fn heap_uses(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    WATCH.with(|w| w.set(true));
    f();
    WATCH.with(|w| w.set(false));
    COUNT.with(Cell::get)
}

fn noise(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| ((i * 7919) % 1000) as f32 / 1000.0 - 0.5)
        .collect()
}

#[test]
fn convolution_never_touches_the_heap_after_it_is_built() {
    assert!(heap_uses(|| drop(vec![1u8; 64])) >= 2, "数えられている");
    // 段が 1 つ・2 つ・3 つになる長さ
    for len in [400, 10_000, 384_000] {
        let ir = noise(len);
        let eng = ConvEngine::new(&ir, &ir, 48_000.0, 48_000.0, 1.0);
        let other = eng.fresh();
        let (mut l, mut r) = (noise(60_000), noise(60_000));
        for e in [&eng, &other] {
            // 作った後の最初の 1 回から
            let n = heap_uses(|| {
                for (l, r) in l.chunks_mut(300).zip(r.chunks_mut(300)) {
                    e.process_block(l, r, 0.4, 1.0);
                }
                e.clear();
                e.process_block(&mut l, &mut r, 0.4, 1.0);
            });
            assert_eq!(n, 0, "IR {len}");
        }
    }
}

/// 生の弦楽器: 弾く・離す・ペダルを踏む・楽器と録り方を変える・響きを消すを、オーディオスレッドで行う
#[test]
fn acoustic_strings_never_touch_the_heap_after_the_stage_is_built() {
    use glaux_core::{Articulation, Device, ParamValue};
    glaux_dsp::string_pool::init();
    let mut stage = AcousticStage::new(48_000.0);
    let (mut mid, mut side) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let (mut a, mut b) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    for (i, model) in ACOUSTIC_STRING_MODELS.into_iter().enumerate() {
        let mut d = Device::builtin("acoustic_string");
        let choice = |s: &str| ParamValue::Enum(s.into());
        d.params.insert("model".into(), choice(model));
        let miking = ["xy", "ms", "auto", "ab_spaced", "ortf"][i];
        d.params.insert("miking".into(), choice(miking));
        let mut p = bake_instrument(Some(&d)).1;
        for sr in [48_000.0, 96_000.0] {
            let n = heap_uses(|| {
                let arts = [
                    Articulation::Accent,
                    Articulation::GhostNote,
                    Articulation::Slap,
                    Articulation::PinchHarmonic,
                    Articulation::Tremolo,
                    Articulation::Scoop,
                    Articulation::Fall,
                    Articulation::Trill,
                ];
                let mut v = [(28u8, 0), (40, 1), (64, 2), (88, 3)].map(|(key, idx)| {
                    let hz = 440.0 * 2.0f32.powf((key as f32 - 69.0) / 12.0);
                    VoiceState::start_variant(&p, hz, key, 0.8, arts[(i + idx) % arts.len()], sr, 3)
                });
                for block in 0..60 {
                    mid.fill(0.0);
                    side.fill(0.0);
                    for (vi, v) in v.iter_mut().enumerate() {
                        v.set_mod_wheel(if block > 20 { 0.5 } else { 0.0 });
                        if block == 15 && v.can_glide() {
                            let hz = 110.0 * (1 + vi) as f32 * 1.12;
                            v.glide_to(hz, Articulation::Legato, sr);
                        }
                        if block == 28 && v.can_glide() {
                            let hz = 110.0 * (1 + vi) as f32 * 1.25;
                            v.glide_to(hz, Articulation::Portamento, sr);
                        }
                        if block == 40 {
                            v.note_off();
                        }
                        v.render_block(&p, &mut a, &mut b, true);
                        for k in 0..512 {
                            mid[k] += a[k];
                            side[k] += b[k];
                        }
                    }
                    let x = block as f32 / 60.0;
                    for name in [
                        "pedal",
                        "body_size",
                        "distance_m",
                        "angle_deg",
                        "sympathetic",
                    ] {
                        assert!(p.set_continuous(name, x));
                    }
                    if let InstrumentParams::AcousticString(p) = &p {
                        stage.follow(p, 1.0 - x, 1 << 40 | 1 << (45 + block));
                    }
                    stage.process_block(&mut mid, &mut side);
                }
                stage.reset();
            });
            assert_eq!(n, 0, "{model} {sr}");
        }
    }
}

/// 弓の弦と管楽器: 鳴らす・つなぐ・つまみと強さを動かす・離す・楽器を替える(段は同じものを使い回す)
#[test]
fn bowed_and_blown_instruments_never_touch_the_heap() {
    use glaux_core::{Articulation, Device, ParamValue};
    use glaux_dsp::AcousticPatch;
    glaux_dsp::string_pool::init();
    let mut stage = AcousticStage::new(48_000.0);
    let (mut mid, mut side) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let (mut a, mut b) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let bows = ACOUSTIC_BOW_MODELS.iter().map(|m| ("acoustic_bow", *m));
    let winds = ACOUSTIC_WIND_MODELS.iter().map(|m| ("acoustic_wind", *m));
    for (inst, model) in bows.chain(winds) {
        let mut d = Device::builtin(inst);
        d.params
            .insert("model".into(), ParamValue::Enum(model.into()));
        let mut p = bake_instrument(Some(&d)).1;
        for sr in [48_000.0, 96_000.0] {
            let n = heap_uses(|| {
                let arts = [
                    Articulation::Accent,
                    Articulation::PalmMute,
                    Articulation::Harmonic,
                    Articulation::Vibrato,
                    Articulation::GhostNote,
                    Articulation::Slap,
                    Articulation::PinchHarmonic,
                    Articulation::Tremolo,
                    Articulation::Fall,
                    Articulation::Scoop,
                    Articulation::Trill,
                ];
                let mut v = [(40u8, 0), (52, 4), (64, 5), (79, 7)].map(|(key, art)| {
                    let hz = 440.0 * 2.0f32.powf((key as f32 - 69.0) / 12.0);
                    VoiceState::start_variant(&p, hz, key, 0.8, arts[art % arts.len()], sr, 3)
                });
                for block in 0..60 {
                    mid.fill(0.0);
                    side.fill(0.0);
                    for (i, v) in v.iter_mut().enumerate() {
                        v.set_mod_wheel(if block > 20 { 0.5 } else { 0.0 });
                        if block % 13 == 12 && v.can_glide() {
                            let hz = 110.0 * (1 + i) as f32 * 1.06f32.powi(block);
                            v.glide_to(hz, Articulation::Legato, sr);
                        }
                        if block == 40 {
                            v.note_off();
                        }
                        v.render_block(&p, &mut a, &mut b, true);
                        for k in 0..512 {
                            mid[k] += a[k];
                            side[k] += b[k];
                        }
                    }
                    let x = block as f32 / 60.0;
                    for name in [
                        "body_size",
                        "distance_m",
                        "angle_deg",
                        "attack",
                        "vibrato",
                        "brightness",
                    ] {
                        assert!(p.set_continuous(name, x));
                    }
                    for name in ["bow_pressure", "bow_position", "breath", "growl", "mute"] {
                        p.set_continuous(name, x);
                    }
                    if let Some(p) = AcousticPatch::of(&p) {
                        stage.follow(p, 0.0, 0);
                    }
                    stage.process_block(&mut mid, &mut side);
                }
                stage.reset();
            });
            assert_eq!(n, 0, "{inst} {model} {sr}");
        }
    }
}

/// 打楽器と効果音: 連打する・止める・つまみを端から端まで動かす・楽器を替える(段は同じものを使い回す)
#[test]
fn struck_and_scraped_things_never_touch_the_heap() {
    use glaux_core::{Articulation, Device, ParamValue};
    use glaux_dsp::AcousticPatch;
    glaux_dsp::string_pool::init();
    let mut stage = AcousticStage::new(48_000.0);
    let (mut mid, mut side) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let (mut a, mut b) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let mut voices: Vec<Option<VoiceState>> = (0..8).map(|_| None).collect();
    for model in ACOUSTIC_PERC_MODELS {
        let mut d = Device::builtin("acoustic_perc");
        d.params
            .insert("model".into(), ParamValue::Enum(model.into()));
        let mut p = bake_instrument(Some(&d)).1;
        for sr in [48_000.0, 96_000.0] {
            let n = heap_uses(|| {
                let arts = [
                    Articulation::Normal,
                    Articulation::Accent,
                    Articulation::PalmMute,
                    Articulation::Staccato,
                    Articulation::Bend,
                    Articulation::GhostNote,
                    Articulation::Slap,
                    Articulation::Tremolo,
                ];
                for block in 0..80usize {
                    mid.fill(0.0);
                    side.fill(0.0);
                    if block % 4 == 0 {
                        // 前の声を残したまま、次を叩く
                        let i = block / 4;
                        let key = 34 + (i * 7 % 40) as u8;
                        let hz = 440.0 * 2.0f32.powf((key as f32 - 69.0) / 12.0);
                        let art = arts[i % arts.len()];
                        let v = VoiceState::start_variant(&p, hz, key, 0.9, art, sr, i as u32);
                        voices[i % 8] = Some(v);
                    }
                    for (i, v) in voices.iter_mut().enumerate() {
                        let Some(v) = v else { continue };
                        if (block + i) % 11 == 10 {
                            v.note_off();
                        }
                        let n = v.render_block(&p, &mut a, &mut b, true).frames;
                        for k in 0..n {
                            mid[k] += a[k];
                            side[k] += b[k];
                        }
                    }
                    let x = block as f32 / 80.0;
                    for name in [
                        "material",
                        "mallet_hardness",
                        "strike_pos",
                        "tension_drop",
                        "snare_buzz",
                        "shimmer",
                        "damping",
                        "size",
                        "noise_detail",
                        "room_mic",
                        "preamp",
                    ] {
                        assert!(p.set_continuous(name, x));
                    }
                    if let Some(p) = AcousticPatch::of(&p) {
                        stage.follow(p, 0.0, 0);
                    }
                    stage.process_block(&mut mid, &mut side);
                }
                voices.iter_mut().for_each(|v| *v = None);
                stage.reset();
            });
            assert_eq!(n, 0, "{model} {sr}");
        }
    }
}

/// エレキギターとエレキベース: 6 モデルすべて・全連続つまみ操作・96kHz 最低音までヒープ確保ゼロ
#[test]
fn electric_strings_never_touch_the_heap() {
    use glaux_core::{Articulation, Device, ParamValue};
    glaux_dsp::string_pool::init();
    let (mut mid, mut side) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let mut voices: Vec<Option<VoiceState>> = (0..6).map(|_| None).collect();
    for model in ELECTRIC_STRING_MODELS {
        let mut d = Device::builtin("electric_string");
        d.params
            .insert("model".into(), ParamValue::Enum(model.into()));
        let mut p = bake_instrument(Some(&d)).1;
        for sr in [48_000.0, 96_000.0] {
            let n = heap_uses(|| {
                let arts = [
                    Articulation::Normal,
                    Articulation::PalmMute,
                    Articulation::Harmonic,
                    Articulation::Legato,
                    Articulation::Accent,
                    Articulation::Bend,
                    Articulation::GhostNote,
                    Articulation::Slap,
                    Articulation::PinchHarmonic,
                    Articulation::Tremolo,
                    Articulation::Fall,
                    Articulation::Scoop,
                    Articulation::Trill,
                ];
                for block in 0..60usize {
                    if block % 5 == 0 {
                        let i = block / 5;
                        let key = if model.contains("bass") {
                            28 + (i * 5 % 24) as u8
                        } else {
                            40 + (i * 5 % 36) as u8
                        };
                        let hz = 440.0 * 2.0f32.powf((key as f32 - 69.0) / 12.0);
                        let art = arts[i % arts.len()];
                        voices[i % 6] = Some(VoiceState::start_variant(
                            &p, hz, key, 0.9, art, sr, i as u32,
                        ));
                    }
                    let x = block as f32 / 60.0;
                    for name in [
                        "pick_pos",
                        "pick_hardness",
                        "palm_mute",
                        "tone",
                        "volume",
                        "sustain",
                        "string_age",
                        "body_resonance",
                        "noise_detail",
                    ] {
                        assert!(p.set_continuous(name, x));
                    }
                    for (i, v) in voices.iter_mut().enumerate() {
                        let Some(v) = v else { continue };
                        if (block + i) % 11 == 4 && v.can_glide() {
                            let hz = if model.contains("bass") { 65.4 } else { 220.0 }
                                * 1.06f32.powi((i as i32) + 1);
                            let art = if i % 2 == 0 {
                                Articulation::Legato
                            } else {
                                Articulation::Portamento
                            };
                            v.glide_to(hz, art, sr);
                        }
                        if (block + i) % 13 == 12 {
                            v.note_off();
                        }
                        v.render_block(&p, &mut mid, &mut side, true);
                    }
                }
                voices.iter_mut().for_each(|v| *v = None);
            });
            assert_eq!(n, 0, "{model} {sr}");
        }
    }
}

#[test]
fn no_effect_touches_the_heap_while_processing() {
    let mut st = EffectState::default();
    let (mut l, mut r) = (noise(48_000), noise(48_000));
    let key = noise(512);
    for info in effect_catalog() {
        let Some(p) = bake_effect(&Effect::builtin(FxId::new(), info.name), 48_000.0, &|_| {
            Some(0)
        }) else {
            continue;
        };
        // 種類の切り替えも含めて
        let n = heap_uses(|| {
            st.ensure_kind(&p);
            for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                st.set_clock(0.0, 0.04);
                let key = &key[..l.len()];
                st.process_block(&p, l, r, Some(key));
            }
            st.flush(&p);
        });
        assert_eq!(n, 0, "{}", info.name);
    }
}

/// 歪みの追加のつまみ(低域の分離・2 倍・自動の音量・形)と金属のエフェクト、disperser・freq_shift・母音とコムの
/// auto_filter・小さい音を持ち上げる multiband・ボコーダー・グラニュラーディレイ・帯域だけの deesser・リバーブのダッキングとフリーズ・アンプの各キャビネットは、鳴っている途中でつまみをオートメーションで動かしても
/// (係数を求め直しても)ヒープを使わない
#[test]
fn metal_and_split_distortion_never_touch_the_heap_while_automated() {
    use glaux_core::ParamValue;
    let bake = |name: &str, params: &[(&str, ParamValue)]| {
        let mut e = Effect::builtin(FxId::new(), name);
        for (k, v) in params {
            e.params.insert((*k).to_owned(), v.clone());
        }
        bake_effect(&e, 48_000.0, &|_| None).unwrap()
    };
    let choice = |s: &str| ParamValue::Enum(s.into());
    let mut cases = vec![
        (
            bake("resonator", &[("decay", ParamValue::Float(0.98))]),
            ["freq_hz", "inharmonic", "decay", "damping_hz"],
        ),
        (
            bake(
                "ring_mod",
                &[
                    ("waveform", choice("square")),
                    ("lfo_rate", ParamValue::Float(5.0)),
                ],
            ),
            ["freq_hz", "lfo_depth", "stereo_offset", "mix"],
        ),
        (
            bake("disperser", &[("amount", ParamValue::Float(32.0))]),
            ["freq_hz", "pinch", "amount", "mix"],
        ),
        (
            bake("freq_shift", &[("stereo_invert", ParamValue::Bool(true))]),
            ["shift_hz", "fine_hz", "feedback", "stereo_invert"],
        ),
        (
            bake("multiband", &[("upward", ParamValue::Float(1.0))]),
            ["upward", "up_threshold_db", "depth", "time"],
        ),
        (
            bake("vocoder", &[("mix", ParamValue::Float(0.8))]),
            ["bands", "shift", "release_ms", "unvoiced"],
        ),
        (
            bake("grain_delay", &[("mix", ParamValue::Float(1.0))]),
            ["delay_ms", "grain_ms", "pitch", "spray"],
        ),
        (
            bake("studio_mic", &[("miking", choice("ortf"))]),
            ["distance_m", "angle_deg", "room_mic", "preamp"],
        ),
        (
            bake("studio_mic", &[("room", choice("dry_close"))]),
            ["distance_m", "width", "preamp", "mix"],
        ),
        (
            bake("deesser", &[("split", ParamValue::Bool(true))]),
            ["freq", "threshold_db", "range_db", "split"],
        ),
    ];
    for mode in ["formant", "comb"] {
        cases.push((
            bake(
                "auto_filter",
                &[
                    ("mode", choice(mode)),
                    ("resonance", ParamValue::Float(0.9)),
                ],
            ),
            ["cutoff", "resonance", "depth", "env_amount"],
        ));
    }
    for character in ["hall", "shimmer", "metallic"] {
        cases.push((
            bake(
                "reverb",
                &[
                    ("character", choice(character)),
                    ("early", ParamValue::Float(0.5)),
                ],
            ),
            ["duck", "freeze", "size", "gate_ms"],
        ));
    }
    for cab in ["default", "clean", "british", "modern", "bass", "off"] {
        cases.push((
            bake("amp", &[("cab", choice(cab))]),
            ["gain_db", "tone", "presence", "level_db"],
        ));
    }
    for (amp_model, room) in [
        ("clean_twin", "wood_room"),
        ("chime_ac", "dead_booth"),
        ("brit_plexi", "dead_booth"),
        ("modern_highgain", "wood_room"),
        ("bass_svt", "dry_close"),
    ] {
        cases.push((
            bake(
                "tube_amp",
                &[
                    ("amp_model", choice(amp_model)),
                    ("room", choice(room)),
                    ("mix", ParamValue::Float(0.85)),
                ],
            ),
            ["gain", "tight", "sag", "mic_pos"],
        ));
    }
    for pedal_model in ["ts_mid", "rat_hard", "fuzz_ge", "klon_clean"] {
        cases.push((
            bake(
                "pedal_drive",
                &[
                    ("pedal_model", choice(pedal_model)),
                    ("mix", ParamValue::Float(0.9)),
                ],
            ),
            ["drive", "tone", "tight", "clean_blend"],
        ));
    }
    for comp_model in ["fet_1176", "opto_la2a", "vca_bus"] {
        cases.push((
            bake("analog_comp", &[("comp_model", choice(comp_model))]),
            ["threshold_db", "ratio", "color", "mix"],
        ));
    }
    for reverb_model in ["spring_tank", "emt_plate"] {
        cases.push((
            bake("analog_reverb", &[("reverb_model", choice(reverb_model))]),
            ["decay_s", "drip", "damping", "mix"],
        ));
    }
    for (delay_model, head_mode) in [
        ("tape_echo", "tri_tap"),
        ("bbd_delay", "ping_pong"),
        ("bbd_chorus", "single"),
    ] {
        cases.push((
            bake(
                "analog_delay",
                &[
                    ("delay_model", choice(delay_model)),
                    ("head_mode", choice(head_mode)),
                ],
            ),
            ["time_ms", "feedback", "wow_flutter", "saturation"],
        ));
    }
    for mode in ["tanh", "asymmetric", "fold", "hard"] {
        cases.push((
            bake(
                "distortion",
                &[
                    ("mode", choice(mode)),
                    ("low_cut", ParamValue::Float(120.0)),
                    ("oversample", ParamValue::Bool(true)),
                    ("auto_gain", ParamValue::Bool(true)),
                ],
            ),
            ["drive_db", "low_cut", "tone", "mix"],
        ));
    }
    let mut st = EffectState::default();
    let (mut l, mut r) = (noise(24_000), noise(24_000));
    for (k, (mut p, names)) in cases.into_iter().enumerate() {
        let n = heap_uses(|| {
            st.ensure_kind(&p);
            for (i, (l, r)) in l.chunks_mut(128).zip(r.chunks_mut(128)).enumerate() {
                for (j, name) in names.iter().enumerate() {
                    assert!(p.set_continuous(name, ((i + j) % 40) as f32 * 0.5, 48_000.0));
                }
                st.process_block(&p, l, r, None);
            }
            st.flush(&p);
        });
        assert_eq!(n, 0, "{k} 番目");
        assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{k} 番目");
    }
}

/// 物理楽器の収音は、録り方・放射点を鳴っている途中で変えてもヒープを使わない
#[test]
fn the_studio_stage_never_touches_the_heap() {
    use glaux_dsp::{Miking, RoomKind, SourcePoint, StudioMicSetup, StudioMicStage};
    let point = |x: f32| SourcePoint {
        pos: [x, 0.0, 0.1],
        directivity_hf: 0.5,
    };
    let setup = StudioMicSetup::default();
    let mut stage = StudioMicStage::new(setup, &[point(-0.3), point(0.3)], 48_000.0);
    let (a, b) = (noise(300), noise(300));
    let (mut l, mut r) = ([0.0f32; 300], [0.0f32; 300]);
    let n = heap_uses(|| {
        for k in 0..100 {
            if k % 20 == 7 {
                stage.set_setup(StudioMicSetup {
                    room: [RoomKind::DrumRoom, RoomKind::DryClose][k / 20 % 2],
                    miking: [Miking::Ms, Miking::Ortf][k / 20 % 2],
                    distance_m: k as f32 * 0.02,
                    ..setup
                });
            }
            if k % 30 == 11 {
                stage.set_sources(&[point(-0.1), point(0.2), point(0.5)][..1 + k / 30 % 3]);
            }
            stage.process_multi_source(&[&a, &b], &mut l, &mut r);
        }
        stage.reset();
    });
    assert_eq!(n, 0);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
}

/// 声ごとのモジュレーターを 2 本とも全部の行き先へ掛け、鳴っている途中でつまみも動かす
#[test]
fn voice_modulators_never_touch_the_heap() {
    use glaux_core::{Device, ParamValue};
    use glaux_dsp::tone::mod_dests;
    let (mut mid, mut side) = ([0.0f32; 128], [0.0f32; 128]);
    for name in ["subtractive", "wavetable", "fm", "fm4", "additive"] {
        let mut d = Device::builtin(name);
        for k in 1..=2 {
            for dest in mod_dests(name).unwrap() {
                d.params
                    .insert(format!("mod{k}_{dest}"), ParamValue::Float(0.4));
            }
        }
        for (key, shape) in [("mod1_shape", "yoi"), ("mod2_shape", "random")] {
            d.params.insert(key.into(), ParamValue::Enum(shape.into()));
        }
        let mut p = glaux_dsp::bake_instrument(Some(&d)).1;
        let n = heap_uses(|| {
            let mut v = glaux_dsp::VoiceState::start_variant(
                &p,
                110.0,
                45,
                0.9,
                Default::default(),
                common::SR,
                7,
            );
            for k in 0..200 {
                assert!(p.set_continuous("mod1_rate", (k % 9) as f32));
                assert!(p.set_continuous("mod2_pitch", (k % 3) as f32 * 0.1));
                v.render_block(&p, &mut mid, &mut side, false);
            }
        });
        assert_eq!(n, 0, "{name}");
    }
}

/// 2 本目のオシレータ・パルス幅・lfsr・音程のエンベロープと、母音・コムのフィルタ(コムの遅延線は置き場から
/// 借りて、声を捨てると返す)。鳴っている途中でつまみを動かし、フィルタの種類を切り替えても
#[test]
fn extended_synth_voices_never_touch_the_heap() {
    use glaux_core::{Device, ParamValue};
    glaux_dsp::string_pool::init();
    let (mut mid, mut side) = ([0.0f32; 128], [0.0f32; 128]);
    for (name, filter, other) in [
        ("subtractive", "comb", "formant"),
        ("subtractive", "formant", "comb"),
        ("wavetable", "comb", "lp12"),
    ] {
        let bake = |filter: &str| {
            let mut d = Device::builtin(name);
            for (k, v) in [
                ("filter_type", filter),
                ("waveform", "square"),
                ("noise_color", "lfsr"),
            ] {
                d.params.insert(k.into(), ParamValue::Enum(v.into()));
            }
            for (k, v) in [
                ("unison", 5.0),
                ("spread", 0.7),
                ("noise", 0.3),
                ("osc2_level", 0.8),
                ("pulse_width", 0.2),
                ("mod1_pw", 0.4),
                ("pitch_env_semi", 24.0),
                ("pitch_env_decay", 0.3),
                ("resonance", 0.9),
            ] {
                d.params.insert(k.into(), ParamValue::Float(v));
            }
            d.params.insert("osc2_sync".into(), ParamValue::Bool(true));
            glaux_dsp::bake_instrument(Some(&d)).1
        };
        let (mut a, b) = (bake(filter), bake(other));
        // 置き場の本数より多く鳴らしては捨てても、足りなくならない
        for _ in 0..40 {
            let n = heap_uses(|| {
                let mut voices: [_; 32] = std::array::from_fn(|k| {
                    let f = 55.0 * (k + 1) as f32;
                    glaux_dsp::VoiceState::start(&a, f, 45, 0.9, Default::default(), common::SR)
                });
                for k in 0..6 {
                    assert!(a.set_continuous("cutoff", 200.0 + k as f32 * 900.0));
                    assert!(a.set_continuous("pitch_env_semi", 12.0));
                    for v in &mut voices {
                        let p = if k == 4 { &b } else { &a };
                        v.render_block(p, &mut mid, &mut side, false);
                    }
                }
            });
            assert_eq!(n, 0, "{name} {filter}");
            assert!(mid.iter().all(|v| v.is_finite()));
        }
        assert!(mid.iter().any(|v| *v != 0.0), "{name} {filter}");
    }
}

/// 全音源: 鳴らし始めから、まとめて作り、離して、捨てるまで
#[test]
fn no_instrument_touches_the_heap_while_sounding() {
    // 撥弦の弦とコムのフィルタの置き場は、レンダラを作るときに確保する
    glaux_dsp::string_pool::init();
    let (mut mid, mut side) = ([0.0f32; 128], [0.0f32; 128]);
    for c in common::cases(12) {
        let n = heap_uses(|| {
            let mut v = c.start();
            for k in 0..common::LEN / 128 {
                if k == common::OFF / 128 {
                    v.note_off();
                }
                // 半端な長さでも
                let n = 128 - (k % 3) * 41;
                if v.render_block(&c.params, &mut mid[..n], &mut side[..n], true)
                    .frames
                    < n
                {
                    break;
                }
            }
        });
        assert_eq!(n, 0, "{}", c.name);
    }
}
