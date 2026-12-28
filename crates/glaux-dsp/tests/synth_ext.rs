//! subtractive の 2 本目のオシレータ・ハードシンク・パルス幅・lfsr の雑音、音程のエンベロープ、
//! 母音(formant)とコム(comb)のフィルタ。既定のままなら従来の音とビット単位で同じことも確かめる。

use glaux_core::{Articulation, Device, ParamValue};
use glaux_dsp::{bake_instrument, InstrumentParams, VoiceState};

const SR: f32 = 48_000.0;

/// "名前=値" の並びからつまみを焼き込む
fn bake(name: &str, knobs: &str) -> InstrumentParams {
    let mut d = Device::builtin(name);
    for kv in knobs.split_whitespace() {
        let (k, v) = kv.split_once('=').unwrap();
        let v = match (v.parse::<f64>(), v) {
            (Ok(f), _) => ParamValue::Float(f),
            (_, "true") => ParamValue::Bool(true),
            (_, "false") => ParamValue::Bool(false),
            _ => ParamValue::Enum(v.into()),
        };
        d.params.insert(k.into(), v);
    }
    bake_instrument(Some(&d)).1
}

fn render_art(p: &InstrumentParams, freq: f32, n: usize, art: Articulation) -> Vec<(f32, f32)> {
    let mut v = VoiceState::start_variant(p, freq, 57, 0.8, art, SR, 5);
    let (mut out, mut m, mut s) = (Vec::with_capacity(n), [0.0f32; 128], [0.0f32; 128]);
    while out.len() < n {
        let r = v.render_block(p, &mut m, &mut s, false);
        out.extend(
            m.iter()
                .zip(&s)
                .take(r.frames)
                .map(|(m, s)| (*m, if r.stereo { *s } else { 0.0 })),
        );
    }
    out.truncate(n);
    out
}

fn render(p: &InstrumentParams, freq: f32, n: usize) -> Vec<f32> {
    render_art(p, freq, n, Articulation::Normal)
        .into_iter()
        .map(|x| x.0)
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// 周波数 `f` の成分の振幅(ハン窓の DFT)
fn bin(x: &[f32], f: f32) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    let n = x.len() as f64;
    for (i, v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n).cos();
        let a = std::f64::consts::TAU * f as f64 * i as f64 / SR as f64;
        re += *v as f64 * w * a.cos();
        im += *v as f64 * w * a.sin();
    }
    ((re * re + im * im).sqrt() * 4.0 / n) as f32
}

/// 鳴り続ける、フィルタをほぼ開いた音
const OPEN: &str = "sustain=1 attack=0.001 cutoff=12000 resonance=0 filter_env=0 ";

fn sub(knobs: &str) -> InstrumentParams {
    bake("subtractive", &format!("{OPEN}{knobs}"))
}

/// 1 秒鳴らした後の 1/2 秒
fn steady(p: &InstrumentParams, freq: f32) -> Vec<f32> {
    render(p, freq, 36_000).split_off(12_000)
}

#[test]
fn unused_knobs_are_bit_identical_to_the_original_sound() {
    // 量が 0 の 2 本目・深さ 0 の音程のエンベロープは、ほかのつまみをどう置いても音に関わらない
    let idle = "osc2_waveform=square osc2_semi=12 osc2_detune=-30 osc2_sync=true osc2_level=0 \
                pulse_width=0.5 mod1_pw=0 mod2_pw=0 pitch_env_semi=0 pitch_env_decay=1.5";
    for wave in ["saw", "square", "triangle", "sine"] {
        for more in [
            "",
            "unison=5 spread=0.7 analog=0.4 noise=0.2 sub=0.3",
            "filter_type=lp24 drive=0.5 mod1_cutoff=0.5 mod1_pitch=0.1",
        ] {
            let base = format!("waveform={wave} {more}");
            for art in [Articulation::Normal, Articulation::Vibrato] {
                let a = render_art(&bake("subtractive", &base), 220.0, 12_000, art);
                let b = render_art(
                    &bake("subtractive", &format!("{base} {idle}")),
                    220.0,
                    12_000,
                    art,
                );
                assert!(a.iter().any(|x| x.0.abs() > 0.01));
                assert!(a == b, "{wave} [{more}]");
            }
        }
    }
    let a = render(&bake("wavetable", ""), 220.0, 12_000);
    let b = render(
        &bake("wavetable", "pitch_env_semi=0 pitch_env_decay=1.5"),
        220.0,
        12_000,
    );
    assert!(a == b);
    // 矩形波以外ではパルス幅は関わらない
    let a = render(&sub("waveform=saw"), 220.0, 12_000);
    let b = render(
        &sub("waveform=saw pulse_width=0.2 mod1_pw=0.5"),
        220.0,
        12_000,
    );
    assert!(a == b);
}

