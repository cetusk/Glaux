use super::*;
use glaux_clap::testing::{gentle_info, steep_info};
use glaux_core::{AutomationLane, AutomationPoint, Curve, Device, Macro, Tick, TrackId, TrackKind};

fn builtin(name: &str, params: &[(&str, f64)]) -> Track {
    let mut t = Track::new(TrackId::new(), "試験", TrackKind::Midi);
    let mut d = Device::builtin(name);
    for (k, v) in params {
        d.params.insert((*k).to_owned(), ParamValue::Float(*v));
    }
    t.device = Some(d);
    t
}

fn plugin(info: glaux_clap::PluginInfo) -> Track {
    let mut t = builtin("subtractive", &[]);
    t.device = Some(Device {
        source: PluginSource::Clap {
            plugin_id: info.id.clone(),
            state: None,
        },
        params: Default::default(),
    });
    crate::plugins::add_plugin_for_test(info);
    t
}

fn with_fx(mut t: Track, name: &str, params: &[(&str, f64)]) -> Track {
    let mut e = Effect::builtin(FxId::new(), name);
    for (k, v) in params {
        e.params.insert((*k).to_owned(), ParamValue::Float(*v));
    }
    t.effects.push(e);
    t
}

/// 音の仕組みも、つまみの効き方の曲線も違う 6 つの音。`gentle` と `steep` は、つまみの曲線だけが違う偽の VST3
/// (`steep` は、切ってあるフィルタなどのつまみが本物より先に並ぶ)
fn six() -> Vec<(&'static str, Track)> {
    vec![
        (
            "subtractive",
            builtin(
                "subtractive",
                &[("cutoff", 2000.0), ("attack", 0.04), ("drive", 0.1)],
            ),
        ),
        (
            "wavetable",
            builtin("wavetable", &[("cutoff", 2500.0), ("attack", 0.04)]),
        ),
        ("fm", builtin("fm", &[("attack", 0.04), ("index", 2.0)])),
        (
            "fm4",
            builtin("fm4", &[("op1_attack", 0.04), ("op3_attack", 0.04)]),
        ),
        ("gentle", plugin(gentle_info())),
        ("steep", plugin(steep_info())),
    ]
}

fn run(t: &Track, goal: &[Goal], auto_fx: bool) -> Shaped {
    shape(
        &Project::new("x"),
        t,
        &SampleBank::default(),
        goal,
        auto_fx,
        None,
    )
    .unwrap()
}

/// 決めた動かし方を本当にトラックに書く
fn applied(t: &Track, s: &Shaped) -> Track {
    let mut p = Project::new("x");
    p.tracks = vec![t.clone()];
    for m in &s.moves {
        p.apply(&Command::SetParam {
            track: t.id.clone(),
            path: m.path.clone(),
            value: m.to.clone(),
        })
        .unwrap();
    }
    for (e, i) in &s.added {
        p.apply(&Command::AddEffect {
            track: t.id.clone(),
            effect: e.clone(),
            index: Some(*i),
        })
        .unwrap();
    }
    p.tracks[0].clone()
}

fn heard(t: &Track) -> PerceptualVector {
    measure_track(&Project::new("x"), t, &SampleBank::default(), None).unwrap()
}

fn spread(x: &[f32]) -> f32 {
    let max = x.iter().copied().fold(f32::MIN, f32::max);
    max - x.iter().copied().fold(f32::MAX, f32::min)
}

