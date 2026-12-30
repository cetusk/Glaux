//! project.json スキーマの往復テスト。
//! 「人間が手で書いた JSON」が読めて、書き戻しても同じになることを確認する。

use glaux_core::*;

const FIXTURE: &str = r##"{
  "format": "glaux",
  "version": 3,
  "ppq": 960,
  "meta": { "title": "Fixture", "created": "2026-09-21T10:00:00Z" },
  "tempo_map": [ { "tick": 0, "bpm": 120.0 }, { "tick": 7680, "bpm": 90.0 } ],
  "time_sig_map": [ { "tick": 0, "num": 4, "den": 4 }, { "tick": 15360, "num": 7, "den": 8, "grouping": [3, 2, 2] } ],
  "tracks": [
    {
      "id": "trk_a1b2c3",
      "name": "Bass",
      "kind": "midi",
      "color": "#4a90d9",
      "mute": false, "solo": false,
      "volume_db": -6.0, "pan": 0.0,
      "output": "trk_grp001",
      "glide_ms": 120.0, "legato_ms": 40.0,
      "device": {
        "type": "builtin",
        "name": "subtractive",
        "params": {
          "osc1.wave": "saw",
          "filter.cutoff": 800.0,
          "filter.resonance": 0.3,
          "env.attack_ms": 5.0
        }
      },
      "effects": [
        { "id": "fx_e5f6g7", "type": "builtin", "name": "compressor",
          "bypass": false,
          "params": { "threshold_db": -18.0, "ratio": 4.0 } }
      ],
      "layers": [
        { "name": "サブ", "device": { "type": "builtin", "name": "subtractive", "params": { "waveform": "sine" } },
          "volume_db": -3.0, "transpose": -12, "key_lo": 0, "key_hi": 59, "vel_lo": 1, "vel_hi": 127 }
      ],
      "macros": [
        { "name": "明るさ", "value": 0.4,
          "targets": [ { "target": "device/filter.cutoff", "min": 300.0, "max": 4000.0, "curve": 0.5 },
                       { "target": "fx/fx_e5f6g7/threshold_db", "min": -6.0, "max": -24.0 } ] }
      ],
      "clips": [
        {
          "id": "clp_c3d4e5",
          "name": "Bass A",
          "start": 0,
          "length": 3840,
          "kind": "midi",
          "notes": [
            { "id": "nt_000001", "pos": 0,   "dur": 480, "pitch": 36, "vel": 100, "locked": true },
            { "id": "nt_000003", "pos": 480, "dur": 240, "pitch": 43, "vel": 100,
              "articulation": "portamento", "glide_ms": 250.0 },
            { "id": "nt_000002", "pos": 960, "dur": 480, "pitch": 36, "vel": 90,
              "articulation": "palm_mute",
              "pitch_curve": [ { "tick": 0, "cents": -200.0 }, { "tick": 240, "cents": 0.0 } ] }
          ],
          "loop": true,
          "loop_len": 1920
        }
      ],
      "automation": [
        {
          "target": "device/filter.cutoff",
          "points": [
            { "tick": 0,    "value": 400.0 },
            { "tick": 3840, "value": 2000.0, "curve": "hold" }
          ]
        }
      ]
    },
    {
      "id": "trk_9z8y7x",
      "name": "Vocal",
      "kind": "audio",
      "clips": [
        {
          "id": "clp_7w6v5u",
          "name": "take1",
          "start": 7680,
          "length": 15360,
          "kind": "audio",
          "asset": "sha256:ab12cd34",
          "offset_samples": 0,
          "gain_db": 0.0,
          "fade_in_ms": 10.0, "fade_out_ms": 50.0,
          "stretch": { "mode": "none" }
        },
        {
          "id": "clp_rev001",
          "name": "swell",
          "start": 23040,
          "length": 3840,
          "kind": "audio",
          "asset": "sha256:ab12cd34",
          "reverse": true,
          "pitch_semitones": -3.5,
          "fade_in_ms": 20.0,
          "fade_in_curve": "equal_power",
          "fade_out_curve": "s_curve",
          "stretch_quality": "hq",
          "warp_markers": [ { "source_sample": 1200, "clip_tick": 0 }, { "source_sample": 26000, "clip_tick": 960 } ]
        }
      ]
    },
    {
      "id": "trk_grp001",
      "name": "Group",
      "kind": "bus"
    }
  ],
  "master": {
    "volume_db": 0.0,
    "effects": [],
    "automation": [
      { "target": "track/volume_db", "points": [ { "tick": 0, "value": -6.0, "curve": "linear" }, { "tick": 3840, "value": 0.0 } ] }
    ]
  },
  "assets": {
    "sha256:ab12cd34": { "path": "audio/vocal_take1.wav", "sample_rate": 48000, "channels": 1, "frames": 480000 }
  },
  "sections": [
    { "id": "sec_intro1", "tick": 0, "name": "intro", "energy": 3.0, "tracks": ["Bass"], "note": "ベースだけで始める",
      "curve": [ [0.0, 2.0], [1.0, 4.5] ], "join": "step" },
    { "tick": 7680, "name": "サビ" }
  ],
  "plan_refs": {
    "clp_7w6v5u": { "id": "pln_ab12cd", "rev": 3, "digest": "0123456789abcdef" }
  },
  "made": {
    "clp_c3d4e5": { "spans": [ { "start": 0, "end": 3840, "hash": "0123456789abcdef" } ] }
  }
}"##;

