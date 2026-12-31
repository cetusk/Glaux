//! ウォブル・激しい変調の電子音楽を組み立てる(`--wobble-cases`)。調査文書 13.30 節。
//!
//! 通常の自動生成曲(`make_song`)には、フィルタや音量が激しく動く音の曲が 1 曲も無く、そのための手法を自分の曲でしか
//! 確かめられなかった。ここでは内蔵シンセ・内蔵エフェクトだけで、次のような曲を種から組み立てる:
//!
//! - ウォブル: レゾナンス付きの lp24 / bp / lp12 のカットオフを、拍に合わせた速さ(拍ごとに変わる)で大きく動かし、歪ませて
//!   低域を切る(基音はサブに任せる。実際の作り方と同じ)
//! - グロウル: 1 オクターブ上で、ウォブルと交互か重ねて鳴る別の変調の音
//! - サブ: 正弦波。ウォブルと同じ高さか 1 オクターブ下(無い曲もある)
//! - パッド・スタブ・ブリープ・効果音、キックに反応して沈むサイドチェイン、ハーフタイム / 4 つ打ち / ドラムンベースのドラム
//!
//! 曲ごとの値は広い範囲から引く。値の範囲は、手元の曲の作り方とこのファイルの中だけで決めてあり、解析の側の値には合わせていない

use super::*;
use glaux_core::{
    AutomationLane, AutomationPoint, Curve, Effect, FxId, ParamMap, ParamPath, ParamValue as P,
};