/// 平等さ: 同じ指示は、音源が違っても、つまみの曲線が違っても、同じだけ聞こえ方を変える。
/// つまみを決まった割合(範囲の 1/4)だけ動かす前のやり方では、同じ 2 つのプラグインで何倍も違う
#[test]
fn the_same_request_changes_every_instrument_equally() {
    for axis in [Axis::Brightness, Axis::Grit, Axis::Attack, Axis::Space] {
        let mut got = Vec::new();
        for (name, t) in six() {
            let s = run(&t, &[(axis, 0.3)], true);
            let r = s.results[0];
            println!("{:10} {name:12} {:+.3}", axis.key(), r.got);
            assert!(
                (r.got - 0.3).abs() <= 0.05,
                "{} {name}: {:+.3}",
                axis.key(),
                r.got
            );
            // 切ってあるフィルタ・歪み・2 つ目のエンベロープには触らない
            for m in &s.moves {
                let dead = ["Filter 2 Cutoff", "Fil B Cutoff", "Fil B Drive", "Env2 Atk"];
                assert!(!dead.contains(&m.label.as_str()), "{name}: {}", m.label);
            }
            assert!(!s.moves.is_empty() || !s.added.is_empty());
            got.push(r.got);
        }
        println!("{:10} 幅 {:.3}", axis.key(), spread(&got));
        assert!(spread(&got) <= 0.06, "{}: {got:?}", axis.key());
    }
    // 前のやり方との比較(カットオフを範囲の 1/4 上げる)
    let quarter = |t: &Track, id: u32| {
        let mut u = t.clone();
        let params = &mut u.device.as_mut().unwrap().params;
        let cur = if id == 1 { 0.5 } else { 0.8 };
        let to = f64::min(cur + 0.25, 1.0);
        params.insert(format!("clap:{id}"), ParamValue::Float(to));
        heard(&u).get(Axis::Brightness) - heard(t).get(Axis::Brightness)
    };
    let (gentle, steep) = (plugin(gentle_info()), plugin(steep_info()));
    let old = [quarter(&gentle, 1), quarter(&steep, 23)];
    println!("範囲の 1/4 を動かすと {old:?}");
    assert!(spread(&old) >= 0.3, "{old:?}");
}

/// 返した「後」の値は、曲に書いて鳴らした音の値そのもの(測った音と書く値がずれない)
#[test]
fn the_reported_result_is_what_the_track_sounds_like() {
    let goal = [(Axis::Brightness, 0.3), (Axis::Space, 0.4)];
    for (name, t) in six() {
        let s = run(&t, &goal, true);
        let real = heard(&applied(&t, &s));
        for (axis, _) in goal {
            let (a, b) = (s.after.get(axis), real.get(axis));
            assert!((a - b).abs() < 0.03, "{name} {}: {a} {b}", axis.key());
        }
    }
}

/// いくつかの軸を一度に。どれも目標の近くへ
#[test]
fn several_axes_at_once() {
    let goal = [
        (Axis::Brightness, 0.25),
        (Axis::Attack, -0.3),
        (Axis::Release, 0.3),
    ];
    for (name, t) in six() {
        for r in run(&t, &goal, false).results {
            let ok = (0.75..=1.25).contains(&r.ratio());
            assert!(ok, "{name} {}: {:+.3}/{:+.3}", r.axis.key(), r.got, r.goal);
        }
    }
}

/// 動かせるつまみが無い音は、auto_fx のときだけエフェクトを足して動かす
#[test]
fn auto_fx_adds_only_what_is_missing() {
    let t = builtin("fm", &[]);
    let without = run(&t, &[(Axis::Space, 0.3)], false);
    assert!(without.moves.is_empty() && without.added.is_empty());
    assert_eq!(without.results[0].got, 0.0);

    let with = run(&t, &[(Axis::Space, 0.3)], true);
    assert_eq!(with.added.len(), 1);
    assert!(
        matches!(&with.added[0].0.source, PluginSource::Builtin { name } if name == "reverb"),
        "{:?}",
        with.added
    );
    // つまみで足りるなら足さない
    assert!(run(&t, &[(Axis::Brightness, 0.2)], true).added.is_empty());
    // 無い響きは減らせない。役に立たないエフェクトも足さない
    let dry = run(&t, &[(Axis::Space, -0.3)], true);
    assert!(dry.added.is_empty() && dry.moves.is_empty(), "{dry:?}");
}

/// 歪みは残響より前に入れる
#[test]
fn helpers_go_before_the_reverb() {
    let t = with_fx(builtin("pluck", &[]), "reverb", &[]);
    let e = Effect::builtin(FxId::new(), "distortion");
    let u = with_effects(&Project::new("x"), &t, std::slice::from_ref(&e)).unwrap();
    assert_eq!(u.effects[0].id, e.id);
}