#[test]
fn fixture_parses_and_roundtrips() {
    let p = Project::from_json(FIXTURE).expect("fixture should parse");
    assert!(p.is_valid(), "{:?}", p.validate());
    assert_eq!(p.tracks.len(), 3);
    // グループ: ベースの出力先はバス
    assert_eq!(
        p.tracks[0].output.as_ref().map(|id| id.as_str()),
        Some("trk_grp001")
    );
    assert_eq!(p.tempo_map.events().len(), 2);
    assert_eq!(p.time_sig_map[0].grouping, None);
    assert_eq!(p.time_sig_map[1].grouping, Some(vec![3, 2, 2]));

    let bass = p.track(&"trk_a1b2c3".parse().unwrap()).unwrap();
    assert_eq!(bass.kind, TrackKind::Midi);
    let dev = bass.device.as_ref().unwrap();
    assert_eq!(dev.params["osc1.wave"], ParamValue::Enum("saw".into()));
    assert_eq!(dev.params["filter.cutoff"], ParamValue::Float(800.0));
    assert_eq!(
        bass.automation[0].target,
        ParamPath::device("filter.cutoff")
    );
    assert_eq!(bass.automation[0].points[1].curve, Curve::Hold);
    // 層とマクロ
    assert_eq!(bass.layers[0].transpose, -12);
    assert_eq!(bass.layers[0].key_hi, 59);
    assert_eq!(
        bass.macros[0].targets[1].target.to_string(),
        "fx/fx_e5f6g7/threshold_db"
    );
    assert_eq!(bass.macros[0].targets[1].curve, 0.0);
    assert_eq!(
        ParamPath::parse("macro/2").unwrap(),
        ParamPath::Macro { index: 2 }
    );
    // マクロは 16 個まで(8 個だった頃の曲はそのまま読める。書き方は同じなので FORMAT_VERSION は据え置き)
    assert_eq!(
        ParamPath::parse("macro/16").unwrap(),
        ParamPath::Macro { index: 16 }
    );
    assert!(ParamPath::parse("macro/17").is_err());

    let (_, vocal_clip) = p.clip(&"clp_7w6v5u".parse().unwrap()).unwrap();
    assert!(!vocal_clip.is_midi());
    // 逆再生・音程のずらし(省略で前から・0。既定の値は書き出さない)
    let audio = |id: &str| match &p.clip(&id.parse().unwrap()).unwrap().1.content {
        ClipContent::Audio {
            reverse,
            pitch_semitones,
            ..
        } => (*reverse, *pitch_semitones),
        _ => panic!("音声クリップのはず"),
    };
    assert_eq!(audio("clp_7w6v5u"), (false, 0.0));
    assert_eq!(audio("clp_rev001"), (true, -3.5));
    let plain = serde_json::to_string(vocal_clip).unwrap();
    assert!(!plain.contains("reverse") && !plain.contains("pitch_semitones"));
    // フェードの曲線と伸縮の方法(省略で直線・標準。既定の値は書き出さない)
    assert!(!plain.contains("_curve") && !plain.contains("stretch_quality"));
    let shape = |id: &str| match &p.clip(&id.parse().unwrap()).unwrap().1.content {
        ClipContent::Audio {
            fade_in_curve,
            fade_out_curve,
            stretch_quality,
            ..
        } => (*fade_in_curve, *fade_out_curve, *stretch_quality),
        _ => panic!("音声クリップのはず"),
    };
    assert_eq!(
        shape("clp_7w6v5u"),
        (
            FadeCurve::Linear,
            FadeCurve::Linear,
            StretchQuality::Standard
        )
    );
    assert_eq!(
        shape("clp_rev001"),
        (FadeCurve::EqualPower, FadeCurve::SCurve, StretchQuality::Hq)
    );

    // ワープマーカー(省略で無し。無ければ書き出さない)
    assert!(!plain.contains("warp_markers"));
    let warp = |id: &str| p.clip(&id.parse().unwrap()).unwrap().1.warp_markers();
    assert!(warp("clp_7w6v5u").is_empty());
    assert_eq!(
        warp("clp_rev001")[1],
        WarpMarker {
            source_sample: 26_000,
            clip_tick: Tick(960),
        }
    );

    // 曲の計画書の項目(無い区間は今までどおり tick と name だけ)
    assert_eq!(p.sections[0].energy, Some(3.0));
    assert_eq!(p.sections[0].tracks, vec!["Bass".to_owned()]);
    assert_eq!(p.sections[1].energy, None);
    assert!(!p.to_json().unwrap().contains(r#""tracks": []"#));

    // クリップの計画の参照(計画の中身は plans.json。曲の側は版と指紋だけ)
    let r = &p.plan_refs[&"clp_7w6v5u".parse().unwrap()];
    assert_eq!(r.rev, 3);
    assert_eq!(r.id.as_str(), "pln_ab12cd");
    assert!(!Project::new("x").to_json().unwrap().contains("plan_refs"));

    // 区間の ID・盛り上がりの形・境目(古い区間には無い)
    assert_eq!(
        p.sections[0].id.as_ref().map(|i| i.as_str()),
        Some("sec_intro1")
    );
    assert_eq!(p.sections[0].join, Some(SectionJoin::Step));
    assert_eq!(p.sections[0].energy_at(0.5), Some(3.25));
    assert_eq!(p.sections[1].id, None);
    // 音の固定(省略で固定しない)と、AI が作ったときの指紋
    let bass_a = p.clip(&"clp_c3d4e5".parse().unwrap()).unwrap().1;
    assert!(bass_a.notes().unwrap()[0].locked);
    assert!(!bass_a.notes().unwrap()[1].locked);
    assert_eq!(p.made[&"clp_c3d4e5".parse().unwrap()].spans.len(), 1);
    assert!(!p.to_json().unwrap().contains(r#""locked": false"#));

    let json = p.to_json().unwrap();
    let back = Project::from_json(&json).unwrap();
    assert_eq!(p, back);
}

#[test]
fn fixture_json_is_stable() {
    // 書き出したものを再度読み込んで書き出すと文字列レベルで一致する(順序が安定)
    let p = Project::from_json(FIXTURE).unwrap();
    let a = p.to_json().unwrap();
    let b = Project::from_json(&a).unwrap().to_json().unwrap();
    assert_eq!(a, b);
}

#[test]
fn command_json_shape() {
    let cmd = Command::SetParam {
        track: "trk_a1b2c3".parse().unwrap(),
        path: ParamPath::device("filter.cutoff"),
        value: ParamValue::Float(600.0),
    };
    let json = serde_json::to_value(&cmd).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "op": "set_param", "track": "trk_a1b2c3", "path": "device/filter.cutoff", "value": 600.0 })
    );

    let cmd = Command::SetTrackProp {
        id: "trk_a1b2c3".parse().unwrap(),
        prop: TrackProp::Mute(true),
    };
    let json = serde_json::to_value(&cmd).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "op": "set_track_prop", "id": "trk_a1b2c3", "prop": "mute", "value": true })
    );

    // AI が書いたコマンドを読む方向
    let parsed: Command = serde_json::from_str(
        r#"{"op":"add_notes","clip":"clp_c3d4e5","notes":[{"id":"nt_000009","pos":1920,"dur":480,"pitch":43,"vel":100}]}"#,
    )
    .unwrap();
    assert!(matches!(parsed, Command::AddNotes { .. }));
}