#[test]
fn second_oscillator_adds_its_own_pitch() {
    let one = steady(&sub("waveform=sine"), 220.0);
    let two = steady(
        &sub("waveform=sine osc2_level=0.5 osc2_waveform=sine osc2_semi=7 osc2_detune=0"),
        220.0,
    );
    let fifth = 220.0 * 2f32.powf(7.0 / 12.0);
    let ratio = bin(&two, fifth) / bin(&two, 220.0);
    assert!((ratio - 0.5).abs() < 0.03, "5 度上が半分の量: {ratio}");
    assert!(bin(&one, fifth) < 0.01 * bin(&one, 220.0));
    assert!((bin(&two, 220.0) / bin(&one, 220.0) - 1.0).abs() < 0.02);
    // 細かいずれは、ゆっくりしたうねりになる(同じ高さなら 1 周ごとに同じ音)
    let beat = |cents: f32| {
        let x = render(
            &sub(&format!("osc2_level=1 osc2_detune={cents}")),
            220.0,
            96_000,
        );
        let e: Vec<f32> = x[4800..].chunks(2400).map(rms).collect();
        e.iter().copied().fold(0.0f32, f32::max) / e.iter().copied().fold(f32::MAX, f32::min)
    };
    assert!(beat(0.0) < 1.05 && beat(10.0) > 1.3, "{}", beat(10.0));
    // ユニゾンの広がりにも同じ位置で乗る
    let wide = render_art(
        &sub("osc_level=0 osc2_level=1 unison=5 spread=1"),
        220.0,
        12_000,
        Articulation::Normal,
    );
    assert!(wide.iter().any(|x| x.1.abs() > 0.02));
}

#[test]
fn hard_sync_keeps_the_pitch_and_does_not_alias() {
    // 2 本目だけを聴く。半端な音程でも、元の波形の倍音にしか成分が出ない
    let f0 = 1000.0;
    for wave in ["saw", "square", "triangle", "sine"] {
        let make = |sync: bool| {
            steady(
                &sub(&format!(
                    "osc_level=0 osc2_level=1 osc2_waveform={wave} osc2_semi=9.3 osc2_detune=0 osc2_sync={sync}"
                )),
                f0,
            )
        };
        let own = f0 * 2f32.powf(9.3 / 12.0);
        let (synced, free) = (make(true), make(false));
        assert!(
            bin(&free, own) > 20.0 * bin(&free, f0),
            "{wave}: 素では自分の高さ"
        );
        let total = rms(&synced);
        assert!(bin(&synced, f0) > 0.2 * total, "{wave}: 元の高さが鳴る");
        assert!(
            bin(&synced, own) < 0.02 * total,
            "{wave}: 自分の高さは消える"
        );
        // 倍音の間(折り返しが出る所)は静か
        for between in [1350.0f32, 2430.0, 3620.0, 5570.0] {
            let b = bin(&synced, between);
            assert!(b < 0.03 * total, "{wave} {between}Hz: {b} / {total}");
        }
    }
    // シンクの比を上げると明るくなる(ギラつく)
    let bright = |semi: f32| {
        let x = steady(
            &sub(&format!(
                "osc_level=0 osc2_level=1 osc2_semi={semi} osc2_sync=true"
            )),
            110.0,
        );
        let d: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
        rms(&d) / rms(&x)
    };
    assert!(bright(24.0) > 1.3 * bright(5.0));
}