/// 足すエフェクトは、入れただけでは音を変えない
#[test]
fn helper_effects_start_neutral() {
    let t = builtin("subtractive", &[("cutoff", 3000.0)]);
    let before = heard(&t);
    let mut seen = HashSet::new();
    for axis in Axis::ALL {
        for up in [0.3, -0.3] {
            for turn in 0..2 {
                for e in helper_effects(&[(axis, up)], turn, &[]) {
                    let after = heard(
                        &with_effects(&Project::new("x"), &t, std::slice::from_ref(&e)).unwrap(),
                    );
                    let d = delta(&after, &before);
                    let most = d.iter().map(|x| x.abs()).fold(0.0, f64::max);
                    assert!(most < 0.08, "{} {:?}: {most:.3}", axis.key(), e.source);
                    seen.insert(format!("{:?}", e.source));
                }
            }
        }
    }
    assert!(seen.len() >= 10, "{seen:?}");
}

/// オートメーションの付いたつまみと、時間で動くマクロの割り当て先は動かさない(置いた値が使われないため)
#[test]
fn automated_params_are_left_alone() {
    let mut t = builtin("subtractive", &[("cutoff", 2000.0)]);
    let lane = |target: ParamPath, value: f64| AutomationLane {
        target,
        points: vec![AutomationPoint {
            tick: Tick(0),
            value,
            curve: Curve::Linear,
        }],
    };
    t.automation.push(lane(ParamPath::device("cutoff"), 2000.0));
    t.macros.push(Macro {
        name: "x".into(),
        value: 0.5,
        targets: vec![MacroTarget {
            target: ParamPath::device("filter_env"),
            min: 0.0,
            max: 1.0,
            curve: 0.0,
        }],
    });
    t.automation.push(lane(ParamPath::Macro { index: 1 }, 0.5));
    let s = run(&t, &[(Axis::Brightness, 0.3)], false);
    for m in &s.moves {
        let name = m.path.to_string();
        assert!(name != "device/cutoff" && name != "device/filter_env");
    }
}

/// 作ったつまみは、50 で今の音のまま、0 と 100 でどの音源も同じだけ変わる。1 つのつまみは 1 つのマクロだけに
#[test]
fn calibrated_macros_are_equal_across_instruments() {
    let axes = [
        Axis::Brightness,
        Axis::Attack,
        Axis::Grit,
        Axis::Release,
        Axis::Space,
    ];
    let (p, bank) = (Project::new("x"), SampleBank::default());
    let mut ends: BTreeMap<Axis, Vec<(f32, f32)>> = BTreeMap::new();
    for (name, t) in six() {
        let t = if name == "gentle" || name == "steep" {
            t
        } else {
            with_fx(t, "reverb", &[("mix", 0.12)])
        };
        let c = calibrate_macros(&p, &t, &bank, &axes, None, &HashSet::new()).unwrap();
        println!("{name}: 鳴らした回数 {} 無し {:?}", c.renders, c.missing);
        let mut used = HashSet::new();
        for m in &c.macros {
            println!(
                "  {:10} {:+.2} 〜 {:+.2} {:?}",
                m.axis.key(),
                m.low,
                m.high,
                m.targets
                    .iter()
                    .map(|t| format!(
                        "{} {:.3} {:.3} {:.3} c{:.2}",
                        t.target,
                        t.min,
                        t.map(0.5),
                        t.max,
                        t.curve
                    ))
                    .collect::<Vec<_>>()
            );
            ends.entry(m.axis).or_default().push((m.low, m.high));
            for x in &m.targets {
                assert!(used.insert(x.target.clone()), "{name}: {}", x.target);
            }
        }
        // 全部を 50 にすると、今の音
        let mut u = t.clone();
        u.macros = c
            .macros
            .iter()
            .map(|m| Macro {
                name: m.axis.key().into(),
                value: 0.5,
                targets: m.targets.clone(),
            })
            .collect();
        glaux_core::check_macros(&u.macros).unwrap();
        let d = delta(&heard(&u), &heard(&t));
        for a in axes {
            assert!(d[a.index()].abs() < 0.08, "{name} {}: {d:?}", a.key());
        }
    }
    // 明るさは、どの音源でも上下に同じだけ
    let b = &ends[&Axis::Brightness];
    assert_eq!(b.len(), 6);
    let highs: Vec<f32> = b.iter().map(|e| e.1).collect();
    assert!(
        highs.iter().all(|h| (h - MACRO_REACH).abs() < 0.1),
        "{highs:?}"
    );
    let a = &ends[&Axis::Attack];
    assert_eq!(a.len(), 6);
    for (low, high) in a {
        assert!((low + MACRO_REACH).abs() < 0.1 && (high - MACRO_REACH).abs() < 0.1);
    }
}