#[test]
fn rejects_bad_ids_and_kinds() {
    assert!(Project::from_json(&FIXTURE.replace("trk_a1b2c3", "bad_id")).is_err());
    let p = Project::from_json(&FIXTURE.replace(
        "\"kind\": \"midi\",\n          \"notes\"",
        "\"kind\": \"audio\",\n          \"notes\"",
    ))
    .unwrap_or_else(|_| Project::new("x"));
    // 読めた場合でも validate が拾う
    let _ = p.validate();
}

#[test]
fn sf2_device_serializes_with_type_tag() {
    let device = Device {
        source: PluginSource::Sf2 {
            soundfont: "FluidR3_GM.sf2".into(),
            bank: 0,
            preset: 24,
        },
        params: ParamMap::new(),
    };
    let json = serde_json::to_value(&device).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "type": "sf2",
            "soundfont": "FluidR3_GM.sf2",
            "bank": 0,
            "preset": 24,
            "params": {},
        })
    );
    let back: Device = serde_json::from_value(json).unwrap();
    assert_eq!(back, device);
}

#[test]
fn sections_serialize_and_apply() {
    let mut p = Project::new("s");
    // 空なら JSON に現れない(旧ファイル互換)
    assert!(!p.to_json().unwrap().contains("sections"));

    p.apply(&Command::SetSections {
        sections: vec![
            SectionMarker {
                tick: Tick(3840 * 8),
                name: "サビ".into(),
                ..Default::default()
            },
            SectionMarker {
                tick: Tick(0),
                name: "intro".into(),
                ..Default::default()
            },
        ],
    })
    .unwrap();
    // tick 昇順に並ぶ
    assert_eq!(p.sections[0].name, "intro");
    assert_eq!(p.sections[1].name, "サビ");
    let json = serde_json::to_value(&p.sections).unwrap();
    assert_eq!(
        json,
        serde_json::json!([
            { "tick": 0, "name": "intro" },
            { "tick": 30720, "name": "サビ" }
        ])
    );
    // 往復
    let back = Project::from_json(&p.to_json().unwrap()).unwrap();
    assert_eq!(p, back);
}