#[test]
fn pulse_width_sets_which_harmonics_disappear() {
    let f0 = 200.0;
    let h = |pw: f32, k: f32| {
        let x = steady(&sub(&format!("waveform=square pulse_width={pw}")), f0);
        bin(&x, f0 * k)
    };
    // 0.5 は偶数倍音なし、0.25 は 4 の倍数、0.125 は 8 の倍数が消える(矩形波の理屈どおり)
    assert!(h(0.5, 2.0) < 0.01 * h(0.5, 1.0));
    assert!(h(0.25, 2.0) > 0.5 * h(0.25, 1.0));
    assert!(h(0.25, 4.0) < 0.02 * h(0.25, 1.0));
    assert!(h(0.125, 4.0) > 0.3 * h(0.125, 1.0));
    assert!(h(0.125, 8.0) < 0.03 * h(0.125, 1.0));
    // 直流は出ない
    let x = steady(&sub("waveform=square pulse_width=0.1"), f0);
    let mean = x.iter().sum::<f32>() / x.len() as f32;
    assert!(mean.abs() < 0.01 * rms(&x), "{mean}");
    // 端の値でも消えたり壊れたりしない
    for pw in [0.05, 0.95] {
        assert!(h(pw, 1.0) > 0.01);
    }
}

#[test]
fn pulse_width_modulation_moves_the_timbre() {
    let p = sub("waveform=square mod1_hz=2 mod1_pw=0.8");
    let x = render(&p, 200.0, 48_000);
    // 山(パルスが太い所)と谷・中央で 2 倍音の強さが変わる
    let second = |at: f32| {
        let c = (at * SR) as usize;
        let w = &x[c - 1200..c + 1200];
        bin(w, 400.0) / bin(w, 200.0)
    };
    assert!(second(0.625) > 0.4, "{}", second(0.625));
    assert!(second(0.5) < 0.15, "{}", second(0.5));
    // 深さが大きすぎても範囲に収まる
    let wild = render(
        &sub("waveform=square pulse_width=0.9 mod1_pw=1 mod2_pw=1"),
        200.0,
        48_000,
    );
    assert!(wild.iter().all(|v| v.is_finite() && v.abs() < 2.0));
}

#[test]
fn lfsr_noise_is_metallic_and_follows_the_note() {
    let p = sub("osc_level=0 noise=1 noise_color=lfsr");
    let white = steady(&sub("osc_level=0 noise=1"), 240.0);
    for f in [120.0f32, 240.0, 480.0] {
        let x = steady(&p, f);
        // 1 周ごとに同じ形を繰り返す(弾いた高さの音程がある)
        let lag = (SR / f) as usize;
        let same: f32 = x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>()
            / x[lag..].iter().map(|v| v * v).sum::<f32>();
        assert!(same > 0.95, "{f}Hz: {same}");
        // 直流が乗らず、白色雑音と同じくらいの大きさ
        let mean = x.iter().sum::<f32>() / x.len() as f32;
        assert!(mean.abs() < 0.03 * rms(&x), "{f}Hz の直流 {mean}");
        let db = 20.0 * (rms(&x) / rms(&white)).log10();
        assert!(db.abs() < 4.0, "{f}Hz: {db} dB");
    }
}

#[test]
fn pitch_envelope_starts_off_and_lands_on_the_note() {
    for name in ["subtractive", "wavetable"] {
        let base = "sustain=1 attack=0.001 filter_env=0 cutoff=12000 waveform=sine position=0 ";
        let with = |semi: f32, decay: f32| {
            let p = bake(
                name,
                &format!("{base}pitch_env_semi={semi} pitch_env_decay={decay}"),
            );
            render(&p, 440.0, 48_000)
        };
        // 0 を下から上へ横切る回数 = 周波数
        let hz = |x: &[f32]| {
            let c = x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            c as f32 * SR / x.len() as f32
        };
        let up = with(24.0, 0.4);
        let down = with(-12.0, 0.4);
        assert!(hz(&up[..960]) > 1200.0, "{name}: {}", hz(&up[..960]));
        assert!(hz(&down[..4800]) < 400.0, "{name}: {}", hz(&down[..4800]));
        for x in [&up, &down] {
            let end = hz(&x[24_000..]);
            assert!((end - 440.0).abs() < 4.0, "{name}: 着地 {end}");
        }
        // 大きく上げた高い音でも壊れない
        let p = bake(name, &format!("{base}pitch_env_semi=48 pitch_env_decay=2"));
        assert!(render(&p, 8000.0, 24_000)
            .iter()
            .all(|v| v.is_finite() && v.abs() < 2.0));
    }
}