/// 内蔵の音源・エフェクトは、範囲の外の値を端の値として読む(端にあるつまみのマクロは、範囲を外へ延ばして作る)
#[test]
fn builtin_params_outside_the_range_sound_like_the_edge() {
    let (p, bank) = (Project::new("x"), SampleBank::default());
    let note = ProbeNote {
        sample_rate: 22_050.0,
        hold: 0.2,
        total: 0.4,
        ..ProbeNote::standard(60)
    };
    let off = std::cell::RefCell::new(Vec::new());
    let check =
        |t: &Track, specs: &'static [ParamSpec], rows: &Rows, path: &dyn Fn(&str) -> ParamPath| {
            let mut probe = NoteProbe::new(&p, t, note, &bank).unwrap();
            let mut names: Vec<&str> = rows.candidates().flat_map(|r| r.param.split('+')).collect();
            names.sort_unstable();
            names.dedup();
            for n in names {
                let spec = specs.iter().find(|s| s.name == n).unwrap();
                let Some(m) = Member::builtin(path(n), spec, &ParamMap::new()) else {
                    continue;
                };
                if !m.outside_is_clamped {
                    continue;
                }
                let wide = m.hi - m.lo;
                for (edge, out) in [(m.lo, m.lo - wide * 0.7), (m.hi, m.hi + wide * 0.7)] {
                    let at = |v: f64| vec![(m.path.clone(), v)];
                    let (a, b) = (
                        probe.render(&at(edge)).unwrap(),
                        probe.render(&at(out)).unwrap(),
                    );
                    if a.l != b.l || a.r != b.r {
                        off.borrow_mut().push(format!("{} {edge} {out}", m.path));
                    }
                }
            }
        };
    for name in [
        "subtractive",
        "wavetable",
        "fm",
        "fm4",
        "additive",
        "granular",
        "pluck",
        "acoustic_string",
        "acoustic_bow",
        "acoustic_wind",
        "acoustic_perc",
        "sampler",
        "drum",
    ] {
        let specs = glaux_dsp::instrument_params(name).unwrap();
        check(&builtin(name, &[]), specs, instrument_rows(name), &|n| {
            ParamPath::device(n)
        });
    }
    for name in glaux_dsp::effect_catalog().iter().map(|e| e.name) {
        let t = with_fx(builtin("subtractive", &[]), name, &[]);
        let id = t.effects[0].id.clone();
        let specs = glaux_dsp::effect_params_spec(name).unwrap();
        check(&t, specs, effect_rows(name), &|n| {
            ParamPath::effect(id.clone(), n)
        });
    }
    assert!(off.borrow().is_empty(), "{:#?}", off.borrow());
}