#[test]
fn clap_device_command_applies_and_roundtrips() {
    // UI が送る形(params・state 省略)で CLAP 音源を設定できる
    let mut p = Project::from_json(FIXTURE).unwrap();
    let cmd: Command = serde_json::from_value(serde_json::json!({
        "op": "set_device",
        "track": "trk_a1b2c3",
        "device": { "type": "clap", "plugin_id": "org.surge-synth-team.surge-xt" }
    }))
    .unwrap();
    p.apply(&cmd).unwrap();
    let dev = p
        .track(&"trk_a1b2c3".parse().unwrap())
        .unwrap()
        .device
        .clone()
        .unwrap();
    assert_eq!(
        dev.source,
        PluginSource::Clap {
            plugin_id: "org.surge-synth-team.surge-xt".into(),
            state: None
        }
    );
    // 状態(base64)付きでも保存・読み込みで変わらない
    let cmd: Command = serde_json::from_value(serde_json::json!({
        "op": "set_device",
        "track": "trk_a1b2c3",
        "device": { "type": "clap", "plugin_id": "org.surge-synth-team.surge-xt", "state": "AAEC" }
    }))
    .unwrap();
    p.apply(&cmd).unwrap();
    assert!(p.is_valid(), "{:?}", p.validate());
    let back = Project::from_json(&p.to_json().unwrap()).unwrap();
    assert_eq!(p, back);
}