#[test]
fn formant_filter_speaks_vowels() {
    // ノコギリ波を通し、カットオフの位置で母音の山(F1・F2)のあたりの強さが入れ替わる
    let band = |fc: f32, lo: f32, hi: f32| {
        let p = bake(
            "subtractive",
            &format!("sustain=1 filter_env=0 filter_type=formant cutoff={fc} resonance=0.7"),
        );
        let x = steady(&p, 100.0);
        let mut e = 0.0f32;
        let mut f = 100.0;
        while f < hi {
            if f >= lo {
                e += bin(&x, f).powi(2);
            }
            f += 100.0;
        }
        e.sqrt()
    };
    // あ(200Hz)は 650・1080 付近、い(1131Hz)は 290 と 1870 付近
    assert!(band(200.0, 550.0, 1250.0) > 3.0 * band(200.0, 1600.0, 2200.0));
    assert!(band(1131.0, 1600.0, 2200.0) > 2.0 * band(1131.0, 550.0, 1250.0));
    // モジュレーターで揺らすと母音が動く
    let talk = |depth: f32| {
        let p = bake(
            "wavetable",
            &format!(
                "sustain=1 position=0.7 filter_type=formant cutoff=476 resonance=0.7 mod1_hz=4 mod1_cutoff={depth}"
            ),
        );
        let x = render(&p, 100.0, 48_000);
        let at = |t: f32| {
            let c = (t * SR) as usize;
            let w = &x[c - 1440..c + 1440];
            (bin(w, 1800.0) + bin(w, 1900.0)) / (bin(w, 700.0) + bin(w, 600.0))
        };
        at(0.5625) / at(0.6875)
    };
    assert!(talk(0.31) > 3.0, "{}", talk(0.31));
    assert!((talk(0.0) - 1.0).abs() < 0.2);
}

#[test]
fn comb_filter_rings_at_the_note() {
    // 雑音だけを通すと、弾いた高さの整数倍が鳴る(key_track 1・cutoff 261.63)
    for f in [130.0f32, 330.0] {
        let p = bake(
            "subtractive",
            "sustain=1 filter_env=0 osc_level=0 noise=1 filter_type=comb cutoff=261.63 key_track=1 resonance=0.95",
        );
        let x = render(&p, f, 96_000).split_off(24_000);
        // 中心の前後の帯の強さ
        let band = |f: f32| {
            (-3..=3)
                .map(|k| bin(&x, f + k as f32 * 2.0).powi(2))
                .sum::<f32>()
        };
        for k in [1.0, 2.0, 4.0] {
            assert!(band(f * k) > 20.0 * band(f * (k + 0.5)), "{f} × {k}");
        }
    }
    // 最大の共鳴・左右に広げた音・動くカットオフでも収まる
    for name in ["subtractive", "wavetable"] {
        let p = bake(
            name,
            "unison=7 spread=1 filter_type=comb cutoff=300 resonance=0.95 drive=1 mod1_hz=6 mod1_cutoff=1 mod1_res=1",
        );
        let x = render_art(&p, 55.0, 96_000, Articulation::Normal);
        assert!(x
            .iter()
            .all(|v| v.0.is_finite() && v.0.abs() < 4.0 && v.1.is_finite() && v.1.abs() < 4.0));
        assert!(
            x.iter().any(|v| v.1.abs() > 0.001),
            "{name}: 左右の差も鳴る"
        );
    }
}