/// 軸ごとに、その軸を動かすはずのつまみを上げていくと、値も上がっていく
#[test]
fn every_axis_follows_its_knob() {
    let saw = |k: &str, v: f64| {
        let mut p = vec![("cutoff", 4000.0), ("filter_env", 0.0), ("sustain", 1.0)];
        p.retain(|(n, _)| *n != k);
        p.push((k, v));
        builtin("subtractive", &p)
    };
    let fx = |name: &'static str, k: &'static str| {
        move |v: f64| with_fx(saw("sub", 0.0), name, &[(k, v)])
    };
    type Make<'a> = Box<dyn Fn(f64) -> Track + 'a>;
    let cases: Vec<(Axis, Make, [f64; 4])> = vec![
        (
            Axis::Brightness,
            Box::new(|v| saw("cutoff", v)),
            [500.0, 1000.0, 3000.0, 9000.0],
        ),
        (
            Axis::Body,
            Box::new(fx("eq", "low_gain_db")),
            [-12.0, -4.0, 4.0, 12.0],
        ),
        (
            Axis::Presence,
            Box::new(fx("eq", "mid_gain_db")),
            [-12.0, -4.0, 4.0, 12.0],
        ),
        (
            Axis::Air,
            Box::new(fx("eq", "high_gain_db")),
            [-12.0, -4.0, 4.0, 12.0],
        ),
        (
            Axis::Grit,
            Box::new(|v| saw("drive", v)),
            [0.0, 0.1, 0.3, 0.8],
        ),
        (
            Axis::Resonance,
            Box::new(|v| saw("resonance", v)),
            [0.0, 0.4, 0.7, 0.95],
        ),
        (
            Axis::Metallic,
            Box::new(fx("ring_mod", "mix")),
            [0.0, 0.3, 0.6, 1.0],
        ),
        (
            Axis::Noise,
            Box::new(|v| saw("noise", v)),
            [0.0, 0.1, 0.3, 1.0],
        ),
        (
            Axis::Attack,
            Box::new(|v| saw("attack", -v)),
            [-0.6, -0.2, -0.05, -0.005],
        ),
        (
            Axis::Punch,
            Box::new(|v| saw("sustain", -v)),
            [-1.0, -0.7, -0.4, -0.1],
        ),
        (
            Axis::Decay,
            Box::new(|v| saw("sustain", v)),
            [0.0, 0.3, 0.6, 1.0],
        ),
        (
            Axis::Release,
            Box::new(|v| saw("release", v)),
            [0.02, 0.1, 0.5, 2.0],
        ),
        (
            Axis::Detune,
            Box::new(|v| saw("osc2_detune", v)),
            [0.0, 4.0, 12.0, 40.0],
        ),
        (
            Axis::Motion,
            Box::new(|v| saw("lfo1_depth", v)),
            [0.0, 0.1, 0.3, 1.0],
        ),
        (
            Axis::Width,
            Box::new(fx("width", "decorrelate")),
            [0.0, 0.2, 0.6, 1.0],
        ),
        (
            Axis::Space,
            Box::new(fx("reverb", "mix")),
            [0.0, 0.1, 0.25, 0.5],
        ),
    ];
    assert_eq!(cases.len(), N_AXES);
    let (p, bank) = (Project::new("x"), SampleBank::default());
    let note = ProbeNote::standard(60);
    for (axis, make, values) in &cases {
        let mut f0 = None;
        let got: Vec<f32> = values
            .iter()
            .map(|v| {
                let mut t = make(*v);
                if *axis == Axis::Detune {
                    let params = &mut t.device.as_mut().unwrap().params;
                    params.insert("osc2_level".into(), ParamValue::Float(1.0));
                }
                let mut probe = NoteProbe::new(&p, &bare_track(&t), note, &bank).unwrap();
                let v = measure(&probe.render(&[]).unwrap(), note, f0);
                f0 = f0.or(Some(v.f0_hz));
                v.get(*axis)
            })
            .collect();
        println!("{:10} {got:.2?}", axis.key());
        assert!(
            got.windows(2).all(|w| w[1] > w[0] + 0.02),
            "{axis:?} {got:?}"
        );
        assert!(got[3] - got[0] > 0.45, "{axis:?} {got:?}");
    }
}

/// 2 回目は鳴らし直さない。元の音が変われば測り直す
#[test]
fn measurements_are_remembered() {
    let t = builtin("subtractive", &[("cutoff", 1234.0)]);
    let goal = [(Axis::Brightness, 0.31)];
    let first = run(&t, &goal, false);
    assert!(first.renders > 0);
    // ID と名前だけ違う同じ音
    let mut same = t.clone();
    same.id = TrackId::new();
    same.name = "別名".into();
    let second = run(&same, &goal, false);
    assert_eq!(second.renders, 0);
    assert_eq!(second.after, first.after);
    let other = builtin("subtractive", &[("cutoff", 1235.0)]);
    assert!(run(&other, &goal, false).renders > 0);
}

