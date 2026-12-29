use super::*;
use crate::testing::{vital_json, vital_state, vital_table};
use crate::testing_state::accept;
use crate::{NoteMsg, PluginInfo};

fn map(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn edit(b: &[u8], action: StateAction, params: Value) -> Result<StateEdit, ClapError> {
    edit_state(b, action, &map(params), &[])
}

const CONT: &[u8] = b"controller\0state";
/// 基準値の区画(2 個)
fn bases() -> Vec<u8> {
    let mut b = b"GV3B".to_vec();
    for (id, v) in [(7u32, 0.25f64), (9, 1.0)] {
        b.extend_from_slice(&id.to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// VST3 の状態に包む
fn gv3s(comp: &[u8]) -> Vec<u8> {
    let mut b = b"GV3S".to_vec();
    b.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    b.extend_from_slice(comp);
    b.extend_from_slice(&(CONT.len() as u32).to_le_bytes());
    b.extend_from_slice(CONT);
    b.extend_from_slice(&bases());
    b
}

/// `GV3S` の音声の部分。長さの欄が合い、`Cont` と `GV3B` が元のままであることも確かめる
fn comp_of(b: &[u8]) -> &[u8] {
    let n = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    let mut rest = (CONT.len() as u32).to_le_bytes().to_vec();
    rest.extend_from_slice(CONT);
    rest.extend_from_slice(&bases());
    assert_eq!(&b[..4], b"GV3S");
    assert_eq!(&b[8 + n..], &rest[..], "Cont と基準値はそのまま");
    &b[8..8 + n]
}

fn json_of(state: &[u8]) -> Value {
    serde_json::from_slice(state.strip_suffix(&[0]).unwrap()).unwrap()
}

/// 生の状態(CLAP)と `GV3S` の両方で書き換え、結果が同じであること・確かめに通ることを見る
fn vital_edit(v: &Value, action: StateAction, params: Value) -> (Value, StateEdit) {
    let raw = vital_state(v);
    let e = edit(&raw, action, params.clone()).unwrap();
    let w = edit(&gv3s(&raw), action, params).unwrap();
    assert_eq!(comp_of(&w.bytes), &e.bytes[..]);
    assert!(w.notes.iter().any(|n| n.contains("基準値")));
    // プラグインに読ませて保存し直したもの(CLAP・VST3)で確かめに通る
    let saved = accept(&e.bytes).unwrap();
    assert!(e.verify(&saved).unwrap().is_empty());
    w.verify(&gv3s(&saved)).unwrap();
    (json_of(&e.bytes), e)
}

#[test]
fn vital_modulations_are_added_updated_and_removed() {
    let v0 = vital_json();
    let (v1, e) = vital_edit(
        &v0,
        StateAction::SetModulation,
        json!({ "source": "LFO 1", "destination": "filter_1_cutoff", "amount": 0.35 }),
    );
    assert!(e.notes.is_empty(), "{:?}", e.notes);
    let route = |v: &Value| inspect_state(&vital_state(v), None)["modulations"].clone();
    assert_eq!(
        route(&v1),
        json!([{ "slot": 1, "source": "lfo_1", "destination": "filter_1_cutoff",
                 "amount": 0.35, "bipolar": true, "stereo": false, "power": 0.0 }])
    );
    // 触った所のほかは同じ
    let mut back = v1.clone();
    back["settings"]["modulations"][0] = v0["settings"]["modulations"][0].clone();
    for k in ["amount", "bipolar"] {
        back["settings"][format!("modulation_1_{k}")] = json!(0.0);
    }
    assert_eq!(back, v0);

    // 名前の書き方の違いを吸収し、次の空いた枠に入る。切ってあるオシレーターは知らせる
    let (v2, e) = vital_edit(
        &v1,
        StateAction::SetModulation,
        json!({ "source": "macro1", "destination": "osc2_wt_pos", "amount": -1, "power": 3,
                "stereo": true }),
    );
    let r = route(&v2);
    assert_eq!(r[1]["slot"], 2);
    assert_eq!(r[1]["source"], "macro_control_1");
    assert_eq!(r[1]["destination"], "osc_2_wave_frame");
    assert_eq!(
        (&r[1]["bipolar"], &r[1]["power"]),
        (&json!(false), &json!(3.0))
    );
    assert!(e.notes[0].contains("osc_2_on"), "{:?}", e.notes);

    // 同じ組なら、渡したものだけを書き換える
    let (v3, _) = vital_edit(
        &v2,
        StateAction::SetModulation,
        json!({ "source": "lfo_1", "destination": "filter_1_cutoff", "bipolar": false }),
    );
    let r = route(&v3);
    assert_eq!(r.as_array().unwrap().len(), 2);
    assert_eq!(
        (&r[0]["amount"], &r[0]["bipolar"]),
        (&json!(0.35), &json!(false))
    );

    // 配線の量を揺らす配線は、元の配線と一緒に外れる
    let (v4, _) = vital_edit(
        &v3,
        StateAction::SetModulation,
        json!({ "source": "env_2", "destination": "modulation_1_amount", "amount": 0.2 }),
    );
    let (v5, e) = vital_edit(
        &v4,
        StateAction::RemoveModulation,
        json!({ "source": "lfo_1", "destination": "filter_1_cutoff" }),
    );
    assert_eq!(e.notes.len(), 1);
    assert_eq!(route(&v5).as_array().unwrap().len(), 1);
    let (v6, _) = vital_edit(&v5, StateAction::RemoveModulation, json!({ "slot": 2 }));
    assert_eq!(route(&v6), json!([]));

    let raw = vital_state(&v3);
    for (action, bad, why) in [
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_9", "destination": "filter_1_cutoff" }),
            "1〜8",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter_1_cutof" }),
            "filter_1_cutoff",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter_1_cutoff", "amount": 2 }),
            "amount",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter_1_cutoff", "depth": 1 }),
            "depth",
        ),
        (
            StateAction::RemoveModulation,
            json!({ "source": "lfo_1" }),
            "slot",
        ),
        (
            StateAction::RemoveModulation,
            json!({ "source": "lfo_2", "destination": "filter_1_cutoff" }),
            "ありません",
        ),
    ] {
        let e = edit(&raw, action, bad.clone()).unwrap_err().to_string();
        assert!(e.contains(why), "{bad}: {e}");
    }
}

#[test]
fn a_full_vital_matrix_is_an_error_and_short_ones_grow() {
    let mut v = vital_json();
    let used = json!({ "source": "lfo_1", "destination": "osc_1_level" });
    v["settings"]["modulations"] = Value::from(vec![used.clone(); 64]);
    let p = json!({ "source": "lfo_2", "destination": "osc_1_level" });
    let e = edit(&vital_state(&v), StateAction::SetModulation, p.clone()).unwrap_err();
    assert!(e.to_string().contains("いっぱい"));
    // 古い形(枠が少ない・量のキーが無い)でも足せる
    v["settings"]["modulations"] = Value::from(vec![used; 2]);
    v["settings"]
        .as_object_mut()
        .unwrap()
        .retain(|k, _| !k.starts_with("modulation_"));
    let (v, _) = vital_edit(&v, StateAction::SetModulation, p);
    assert_eq!(v["settings"]["modulations"][2]["source"], "lfo_2");
    assert_eq!(v["settings"]["modulation_3_amount"], 0.5);
}

#[test]
fn vital_lfo_shapes_rates_and_free_points() {
    let v0 = vital_json();
    let (v, e) = vital_edit(
        &v0,
        StateAction::SetLfoShape,
        json!({ "lfo": 2, "shape": "shark", "rate": "1/8T", "trigger": "sync" }),
    );
    assert!(e.notes[0].contains("つながっていません"));
    let l = &v["settings"]["lfos"][1];
    // Vital の y は 0 が上
    assert_eq!(l["points"], json!([0.0, 1.0, 0.5, 0.0, 1.0, 1.0]));
    assert_eq!(l["powers"], json!([-3.0, -3.0, 0.0]));
    assert_eq!((&l["name"], &l["num_points"]), (&json!("shark"), &json!(3)));
    assert_eq!(v["settings"]["lfo_2_sync"], 3.0);
    assert_eq!(v["settings"]["lfo_2_tempo"], 9.0);
    let seen = inspect_state(&vital_state(&v), None)["lfos"].clone();
    assert_eq!(
        seen,
        json!([{ "lfo": 2, "shape": "shark", "points": 3, "smooth": false,
                 "rate": "1/8T", "trigger": "sync" }])
    );

    for shape in [
        "wobble",
        "pluck",
        "ramp_up",
        "ramp_down",
        "step",
        "triangle",
    ] {
        let p = json!({ "lfo": 1, "shape": shape });
        let (v, _) = vital_edit(&v0, StateAction::SetLfoShape, p);
        let l = &v["settings"]["lfos"][0];
        let xy: Vec<f64> = serde_json::from_value(l["points"].clone()).unwrap();
        assert_eq!(xy.len(), 2 * l["num_points"].as_u64().unwrap() as usize);
        assert_eq!((xy[0], xy[xy.len() - 2]), (0.0, 1.0), "{shape}");
        assert_eq!(l["smooth"], json!(shape == "wobble"));
    }
    let (v, _) = vital_edit(
        &v0,
        StateAction::SetLfoShape,
        json!({ "lfo": 1, "steps": [1, 0.25], "name": "二段", "hz": 4 }),
    );
    let l = &v["settings"]["lfos"][0];
    assert_eq!(
        l["points"],
        json!([0.0, 0.0, 0.5, 0.0, 0.5, 0.75, 1.0, 0.75])
    );
    assert_eq!(l["name"], "二段");
    assert_eq!(v["settings"]["lfo_1_frequency"], 2.0);
    assert_eq!(v["settings"]["lfo_1_sync"], 0.0);
    // 端の点が無ければ足す
    let (v, _) = vital_edit(
        &v0,
        StateAction::SetLfoShape,
        json!({ "lfo": 8, "points": [[0.25, 1, -4], [0.5, 0]], "smooth": true }),
    );
    let l = &v["settings"]["lfos"][7];
    assert_eq!(
        l["points"],
        json!([0.0, 0.0, 0.25, 0.0, 0.5, 1.0, 1.0, 1.0])
    );
    assert_eq!(l["powers"], json!([0.0, -4.0, 0.0, 0.0]));
    assert_eq!(l["smooth"], true);

    for bad in [
        json!({ "shape": "wobble" }),
        json!({ "lfo": 9, "shape": "wobble" }),
        json!({ "lfo": 1 }),
        json!({ "lfo": 1, "shape": "nope" }),
        json!({ "lfo": 1, "shape": "wobble", "points": [[0, 0], [1, 1]] }),
        json!({ "lfo": 1, "shape": "wobble", "steps": [0, 1] }),
        json!({ "lfo": 1, "points": [] }),
        json!({ "lfo": 1, "points": [[0.5, 0], [0.2, 1]] }),
        json!({ "lfo": 1, "points": [[0, 2]] }),
        json!({ "lfo": 1, "points": [[0, "a"]] }),
        json!({ "lfo": 1, "rate": "1/7" }),
        json!({ "lfo": 1, "rate": "1/8", "hz": 2 }),
        json!({ "lfo": 1, "trigger": "x" }),
    ] {
        let e = edit(&vital_state(&v0), StateAction::SetLfoShape, bad.clone());
        assert!(e.is_err(), "{bad}");
    }
}

#[test]
fn vital_wavetables_are_found_and_swapped() {
    let dir = tempfile::tempdir().unwrap();
    let put = |name: &str, v: &Value| {
        let p = dir.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, v.to_string()).unwrap();
        p
    };
    let mut unnamed = vital_table("", 2);
    unnamed["name"] = json!("");
    put("Bass/Growl One.vitaltable", &unnamed);
    put("Bass/Growl Two.vitaltable", &vital_table("Two", 3));
    let mut preset = vital_json();
    preset["settings"]["wavetables"][1] = vital_table("Hidden", 4);
    let preset = put("Neuro.vital", &preset);
    put("broken.vitaltable", &json!([1]));
    let dirs = [dir.path().to_owned()];

    let l = list_wavetables(&dirs, Some("growl"), 1);
    assert_eq!(
        (&l["matched"], &l["wavetables"][0]["name"]),
        (&json!(2), &json!("Growl One"))
    );
    let l = list_wavetables(&dirs, Some("neuro"), 10);
    assert_eq!(
        l["wavetables"][0]["tables"],
        json!(["Init", "Hidden", "Init"])
    );

    let raw = vital_state(&vital_json());
    let set = |p: Value| {
        let e = edit_state(&raw, StateAction::SetWavetable, &map(p), &dirs)?;
        e.verify(&accept(&e.bytes).unwrap())?;
        Ok::<_, ClapError>(json_of(&e.bytes)["settings"]["wavetables"].clone())
    };
    // 名前の無いものはファイル名を付ける
    let t = set(json!({ "osc": 3, "wavetable": "growl one" })).unwrap();
    assert_eq!(
        (&t[2]["name"], &t[0]),
        (&json!("Growl One"), &vital_table("Init", 1))
    );
    assert_eq!(t[2]["groups"], unnamed["groups"]);
    let t = set(json!({ "osc": 1, "wavetable": preset.to_string_lossy(), "index": 2 })).unwrap();
    assert_eq!(t[0], vital_table("Hidden", 4));
    for (bad, why) in [
        (json!({ "osc": 1, "wavetable": "growl" }), "2 個"),
        (json!({ "osc": 1, "wavetable": "zzz" }), "見つかりません"),
        (json!({ "osc": 4, "wavetable": "growl one" }), "1〜3"),
        (
            json!({ "osc": 1, "wavetable": "broken" }),
            "ウェーブテーブルではありません",
        ),
    ] {
        let e = set(bad.clone()).unwrap_err().to_string();
        assert!(e.contains(why), "{bad}: {e}");
    }
}

#[test]
fn vital_patch_sets_named_settings_and_reports_what_the_plugin_did() {
    let v0 = vital_json();
    let (v, e) = vital_edit(
        &v0,
        StateAction::Patch,
        json!({ "set": { "osc_2_on": true, "osc_2_level": 0.25, "Filter 1 Cutoff": 80,
                         "/preset_name": "My \"Bass\"" } }),
    );
    assert_eq!(v["settings"]["osc_2_on"], 1.0);
    assert_eq!(v["settings"]["filter_1_cutoff"], 80.0);
    assert_eq!(v["preset_name"], "My \"Bass\"");
    assert!(
        e.notes.is_empty(),
        "同じ編集で入れたものは知らせない: {:?}",
        e.notes
    );
    let seen = inspect_state(&e.bytes, Some("osc 2 le"));
    assert_eq!(seen["settings"], json!({ "osc_2_level": 0.25 }));

    let raw = vital_state(&v0);
    // 範囲に収められたものは、実際の値を返す
    let e = edit(
        &raw,
        StateAction::Patch,
        json!({ "set": { "modulation_1_amount": 5 } }),
    )
    .unwrap();
    assert_eq!(
        e.verify(&accept(&e.bytes).unwrap()).unwrap(),
        [json!({ "at": "/settings/modulation_1_amount", "actual": 1.0 })]
    );
    // プラグインが捨てた配線・読まなかった状態は、確かめで分かる
    let e = edit(
        &raw,
        StateAction::SetModulation,
        json!({ "source": "lfo_1", "destination": "chorus_on" }),
    )
    .unwrap();
    assert!(e.verify(&accept(&e.bytes).unwrap()).is_err());
    assert!(e.verify(&raw).is_err());
    assert!(e.verify(b"binary").is_err());
    for bad in [
        json!({}),
        json!({ "set": {} }),
        json!({ "set": { "nope_x": 1 } }),
        json!({ "set": { "osc_1_level": "loud" } }),
        json!({ "set": { "/settings/lfos": 1 } }),
        json!({ "set": { "/no/such": 1 } }),
    ] {
        assert!(
            edit(&raw, StateAction::Patch, bad.clone()).is_err(),
            "{bad}"
        );
    }
}

// ---- Surge XT ----

const PATCH: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><patch revision="24"><meta name="T" author="A" /><parameters><volume_FX1 type="2" value="1.0" /><scene_active type="0" value="0" /><scenemode type="0" value="0" /><fx1_type type="0" value="2" /><fx1_p0 type="2" value="0.5" /><a_osc1_type type="0" value="2" /><a_level_o1 type="2" value="0.8" /><a_mute_o1 type="0" value="0" /><a_filter1_type type="0" value="0" deactivated="0" /><a_filter1_cutoff type="2" value="3.00000000000000" extend_range="0" /><a_lfo0_rate type="2" value="0.0" deactivated="0" /><b_filter1_cutoff type="2" value="4.0"><modrouting source="17" depth="-10.5" muted="0" source_index="0" /></b_filter1_cutoff></parameters><extraoscdata><osc_extra_sc0_osc0 scene="0" osc="0" extra_n="0" wavetable_display_name="Saw &amp; Co" /></extraoscdata></patch>"#;
/// XML の後ろに続くウェーブテーブル
const TABLES: &[u8] = b"\x00\x01<wt>\xff\xfe{\"";

fn sub3(xml: &[u8]) -> Vec<u8> {
    let mut b = b"sub3".to_vec();
    b.extend_from_slice(&(xml.len() as u32).to_le_bytes());
    for n in [TABLES.len() as u32, 0, 0, 0, 0, 0] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.extend_from_slice(xml);
    b.extend_from_slice(TABLES);
    b
}

/// `sub3` の XML。長さの欄が合い、頭と後ろが元のままであることも確かめる
fn xml_of(b: &[u8]) -> String {
    let n = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    assert_eq!(&b[..4], b"sub3");
    assert_eq!(b[8..32], sub3(b"")[8..32]);
    assert_eq!(&b[32 + n..], TABLES);
    String::from_utf8(b[32..32 + n].to_vec()).unwrap()
}

#[test]
fn surge_modulations_round_trip_without_touching_the_rest() {
    let raw = sub3(PATCH.as_bytes());
    let v = inspect_state(&raw, None);
    assert_eq!(
        (&v["format"], &v["container"]),
        (&json!("surge_xt"), &json!(["sub3"]))
    );
    assert_eq!(v["scenes"].as_array().unwrap().len(), 1);
    assert_eq!(
        v["scenes"][0]["oscillators"][0],
        json!({ "osc": 1, "type": "Wavetable", "level": 0.8, "muted": false,
                "wavetable": "Saw & Co" })
    );
    assert_eq!(v["scenes"][0]["filters"][0]["type"], "Off");
    assert_eq!(v["fx"], json!([{ "slot": 1, "type": "Reverb 1" }]));
    assert_eq!(
        v["modulations"],
        json!([{ "scene": "B", "source": "vlfo_1", "destination": "b_filter1_cutoff",
                 "depth": -10.5 }])
    );

    let p = json!({ "source": "LFO 1", "destination": "filter1_cutoff", "depth": 24.5 });
    let e = edit(&raw, StateAction::SetModulation, p.clone()).unwrap();
    assert_eq!(
        xml_of(&e.bytes),
        PATCH.replace(
            "value=\"3.00000000000000\" extend_range=\"0\" />",
            "value=\"3.00000000000000\" extend_range=\"0\" ><modrouting source=\"17\" depth=\"24.5\" \
             muted=\"0\" source_index=\"0\" /></a_filter1_cutoff>"
        )
    );
    assert!(e.notes[0].contains("Off"), "{:?}", e.notes);
    e.verify(&e.bytes).unwrap();
    assert!(e.verify(&raw).is_err());
    // VST3 に包んでも同じ
    let w = edit(&gv3s(&raw), StateAction::SetModulation, p).unwrap();
    assert_eq!(comp_of(&w.bytes), &e.bytes[..]);

    // 上書き(渡さないものは変えない)
    let p = json!({ "source": 17, "destination": "a_filter1_cutoff", "muted": true });
    let m = edit(&e.bytes, StateAction::SetModulation, p).unwrap();
    assert_eq!(
        xml_of(&m.bytes),
        xml_of(&e.bytes).replace("24.5\" muted=\"0\"", "24.5\" muted=\"1\"")
    );
    let p = json!({ "source": "vlfo_1", "destination": "filter1_cutoff" });
    let r = edit(&m.bytes, StateAction::RemoveModulation, p.clone()).unwrap();
    r.verify(&r.bytes).unwrap();
    assert!(r.verify(&m.bytes).is_err());
    assert_eq!(
        inspect_state(&r.bytes, None)["modulations"],
        v["modulations"]
    );
    assert!(edit(&raw, StateAction::RemoveModulation, p).is_err());

    // シーン B・全体のつまみ(ソースのシーンが付く)
    let p = json!({ "scene": "B", "source": "lfo1", "destination": "filter1_cutoff" });
    let e = edit(&raw, StateAction::RemoveModulation, p).unwrap();
    assert!(!xml_of(&e.bytes).contains("modrouting"));
    let p = json!({ "scene": "B", "source": "macro 2", "destination": "volume_fx1", "depth": 0.1 });
    let e = edit(&raw, StateAction::SetModulation, p).unwrap();
    assert!(xml_of(&e.bytes).contains(
        "<volume_FX1 type=\"2\" value=\"1.0\" ><modrouting source=\"8\" depth=\"0.1\" muted=\"0\" \
         source_index=\"0\" source_scene=\"1\" /></volume_FX1>"
    ));

    let e = edit(
        &raw,
        StateAction::Patch,
        json!({ "set": { "filter1_type": 2, "a_lfo0_rate@temposync": 1,
                         "extraoscdata/osc_extra_sc0_osc0@extra_n": "1" } }),
    )
    .unwrap();
    let x = xml_of(&e.bytes);
    assert!(x.contains("<a_filter1_type type=\"0\" value=\"2\""));
    assert!(x.contains("deactivated=\"0\" temposync=\"1\" />"));
    e.verify(&e.bytes).unwrap();
    let hits = inspect_state(&e.bytes, Some("lfo0"));
    assert_eq!(hits["params"][0]["temposync"], "1");

    for (action, bad, why) in [
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter1_cutoff" }),
            "depth",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter1_cutoff", "amount": 1 }),
            "depth",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter1_type", "depth": 1 }),
            "段のある",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_7", "destination": "filter1_cutoff", "depth": 1 }),
            "vlfo_1",
        ),
        (
            StateAction::SetModulation,
            json!({ "source": "lfo_1", "destination": "filter3_cutoff", "depth": 1 }),
            "a_filter1_cutoff",
        ),
        (
            StateAction::SetLfoShape,
            json!({ "lfo": 1 }),
            "a_lfo0_shape",
        ),
        (
            StateAction::Patch,
            json!({ "set": { "filter1_type": "LP" } }),
            "数で",
        ),
    ] {
        let e = edit(&raw, action, bad.clone()).unwrap_err().to_string();
        assert!(e.contains(why), "{bad}: {e}");
    }
}

#[test]
fn nested_vst2_containers_and_latin1_text_keep_their_lengths() {
    // VstW → fxp → sub3 の入れ子
    let inner = sub3(PATCH.as_bytes());
    let mut b = b"VstW".to_vec();
    for n in [8u32, 1, 0] {
        b.extend_from_slice(&n.to_be_bytes());
    }
    b.extend_from_slice(&crate::ext_presets::build_fxp(b"cjs3", "T", &inner));
    let e = edit(
        &b,
        StateAction::Patch,
        json!({ "set": { "volume_FX1": 0.123456 } }),
    )
    .unwrap();
    assert_eq!(
        inspect_state(&e.bytes, None)["container"],
        json!(["VstW", "FPCh", "sub3"])
    );
    let fxp = crate::ext_presets::parse_fxp(&e.bytes[16..]).unwrap();
    let crate::ext_presets::FxpBody::Chunk(c) = fxp.body else {
        panic!("中身はバイト列")
    };
    assert_eq!(
        xml_of(c),
        PATCH.replacen("1.0\"", "0.123456\"", 2).replacen(
            "version=\"0.123456\"",
            "version=\"1.0\"",
            1
        )
    );
    let be = |at: usize| u32::from_be_bytes(e.bytes[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(be(16 + 4), e.bytes.len() - 16 - 8);

    // UTF-8 でない作者名も、1 バイトも変えずに残す
    let mut xml = PATCH.as_bytes().to_vec();
    let at = PATCH.find("author=\"A").unwrap() + 8;
    xml[at] = 0xB5;
    let raw = sub3(&xml);
    let e = edit(
        &raw,
        StateAction::Patch,
        json!({ "set": { "filter1_type": 2 } }),
    )
    .unwrap();
    assert_eq!((e.bytes.len(), e.bytes[32 + at]), (raw.len(), 0xB5));
    let p = json!({ "set": { "patch/meta@name": "日本" } });
    assert!(edit(&raw, StateAction::Patch, p).is_err());
}

// ---- 決まりを知らないもの ----

/// 長さの欄(幅・並び・何を数えるか)の違う入れ物
#[test]
fn generic_payloads_keep_headers_and_length_fields() {
    let json = r#"{ "zeta":1.50, "alpha":{"cutoff":0.5,"name":"x"}, "list":[1,2] }"#;
    let n = json.len() as u32;
    let p = json!({ "set": { "/alpha/cutoff": 0.123456789 } });
    let want = json.replace("0.5,", "0.123456789,");
    let m = want.len() as u32;
    let with = |head: &[u8], body: &str, tail: &[u8]| [head, body.as_bytes(), tail].concat();
    let cases: Vec<(Vec<u8>, Vec<u8>, bool)> = vec![
        (vec![], vec![], true),
        (n.to_le_bytes().to_vec(), m.to_le_bytes().to_vec(), true),
        (n.to_be_bytes().to_vec(), m.to_be_bytes().to_vec(), true),
        (
            (n as u64).to_le_bytes().to_vec(),
            (m as u64).to_le_bytes().to_vec(),
            true,
        ),
        (
            (n as u64).to_be_bytes().to_vec(),
            (m as u64).to_be_bytes().to_vec(),
            true,
        ),
        // 終わりの NUL まで数えるもの
        (
            (n + 1).to_le_bytes().to_vec(),
            (m + 1).to_le_bytes().to_vec(),
            true,
        ),
        // 意味の分からない頭
        (b"ABCD".to_vec(), b"ABCD".to_vec(), false),
    ];
    for (head, new_head, known) in cases {
        let raw = with(&head, json, b"\0tail");
        let e = edit(&raw, StateAction::Patch, p.clone()).unwrap();
        assert_eq!(e.bytes, with(&new_head, &want, b"\0tail"), "{head:?}");
        assert_eq!(e.notes.is_empty(), known);
        e.verify(&e.bytes).unwrap();
        let v = inspect_state(&raw, Some("CUTOFF"));
        assert_eq!(
            v["matches"],
            json!([{ "path": "/alpha/cutoff", "value": 0.5 }])
        );
        assert_eq!(inspect_state(&raw, None)["top"]["zeta"], json!(1.5));
        let bad = json!({ "source": "lfo_1", "destination": "x" });
        assert!(edit(&raw, StateAction::SetModulation, bad).is_err());
    }
}

#[test]
fn juce_xml_states_are_patched_by_parameter_id() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?> <STATE v="2"><PARAM id="cutoff" value="0.5"/><PARAM id="mix" value="1.0"/><B base64:data="3.a.b"/><NOTE>hi</NOTE></STATE>"#;
    let wrap = |xml: &str| {
        let mut b = 0x2132_4356u32.to_le_bytes().to_vec();
        b.extend_from_slice(&(xml.len() as u32).to_le_bytes());
        b.extend_from_slice(xml.as_bytes());
        b.push(0);
        b
    };
    let raw = wrap(xml);
    let v = inspect_state(&raw, Some("mix"));
    assert_eq!(v["matches"][0]["path"], "PARAM[@id=\"mix\"]");
    assert_eq!(inspect_state(&raw, None)["tags"]["PARAM"], 2);
    let e = edit(
        &raw,
        StateAction::Patch,
        json!({ "set": { "PARAM[@id=\"mix\"]@value": 0.25, "NOTE": "a<b", "@v": 3 } }),
    )
    .unwrap();
    assert_eq!(
        e.bytes,
        wrap(
            &xml.replace("1.0\"/>", "0.25\"/>")
                .replace("hi", "a&lt;b")
                .replace("v=\"2\"", "v=\"3\"")
        )
    );
    assert!(e.notes.is_empty(), "{:?}", e.notes);
    e.verify(&e.bytes).unwrap();
    assert!(e.verify(&raw).is_err());
    // バイト列の属性も読める
    let v = inspect_state(&raw, Some("base64"));
    assert_eq!(v["matches"][0]["attributes"]["base64_data"], "3.a.b");
    // 要素ごと消えていたら、値が 0 でも「同じ」にはしない
    let e = edit(
        &raw,
        StateAction::Patch,
        json!({ "set": { "PARAM[2]@value": 0 } }),
    )
    .unwrap();
    assert!(e.verify(&wrap("<STATE v=\"2\"><X/></STATE>")).is_err());
    let p = json!({ "set": { "PARAM[@id=\"no\"]@value": 1 } });
    assert!(edit(&raw, StateAction::Patch, p).is_err());
}

#[test]
fn opaque_states_are_reported_and_never_touched() {
    let noise: Vec<u8> = (0..5000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let mut tricky = b"PLUG{\"a\": <x> {not json <p ".to_vec();
    tricky.extend_from_slice(&noise);
    let deflate = [&[0x78u8, 0x9C][..], &noise].concat();
    for raw in [vec![], b"\0".to_vec(), noise.clone(), tricky, deflate] {
        for b in [raw.clone(), gv3s(&raw)] {
            let v = inspect_state(&b, Some("a"));
            assert_eq!(v["format"], "opaque_binary");
            assert_eq!(v["bytes"], raw.len());
            for a in [StateAction::Patch, StateAction::SetModulation] {
                let e = edit(&b, a, json!({ "set": { "/a": 1 } })).unwrap_err();
                assert!(e.to_string().contains("opaque_binary"));
            }
        }
    }
    let v = inspect_state(b"XFER\x01rest", None);
    assert_eq!(v["signature"], "58 46 45 52 01 72 65 73 74");
    assert_eq!(v["signature_text"], "XFER.rest");
}

#[test]
fn broken_containers_never_panic() {
    let fxp = crate::ext_presets::build_fxp(b"cjs3", "T", &sub3(PATCH.as_bytes()));
    let small = json!({ "settings": { "modulations": [{ "source": "", "destination": "" }],
        "lfos": [], "x": 1 }, "synth_version": "1" });
    for good in [
        gv3s(&fxp),
        gv3s(&vital_state(&small)),
        sub3(PATCH.as_bytes()),
    ] {
        let step = (good.len() / 150).max(1);
        for n in (0..good.len()).step_by(step) {
            let _ = inspect_state(&good[..n], None);
        }
        // 頭の欄を壊す
        for i in 0..good.len().min(80) {
            for v in [0u8, 0x7F, 0x80, 0xFF] {
                let mut b = good.clone();
                b[i] = v;
                let _ = inspect_state(&b, None);
                let _ = edit(&b, StateAction::Patch, json!({ "set": { "x": 2 } }));
            }
        }
    }
}

// ---- 実物の Surge XT(`GLAUX_TEST_CLAP`・`GLAUX_TEST_VST3` を指定したときだけ) ----

fn real(var: &str) -> Option<PluginInfo> {
    let path = PathBuf::from(std::env::var_os(var)?);
    crate::describe(&path)
        .ok()?
        .into_iter()
        .find(|p| p.is_instrument() && p.name == "Surge XT")
}

/// C3 を 2 秒鳴らし、約 21ms ごとの大きさを返す
fn envelope(p: &mut ClapPlugin) -> Vec<f32> {
    let mut proc = p.activate(48_000.0).unwrap();
    for _ in 0..20 {
        proc.process(512, &[]);
    }
    let on = NoteMsg::On {
        time: 0,
        key: 48,
        velocity: 0.8,
        note_id: None,
    };
    let mut out = Vec::new();
    for i in 0..96 {
        let msgs = if i == 0 { &[on][..] } else { &[] };
        proc.process(1024, msgs);
        let l = &proc.output().unwrap().0[..1024];
        out.push((l.iter().map(|v| v * v).sum::<f32>() / 1024.0).sqrt());
    }
    proc.stop();
    p.deactivate(proc);
    out
}

/// 鳴り始めを除いた、大きさの最大と最小の比
fn swing(e: &[f32]) -> f32 {
    let e = &e[10..];
    let (lo, hi) = e
        .iter()
        .fold((f32::MAX, 0.0f32), |(l, h), v| (l.min(*v), h.max(*v)));
    hi / lo.max(1e-6)
}

#[test]
fn real_surge_xt_keeps_and_plays_an_added_modulation() {
    for var in ["GLAUX_TEST_CLAP", "GLAUX_TEST_VST3"] {
        let Some(info) = real(var) else {
            eprintln!("{var} に Surge XT が無いためスキップ");
            continue;
        };
        let mut p = ClapPlugin::from_info(&info).unwrap();
        let apply = |p: &mut ClapPlugin, from: &[u8], action, params: Value| {
            let e = edit(from, action, params).unwrap();
            let adjusted = e.try_on(p).unwrap();
            assert!(adjusted.is_empty(), "{adjusted:?}");
            p.save_state().unwrap()
        };
        // 低い所で閉じたフィルターは、音がずっと小さい
        let init = p.save_state().unwrap();
        let closed = apply(
            &mut p,
            &init,
            StateAction::Patch,
            json!({ "set": { "filter1_type": 2, "filter1_cutoff": -45, "lfo0_rate": 2.0 } }),
        );
        let v = inspect_state(&closed, None);
        assert_eq!(v["scenes"][0]["filters"][0]["type"], "LP 24 dB", "{v}");
        let still = envelope(&mut p);
        // LFO 1 → カットオフをつなぐと、保存し直しても残り、音が周期的に開く
        let route = json!({ "source": "lfo_1", "destination": "filter1_cutoff", "depth": 60 });
        let wired = apply(&mut p, &closed, StateAction::SetModulation, route);
        let v = inspect_state(&wired, None);
        assert_eq!(
            v["modulations"],
            json!([{ "scene": "A", "source": "vlfo_1", "destination": "a_filter1_cutoff",
                     "depth": 60.0 }])
        );
        let moving = envelope(&mut p);
        eprintln!(
            "{var}: 大きさの最大/最小 {:.2} → {:.2}",
            swing(&still),
            swing(&moving)
        );
        assert!(swing(&still) < 2.0, "{still:?}");
        assert!(swing(&moving) > 4.0, "{moving:?}");
        // 外すと、元の静かな音に戻る
        let route = json!({ "source": "lfo_1", "destination": "filter1_cutoff" });
        let removed = apply(&mut p, &wired, StateAction::RemoveModulation, route);
        assert_eq!(inspect_state(&removed, None)["modulations"], json!([]));
        assert!(swing(&envelope(&mut p)) < 2.0);
        // 全体のつまみ・シーン B への配線も残る
        let b = apply(
            &mut p,
            &removed,
            StateAction::SetModulation,
            json!({ "scene": "B", "source": "slfo_2", "destination": "osc1_pitch", "depth": 0.5 }),
        );
        let g = apply(
            &mut p,
            &b,
            StateAction::SetModulation,
            json!({ "source": "macro_1", "destination": "volume", "depth": -6 }),
        );
        let n = inspect_state(&g, None)["modulations"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(n, 2);
    }
}

/// 種類の番号と名前の表が、実物の画面の表示と合っている
#[test]
fn real_surge_xt_type_names_match() {
    let Some(info) = real("GLAUX_TEST_CLAP") else {
        eprintln!("GLAUX_TEST_CLAP に Surge XT が無いためスキップ");
        return;
    };
    let mut p = ClapPlugin::from_info(&info).unwrap();
    for (param, table) in [
        ("A Osc 1 Type", surge::OSC_TYPES.as_slice()),
        ("A Filter 1 Type", surge::FILTER_TYPES.as_slice()),
        ("FX A1 FX Type", surge::FX_TYPES.as_slice()),
    ] {
        let id = p.param_infos().iter().find(|i| i.name == param).unwrap().id;
        let mut shown: Vec<String> = (0..=2000)
            .filter_map(|i| p.param_value_text(id, f64::from(i) / 2000.0))
            .collect();
        shown.dedup();
        assert_eq!(shown, table, "{param}");
    }
}

/// 実物の JUCE のプラグイン(例: Dexed)の状態を、XML として読み書きできる。
/// `GLAUX_TEST_STATE_XML=<プラグインのファイル>|<場所>|<値>` を指定したときだけ
/// (ほかの実物の試験と同時には走らせない)
#[test]
fn a_real_xml_state_is_patched() {
    let Ok(spec) = std::env::var("GLAUX_TEST_STATE_XML") else {
        eprintln!("GLAUX_TEST_STATE_XML が未設定のためスキップ");
        return;
    };
    let [path, place, value] = spec.split('|').collect::<Vec<_>>()[..] else {
        panic!("ファイル|場所|値 で指定する");
    };
    let info = crate::describe(std::path::Path::new(path))
        .unwrap()
        .remove(0);
    let mut p = ClapPlugin::from_info(&info).unwrap();
    let raw = p.save_state().unwrap();
    assert_eq!(inspect_state(&raw, None)["format"], "xml");
    let e = edit(&raw, StateAction::Patch, json!({ "set": { place: value } })).unwrap();
    assert!(e.notes.is_empty(), "{:?}", e.notes);
    let adjusted = e.try_on(&mut p).unwrap();
    eprintln!("{}: {} {adjusted:?}", info.name, e.summary);
}