/// 音程のあるトラックと、その正解の種類
pub type PartNames = Vec<(&'static str, recon::PartKind)>;

fn set(m: &mut ParamMap, v: &[(&str, f64)]) {
    for (k, x) in v {
        m.insert((*k).into(), P::Float(*x));
    }
}

fn named(m: &mut ParamMap, v: &[(&str, &str)]) {
    for (k, x) in v {
        m.insert((*k).into(), P::Enum((*x).into()));
    }
}

fn fx(name: &str, v: &[(&str, f64)]) -> Effect {
    let mut e = Effect::builtin(FxId::new(), name);
    set(&mut e.params, v);
    e
}

/// キックに反応して沈める
fn duck(rng: &mut Rng, kick: &TrackId) -> Effect {
    let mut e = fx(
        "sidechain",
        &[
            ("threshold_db", -16.0),
            ("duck_db", rng.range(5.0, 14.0)),
            ("attack_ms", 1.0),
            ("release_ms", rng.range(90.0, 220.0)),
        ],
    );
    named(&mut e.params, &[("source", kick.as_str())]);
    e
}

/// 激しく動く音の音源。`mid` なら中域のグロウル
fn wobble_device(rng: &mut Rng, mid: bool) -> Device {
    let name = if mid {
        *rng.pick(&["wavetable", "fm", "subtractive"])
    } else {
        *rng.pick(&["subtractive", "subtractive", "wavetable"])
    };
    let mut d = Device::builtin(name);
    let shape = *rng.pick(&[
        "wub",
        "wub",
        "sine",
        "triangle",
        "saw_down_curve",
        "square",
        "yoi",
        "stairs",
    ]);
    let retrig = *rng.pick(&["song", "note"]);
    named(
        &mut d.params,
        &[("mod1_shape", shape), ("mod1_retrig", retrig)],
    );
    set(
        &mut d.params,
        &[
            ("attack", rng.range(0.002, 0.01)),
            ("sustain", 1.0),
            ("release", rng.range(0.04, 0.12)),
            ("gain_db", -10.0),
            ("detune", rng.range(4.0, 18.0)),
            ("spread", rng.range(0.0, 0.6)),
        ],
    );
    if name == "fm" {
        set(
            &mut d.params,
            &[
                ("ratio", *rng.pick(&[1.0, 2.0, 1.0, 3.0])),
                ("index", rng.range(2.0, 5.0)),
                ("index_sustain", 1.0),
                ("mod1_index", rng.range(0.4, 0.9)),
                ("mod1_amp", rng.range(0.0, 0.5)),
                ("feedback", rng.range(0.0, 0.4)),
            ],
        );
        return d;
    }
    let filter = *rng.pick(&["lp24", "lp24", "bp", "bp", "lp12"]);
    named(&mut d.params, &[("filter_type", filter)]);
    // カットオフの真ん中(Hz)と、動く幅(±1 で ±4 オクターブ)
    let centre = if mid { (500.0, 1800.0) } else { (200.0, 900.0) };
    set(
        &mut d.params,
        &[
            ("cutoff", rng.range(centre.0, centre.1)),
            ("mod1_cutoff", rng.range(0.4, 0.8)),
            ("resonance", rng.range(0.2, 0.6)),
            ("mod1_res", rng.range(0.0, 0.3)),
            ("drive", rng.range(0.2, 0.9)),
            ("mod1_drive", rng.range(0.0, 0.4)),
            (
                "mod1_amp",
                if rng.chance(0.4) {
                    rng.range(0.2, 0.8)
                } else {
                    0.0
                },
            ),
            ("filter_env", 0.0),
        ],
    );
    let voices = *rng.pick(&[1i64, 2, 3, 5]);
    d.params.insert("unison".into(), P::Int(voices));
    if name == "wavetable" {
        let table = *rng.pick(&["analog", "growl", "vocal", "sync", "fold", "harmonic"]);
        let warp = *rng.pick(&["none", "bend", "sync", "mirror"]);
        named(&mut d.params, &[("table", table), ("warp", warp)]);
        set(
            &mut d.params,
            &[
                ("position", rng.range(0.2, 0.6)),
                ("mod1_position", rng.range(0.1, 0.5)),
                ("warp_amount", rng.range(0.0, 0.4)),
                ("mod1_warp", rng.range(0.0, 0.4)),
            ],
        );
    } else {
        named(
            &mut d.params,
            &[("waveform", *rng.pick(&["saw", "saw", "square"]))],
        );
    }
    d
}

/// 揺れの速さを、拍ごと(か 2 拍ごと)に切り替える
fn rate_lane(rng: &mut Rng, end: u64) -> AutomationLane {
    let pattern: Vec<f64> = (0..8)
        .map(|_| *rng.pick(&[0.5, 1.0, 1.0, 2.0, 2.0, 3.0, 4.0, 4.0, 6.0, 8.0]))
        .collect();
    let step = PPQ * *rng.pick(&[1u64, 2, 2]);
    AutomationLane {
        target: ParamPath::device("mod1_rate"),
        points: (0..end / step)
            .map(|k| AutomationPoint {
                tick: Tick(k * step),
                value: pattern[k as usize % pattern.len()],
                curve: Curve::Hold,
            })
            .collect(),
    }
}

/// 2 小節のリフ: (位置, 長さ, 根音からの半音)の並び(拍を 4 つに割った単位)
fn riff(rng: &mut Rng) -> Vec<(u64, u64, i32)> {
    let mut out = Vec::new();
    let mut t = 0u64;
    while t < 32 {
        let len = (*rng.pick(&[2u64, 2, 3, 4, 4, 6, 8, 8, 16])).min(32 - t);
        let step = if t == 0 {
            0
        } else {
            *rng.pick(&[0, 0, 0, 1, 3, 5, 7, -2, 12, 10])
        };
        // たまに休む(休みはグロウルが埋める)
        if t == 0 || !rng.chance(0.15) {
            out.push((t, len, step));
        }
        t += len;
    }
    out
}

pub fn make_wobble_song(rng: &mut Rng) -> (Song, PartNames) {
    use recon::PartKind;
    let feel = *rng.pick(&["halftime", "halftime", "four", "dnb"]);
    let mut tags = vec![
        "style:wobble".to_string(),
        "sound:builtin".into(),
        format!("drums:{feel}"),
        "meter:4".into(),
        "mode:minor".into(),
        "tempo:const".into(),
    ];
    let bpm = match feel {
        "halftime" => rng.range(136.0, 150.0),
        "four" => rng.range(100.0, 130.0),
        _ => rng.range(168.0, 178.0),
    };
    let (bars, bar) = (24u32, 4 * PPQ);
    let end = bars as u64 * bar;
    let tonic = rng.int(12) as u8;
    let root = 28 + (tonic as i32 - 28).rem_euclid(12);
    // 鳴らす区間: 前置き 4 小節 → ドロップ 8 → 間 4 → ドロップ 8
    let drops = [(4u64, 12u64), (16, 24)];
    let in_drop = |b: u64| drops.iter().any(|(x, y)| (*x..*y).contains(&b));
    let sixteenth = PPQ / 4;

    // 和音: 4 小節で一回り(1 小節に 1 つ)
    let (prog, _) = *rng.pick(MINOR_PROGS);
    let chords: Vec<(u64, u64, String, Vec<u8>)> = (0..bars as u64)
        .map(|b| {
            let (name, pcs, _) = realize(tonic, prog[(b % 4) as usize]);
            (b * bar, (b + 1) * bar, name, pcs)
        })
        .collect();
    // 低い音は、根音に居座るか、和音の根音に付いて動く
    let follow = rng.chance(0.4);
    let base = |b: u64| {
        let r = if follow {
            prog[(b % 4) as usize].0 as i32
        } else {
            0
        };
        let p = root + r;
        if p > 40 {
            p - 12
        } else {
            p
        }
    };
    let vel = |rng: &mut Rng, v: i32| v + rng.range(-8.0, 8.0) as i32;

    // ドラム(キックは、サイドチェインのキーにするため別のトラック)
    let mut kick = Vec::new();
    let mut drum = Vec::new();
    for b in 0..bars as u64 {
        if !in_drop(b) {
            if b >= 2 {
                for s in (0..16).step_by(4) {
                    drum.push(note(
                        (b * bar + s * sixteenth) as i64,
                        120,
                        42,
                        vel(rng, 70),
                    ));
                }
            }
            continue;
        }
        let at = |s: u64| (b * bar + s * sixteenth) as i64;
        let (kicks, snares): (&[u64], &[u64]) = match feel {
            "halftime" => (&[0, 6], &[8]),
            "four" => (&[0, 4, 8, 12], &[4, 12]),
            _ => (&[0, 10], &[4, 12]),
        };
        for s in kicks {
            kick.push(note(at(*s), 240, 36, vel(rng, 112)));
        }
        for s in snares {
            drum.push(note(at(*s), 240, 38, vel(rng, 108)));
        }
        for s in (0..16).step_by(2) {
            drum.push(note(
                at(s),
                120,
                42,
                vel(rng, if s % 4 == 2 { 85 } else { 65 }),
            ));
        }
        if b % 4 == 3 {
            for s in 13..16 {
                drum.push(note(at(s), 120, 38, vel(rng, 75 + 5 * (s as i32 - 13))));
            }
        }
        if drops.iter().any(|d| d.0 == b) {
            drum.push(note(at(0), 2 * PPQ as i64, 49, 105));
        }
    }
    let kit = |rng: &mut Rng| {
        let mut d = Device::builtin("drum");
        named(
            &mut d.params,
            &[("kit", *rng.pick(&["modern", "808", "909", "industrial"]))],
        );
        d
    };
    let kick_track = track("Kick", kit(rng), kick, end, -2.0);
    let kick_id = kick_track.id.clone();
    let mut drums = track("Drums", kit(rng), drum, end, -5.0);
    drums.effects.push(fx(
        "distortion",
        &[("drive_db", 6.0), ("mix", 0.4), ("tone", 9000.0)],
    ));

    // ウォブルとグロウルのリフ(2 小節ずつ。4 回に 1 回は変える)
    let (riff_a, riff_b) = (riff(rng), riff(rng));
    let answer = rng.chance(0.5);
    let (mut wob, mut gro, mut sub) = (Vec::new(), Vec::new(), Vec::new());
    let sub_shift = *rng.pick(&[Some(0), Some(0), Some(0), Some(-12), None]);
    for b in (0..bars as u64).step_by(2).filter(|b| in_drop(*b)) {
        let r = if b % 8 == 6 { &riff_b } else { &riff_a };
        for (k, (t, len, step)) in r.iter().enumerate() {
            let pos = (b * bar + t * sixteenth) as i64;
            let dur = (len * sixteenth) as i64 - 20;
            let p = base(b + t / 16) + step;
            // 掛け合いの曲は、短い音の一部をグロウルに渡す
            if answer && k % 3 == 2 {
                gro.push(note(pos, dur, p + 12, vel(rng, 105)));
            } else {
                wob.push(note(pos, dur, p, vel(rng, 105)));
                if !answer && k % 2 == 1 {
                    gro.push(note(pos, dur, p + 12, vel(rng, 95)));
                }
            }
            if let Some(s) = sub_shift {
                sub.push(note(pos, dur, (p + s).max(24), 100));
            }
        }
    }
    tags.push(format!(
        "sub:{}",
        sub_shift.map_or("none".into(), |s| s.to_string())
    ));
    tags.push(format!("growl:{}", if answer { "answer" } else { "layer" }));
    let mut wobble = track("Wobble", wobble_device(rng, false), wob, end, -2.0);
    wobble.automation.push(rate_lane(rng, end));
    // 低域はサブに空ける(無い曲は残す)
    let cut = if sub_shift.is_some() {
        rng.range(70.0, 160.0)
    } else {
        25.0
    };
    wobble.effects = vec![
        fx(
            "distortion",
            &[
                ("drive_db", rng.range(4.0, 20.0)),
                ("mix", rng.range(0.4, 0.9)),
                ("tone", rng.range(4000.0, 9000.0)),
                ("level_db", -5.0),
            ],
        ),
        fx(
            "eq",
            &[
                ("hp_freq", cut),
                ("mid_freq", 1200.0),
                ("mid_gain_db", rng.range(-2.0, 4.0)),
            ],
        ),
        duck(rng, &kick_id),
    ];
    let mut growl = track("Growl", wobble_device(rng, true), gro, end, -5.0);
    growl.automation.push(rate_lane(rng, end));
    growl.effects = vec![
        fx(
            "distortion",
            &[
                ("drive_db", rng.range(4.0, 16.0)),
                ("mix", 0.7),
                ("level_db", -5.0),
            ],
        ),
        fx("eq", &[("hp_freq", rng.range(120.0, 300.0))]),
        duck(rng, &kick_id),
        fx("width", &[("width", rng.range(1.0, 1.6))]),
    ];
    let mut parts: PartNames = Vec::new();
    let mut tracks = vec![kick_track, drums];
    parts.push(("Wobble", PartKind::Bass));
    tracks.push(wobble);
    if !gro_is_empty(&growl) {
        parts.push(("Growl", PartKind::Bass));
        tracks.push(growl);
    }
    if sub_shift.is_some() {
        let mut d = Device::builtin("subtractive");
        named(&mut d.params, &[("waveform", "sine")]);
        set(
            &mut d.params,
            &[
                ("cutoff", 400.0),
                ("filter_env", 0.0),
                ("sustain", 1.0),
                ("release", 0.06),
            ],
        );
        let mut t = track("Sub", d, sub, end, -6.0);
        t.effects.push(duck(rng, &kick_id));
        parts.push(("Sub", PartKind::Bass));
        tracks.push(t);
    }

    // 上物: パッド(前置きと間。ドロップでも薄く)・スタブ・ブリープ
    let near = |pc: u8, lo: i32| lo + (pc as i32 - lo).rem_euclid(12);
    let through = rng.chance(0.5);
    let mut pad = Vec::new();
    for (i, (s, _, _, pcs)) in chords.iter().enumerate() {
        if in_drop(i as u64) && !through {
            continue;
        }
        for pc in pcs {
            pad.push(note(
                *s as i64,
                bar as i64 - 20,
                near(*pc, 53),
                vel(rng, 78),
            ));
        }
    }
    let mut t = track("Pad", device(Voice::Pad, None, rng, true), pad, end, -10.0);
    if rng.chance(0.5) {
        // パッドも動かす
        if let Some(d) = &mut t.device {
            named(
                &mut d.params,
                &[("mod1_shape", "sine"), ("mod1_retrig", "song")],
            );
            set(
                &mut d.params,
                &[
                    ("mod1_rate", *rng.pick(&[0.25, 0.5, 2.0])),
                    ("mod1_cutoff", rng.range(0.1, 0.4)),
                ],
            );
        }
    }
    t.effects = vec![
        duck(rng, &kick_id),
        fx("reverb", &[("mix", 0.3), ("size", 0.7)]),
    ];
    parts.push(("Pad", PartKind::Poly));
    tracks.push(t);
    if rng.chance(0.7) {
        let hits: Vec<u64> = (0..16).filter(|s| s % 4 != 0 && rng.chance(0.2)).collect();
        let hits = if hits.is_empty() { vec![6] } else { hits };
        let mut ns = Vec::new();
        for (i, (s, _, _, pcs)) in chords.iter().enumerate() {
            if in_drop(i as u64) {
                for h in &hits {
                    for pc in pcs {
                        let at = (*s + h * sixteenth) as i64;
                        ns.push(note(at, sixteenth as i64, near(*pc, 60), vel(rng, 95)));
                    }
                }
            }
        }
        let mut t = track("Stab", device(Voice::Comp, None, rng, true), ns, end, -7.0);
        t.pan = rng.range(-0.4, 0.4) as f32;
        t.effects.push(fx("reverb", &[("mix", 0.2), ("size", 0.4)]));
        parts.push(("Stab", PartKind::Poly));
        tracks.push(t);
    }
    if rng.chance(0.5) {
        let mut ns = Vec::new();
        for (s, e, _, pcs) in &chords {
            for k in 0..(e - s) / (2 * sixteenth) {
                if rng.chance(0.6) {
                    let p = near(*rng.pick(pcs), 72);
                    let at = (*s + k * 2 * sixteenth) as i64;
                    ns.push(note(at, sixteenth as i64, p, vel(rng, 85)));
                }
            }
        }
        let mut t = track(
            "Bleep",
            device(Voice::Lead, None, rng, true),
            ns,
            end,
            -10.0,
        );
        t.pan = rng.range(-0.5, 0.5) as f32;
        parts.push(("Bleep", PartKind::Melody));
        tracks.push(t);
    }
    // 効果音: ドロップの前に上がっていく雑音(音程は無いので、正解の音符には数えない)
    {
        let mut d = Device::builtin("subtractive");
        named(
            &mut d.params,
            &[("filter_type", "bp"), ("noise_color", "white")],
        );
        set(
            &mut d.params,
            &[
                ("noise", 0.9),
                ("osc_level", 0.0),
                ("attack", 2.0),
                ("cutoff", 800.0),
                ("resonance", 0.4),
                ("filter_env", 0.8),
                ("sustain", 1.0),
            ],
        );
        let ns = drops
            .iter()
            .map(|d| note(((d.0 - 2) * bar) as i64, 2 * bar as i64, 60, 90))
            .collect();
        tracks.push(track("Riser", d, ns, end, -14.0));
    }

    let mut project = Project::new("eval-wobble");
    project.tempo_map = TempoMap::new(vec![TempoEvent { tick: Tick(0), bpm }]).expect("テンポ");
    project.time_sig_map = vec![TimeSigEvent::new(Tick(0), 4, 4)];
    project.tracks = tracks;
    let song = Song {
        project,
        tags,
        bpb: 4,
        bars,
        key: None,
        swing: 0.5,
        human: false,
        chords: chords.into_iter().map(|(s, e, n, _)| (s, e, n)).collect(),
    };
    (song, parts)
}

fn gro_is_empty(t: &Track) -> bool {
    t.clips
        .iter()
        .all(|c| c.notes().is_none_or(|n| n.is_empty()))
}