/// エフェクトの覚えの名前は、ID に寄らず、値が違えば違う
#[test]
fn memo_keys_ignore_ids_but_not_values() {
    let p = Project::new("x");
    let note = ProbeNote::standard(60);
    let make = |mix: f64| with_fx(builtin("fm", &[]), "reverb", &[("mix", mix)]);
    let key = |t: &Track| memo_key(&p, &bare_track(t), note);
    assert_eq!(key(&make(0.2)), key(&make(0.2)));
    assert_ne!(key(&make(0.2)), key(&make(0.21)));
    let low = memo_key(&p, &bare_track(&make(0.2)), ProbeNote::standard(48));
    assert_ne!(key(&make(0.2)), low);
    let mut off = make(0.2);
    off.effects[0].bypass = true;
    assert_ne!(key(&make(0.2)), key(&off));
}

/// ディスクの覚えは読み戻せて、数の上限を超えると古いものから消える
#[test]
fn memos_survive_on_disk_and_are_swept() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m = Memo {
        version: MEMO_VERSION,
        key: "k".into(),
        ..Default::default()
    };
    let v = heard(&builtin("fm", &[]));
    m.insert("device/index=2".into(), v);
    m.write(tmp.path()).unwrap();
    let back: Memo =
        serde_json::from_slice(&std::fs::read(tmp.path().join("k.json")).unwrap()).unwrap();
    assert_eq!(back.renders["device/index=2"], v, "値が丸ごと戻る");
    for i in 0..MEMO_FILES + 5 {
        m.key = format!("m{i}");
        m.write(tmp.path()).unwrap();
    }
    let left = std::fs::read_dir(tmp.path()).unwrap().count();
    assert_eq!(left, MEMO_FILES);
}

/// マクロの割り当て先のプラグインのつまみも、今のマクロの値で測る
#[test]
fn macros_on_plugin_params_count_as_the_current_sound() {
    let mut t = plugin(gentle_info());
    let plain = heard(&t).get(Axis::Brightness);
    t.macros.push(Macro {
        name: "開く".into(),
        value: 1.0,
        targets: vec![MacroTarget {
            target: ParamPath::device("clap:1"),
            min: 0.0,
            max: 1.0,
            curve: 0.0,
        }],
    });
    assert!(heard(&t).get(Axis::Brightness) > plain + 0.3);
}

/// 鳴らない高さ・音源の無いトラックは、測れないと言う
#[test]
fn unmeasurable_tracks_are_refused() {
    let p = Project::new("x");
    let bank = SampleBank::default();
    let goal = [(Axis::Brightness, 0.3)];
    // 音量を絞りきったパッチは鳴らない
    let t = builtin(
        "subtractive",
        &[("osc_level", 0.0), ("osc2_level", 0.0), ("sub", 0.0)],
    );
    let e = shape(&p, &t, &bank, &goal, false, None).unwrap_err();
    assert!(e.contains("鳴らない"), "{e}");
    let mut audio = Track::new(TrackId::new(), "x", TrackKind::Audio);
    audio.device = None;
    assert!(shape(&p, &audio, &bank, &goal, false, None).is_err());
    let mut lost = t.clone();
    lost.device.as_mut().unwrap().source = PluginSource::Clap {
        plugin_id: "無い".into(),
        state: None,
    };
    let e = shape(&p, &lost, &bank, &goal, false, None).unwrap_err();
    assert!(e.contains("見つかりません"), "{e}");
}

/// 計測用: 16 の軸 × 上下 × 6 つの音の表。軸の計算やつまみの表を変えたら見比べる
#[test]
#[ignore = "計測用"]
fn print_table() {
    for axis in Axis::ALL {
        for (name, t) in six() {
            for want in [0.3, -0.3] {
                let r = run(&t, &[(axis, want)], true);
                let moves: Vec<String> = r
                    .moves
                    .iter()
                    .map(|m| format!("{} {:.4} → {:?}", m.label, m.from, m.to))
                    .collect();
                let fx: Vec<_> = r
                    .added
                    .iter()
                    .map(|(e, _)| (&e.source, &e.params))
                    .collect();
                println!(
                    "{:10} {name:12} {want:+} → {:+.3} 鳴らした {} | {} | {fx:?}",
                    axis.key(),
                    r.results[0].got,
                    r.renders,
                    moves.join(", "),
                );
            }
        }
    }
}

/// 実物のプラグイン(`GLAUX_TEST_CLAP`・`GLAUX_TEST_VST3` に音源のファイル)でも、内蔵の音源と同じだけ変わる
#[test]
fn a_real_plugin_reaches_the_same_change() {
    let infos: Vec<glaux_clap::PluginInfo> = ["GLAUX_TEST_CLAP", "GLAUX_TEST_VST3"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|file| glaux_clap::describe(Path::new(&file)).unwrap())
        .filter(|i| i.is_instrument())
        .collect();
    if infos.is_empty() {
        eprintln!("GLAUX_TEST_CLAP・GLAUX_TEST_VST3 が未設定のためスキップ");
        return;
    }
    let (p, bank) = (Project::new("x"), SampleBank::default());
    // Surge XT の初期の音はフィルタが切ってあるので、入れた音(LP 12 dB、カットオフは真ん中)も試す
    let mut sounds: Vec<(String, Track)> = Vec::new();
    for info in infos {
        let name = format!("{} ({})", info.name, info.id);
        let t = plugin(info);
        let probe = NoteProbe::new(&p, &t, ProbeNote::standard(60), &bank).unwrap();
        let owner = &plugin_owners(&t)[0];
        let params = probe.plugin_params(owner);
        let find = |n: &str| params.iter().map(|x| &x.0).find(|i| i.name.ends_with(n));
        if let (Some(kind), Some(cut)) = (find("A Filter 1 Type"), find("A Filter 1 Cutoff")) {
            let mut on = t.clone();
            let d = on.device.as_mut().unwrap();
            let mid = cut.min + (cut.max - cut.min) * 0.55;
            for (i, v) in [(kind, 0.025), (cut, mid)] {
                if let ParamPath::Device { name } = plugin_path(owner, i.id) {
                    d.params.insert(name, ParamValue::Float(v));
                }
            }
            sounds.push((format!("{name} フィルタ入り"), on));
        }
        sounds.push((name, t));
    }
    for (name, t) in sounds {
        println!("== {name}\n  今の音 {:?}", heard(&t));
        for axis in Axis::ALL {
            for g in [0.3, -0.3] {
                let clock = std::time::Instant::now();
                let s = run(&t, &[(axis, g)], false);
                let r = s.results[0];
                let moves: Vec<String> = s
                    .moves
                    .iter()
                    .map(|m| format!("{} {:.3}→{:.3}", m.label, m.from, m.to.as_f64().unwrap()))
                    .collect();
                println!(
                    "  {:10} {g:+.1} → {:+.3} 試 {} 効 {} 鳴 {} {:.1}s {moves:?}",
                    axis.key(),
                    r.got,
                    s.tried,
                    s.live,
                    s.renders,
                    clock.elapsed().as_secs_f32()
                );
                if axis == Axis::Brightness && name.ends_with("フィルタ入り") {
                    assert!((r.got - g).abs() < 0.05, "{name}: {r:?}");
                }
            }
        }
        // つまみで届かない分をエフェクトで補えば、どの音でも頼んだだけ変わる
        for axis in [Axis::Brightness, Axis::Grit, Axis::Space] {
            let r = run(&t, &[(axis, 0.3)], true).results[0];
            println!("  auto_fx {:10} {:+.3}", axis.key(), r.got);
            assert!((r.got - 0.3).abs() < 0.08, "{name}: {r:?}");
        }
        let axes = [
            Axis::Brightness,
            Axis::Body,
            Axis::Motion,
            Axis::Width,
            Axis::Space,
            Axis::Attack,
            Axis::Grit,
            Axis::Release,
        ];
        let clock = std::time::Instant::now();
        let c = calibrate_macros(&p, &t, &bank, &axes, None, &HashSet::new()).unwrap();
        println!(
            "  つまみ: 鳴 {} {:.1}s 無し {:?}",
            c.renders,
            clock.elapsed().as_secs_f32(),
            c.missing
        );
        for m in &c.macros {
            println!(
                "    {:10} {:+.2} 〜 {:+.2} ({} 個)",
                m.axis.key(),
                m.low,
                m.high,
                m.targets.len()
            );
        }
        assert!(!c.macros.is_empty(), "{name}");
    }
}
