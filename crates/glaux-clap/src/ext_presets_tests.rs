use super::*;
use crate::testing::{vital_info, vital_json, vital_state};
use crate::StateAction;
use serde_json::json;

fn info(id: &str, name: &str) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: name.into(),
        ..vital_info()
    }
}

/// プリセットに書かれる形のクラス ID から、プラグインの ID(Windows では並びが違う。2 度入れ替えると元に戻る)
fn vst3_id(class: &str) -> String {
    let own = crate::vst3host::class_id_of(&format!("vst3:{class}")).unwrap();
    format!("vst3:{own}")
}

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p
}

/// つまみの値だけの `.fxp`
fn param_fxp(values: &[f32]) -> Vec<u8> {
    let mut b = build_fxp(b"XfsX", "P", b"");
    b.truncate(FXP_HEADER);
    b[8..12].copy_from_slice(b"FxCk");
    b[24..28].copy_from_slice(&(values.len() as u32).to_be_bytes());
    for v in values {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b
}

#[test]
fn fxp_files_are_parsed_strictly() {
    let good = build_fxp(b"XfsX", "Growl", b"chunk");
    let f = parse_fxp(&good).unwrap();
    assert_eq!((&f.fx_id, f.name.as_str()), (b"XfsX", "Growl"));
    assert_eq!(f.body, FxpBody::Chunk(b"chunk"));
    // 後ろに余りがあっても、書かれた大きさだけを読む。全体の大きさが 0 のもの(Surge XT)も読む
    let mut long = [&good[..], b"tail"].concat();
    long[4..8].fill(0);
    assert_eq!(parse_fxp(&long).unwrap().body, FxpBody::Chunk(b"chunk"));
    let params = param_fxp(&[0.25, 1.0]);
    assert_eq!(
        parse_fxp(&params).unwrap().body,
        FxpBody::Params(vec![0.25, 1.0])
    );

    // 途中で切れたものは、どこで切れてもエラー
    for b in [&good, &params] {
        for n in 0..b.len() {
            assert!(parse_fxp(&b[..n]).is_err(), "{n} バイト");
        }
    }
    // 頭のどのバイトを壊してもパニックせず、範囲の外を読まない
    for b in [&good, &params] {
        for i in 0..b.len() {
            for v in [0u8, 1, 0x7F, 0x80, 0xFF] {
                let mut c = b.clone();
                c[i] = v;
                if let Ok(f) = parse_fxp(&c) {
                    match f.body {
                        FxpBody::Chunk(x) => assert!(x.len() <= c.len()),
                        FxpBody::Params(x) => assert!(x.len() * 4 <= c.len()),
                    }
                }
            }
        }
    }
    for (at, new, why) in [
        (0, *b"RIFF", "CcnK"),
        (8, *b"FBCh", "バンク"),
        (8, *b"ABCD", "知らない種類"),
        (56, [0x7F, 0xFF, 0xFF, 0xFF], "大きさ"),
        (56, [0xFF; 4], "大きさ"),
        (56, [0; 4], "大きさ"),
    ] {
        let mut b = good.clone();
        b[at..at + 4].copy_from_slice(&new);
        let e = parse_fxp(&b).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn fxp_owners_are_told_by_id() {
    // `VST` + `XfsX` + 名前の頭、という VST3 の ID
    let serum = &vst3_id("56535458667358736572756D00000000");
    assert_eq!(vst2_id(serum), Some(*b"XfsX"));
    assert_eq!(vst2_id(&vst3_id("00000058667358736572756D00000000")), None);
    assert_eq!(vst2_id("com.xfer.serum"), None);
    assert_eq!(owns_fxp(serum, "", b"XfsX"), Some(true));
    assert_eq!(owns_fxp(serum, "", b"abcd"), Some(false));
    assert_eq!(owns_fxp("x", "Serum", b"XfsX"), Some(true));
    assert_eq!(owns_fxp("x", "Surge XT", b"XfsX"), Some(false));
    assert_eq!(owns_fxp("x", "Spire", b"abcd"), None);
    assert_eq!(owns_fxp("x", "", b"XfsX"), None);
}

fn paths(l: &[PresetEntry]) -> Vec<&Path> {
    l.iter()
        .map(|p| match &p.location {
            PresetLocation::File(f) => f.as_path(),
            PresetLocation::Plugin => panic!("ファイルのはず"),
        })
        .collect()
}

#[test]
fn vital_presets_are_listed_with_their_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let (docs, extra) = (dir.path().join("Documents"), dir.path().join("My Packs"));
    let mut v = vital_json();
    v["preset_name"] = json!("Neuro Bass");
    v["preset_style"] = json!("Bass");
    v["author"] = json!("Someone");
    v["comments"] = json!("うなる低音");
    let a = put(
        &docs,
        "Vital/Factory/Presets/neuro.vital",
        v.to_string().as_bytes(),
    );
    v["preset_name"] = json!("");
    let b = put(&extra, "Loose.vital", v.to_string().as_bytes());
    put(&docs, "Vital/User/Presets/broken.vital", b"{\"settings\":");
    put(&docs, "Vital/User/Presets/other.vital", b"{\"a\": 1}");
    put(
        &docs,
        "Vital/User/Presets/x.fxp",
        &build_fxp(b"XfsX", "x", b"c"),
    );
    let places = Places {
        documents: vec![docs.clone()],
        ..Places::default()
    };
    let vital = info("vst3:x", "Vital");
    // 標準のフォルダを足してあっても、二重には出さない
    let more = [extra.clone(), docs.join("Vital"), dir.path().join("none")];
    let l = list_in(&vital, &places, &more, &[]);
    assert_eq!(paths(&l), [&a, &b]);
    let (p, q) = (&l[0], &l[1]);
    assert_eq!(
        (p.name.as_str(), p.category.as_str()),
        ("Neuro Bass", "Factory")
    );
    assert_eq!(p.creators, ["Someone"]);
    assert_eq!(p.features, ["Bass"]);
    assert_eq!(p.description, "うなる低音");
    // 名前が無ければファイル名、フォルダが無ければ書いてある種類
    assert_eq!((q.name.as_str(), q.category.as_str()), ("Loose", "Bass"));
    assert_eq!(q.collection, "My Packs");
    // ほかの方法で見つけてあるものは除く
    assert_eq!(paths(&list_in(&vital, &places, &more, &l[..1])), [&b]);
    // ほかのプラグインには出さない
    assert!(list_in(&info("x", "Serum"), &places, &[extra], &[]).is_empty());
}

#[test]
fn fxp_presets_are_listed_only_for_their_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let (docs, extra) = (dir.path().join("Documents"), dir.path().join("Packs"));
    let serum = build_fxp(b"XfsX", "Cut Off Name", b"chunk");
    let std = "Xfer/Serum Presets/Presets/Bass/Growl/A.fxp";
    let a = put(&docs, std, &serum);
    let b = put(&extra, "Dubstep/B.fxp", &serum);
    let sub3 = b"sub3\0\0\0\0<?xml version=\"1.0\"?><patch revision=\"1\"><meta name=\"N\" \
                 category=\"Bass\" comment=\"c\" author=\"B &amp; C\" /><parameters>";
    let s = put(&extra, "Dubstep/S.fxp", &build_fxp(b"cjs3", "S", sub3));
    let unknown = build_fxp(b"Spr1", "U", b"chunk");
    let u = put(&extra, "Spire Bank/U.fxp", &unknown);
    put(&extra, "Other/U.fxp", &unknown);
    // 読み込めないものは一覧に出さない
    put(&extra, "P.fxp", &param_fxp(&[0.5]));
    put(&extra, "broken.fxp", b"CcnK");
    let places = Places {
        documents: vec![docs],
        ..Places::default()
    };
    let list = |name: &str| list_in(&info("x", name), &places, std::slice::from_ref(&extra), &[]);
    let l = list("Serum");
    assert_eq!(paths(&l), [&a, &b]);
    assert_eq!(
        (l[0].name.as_str(), l[0].category.as_str()),
        ("A", "Bass/Growl")
    );
    let l = list("Surge XT");
    assert_eq!(paths(&l), [&s]);
    assert_eq!(l[0].creators, ["B & C"]);
    assert_eq!(l[0].description, "c");
    // ID を知らないプラグインは、足したフォルダの名前で見分ける
    assert_eq!(paths(&list("Spire")), [&u]);
    assert!(list("Reverb").is_empty());
}

#[test]
fn phase_plant_and_added_vstpresets_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    let extra = [dir.path().to_owned()];
    let p = put(dir.path(), "Bass/Reese.phaseplant", b"data");
    let class = "ABCDEF0123456789ABCDEF0123456789";
    let mut v = b"VST3".to_vec();
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(class.as_bytes());
    v.extend_from_slice(&48u64.to_le_bytes());
    let q = put(dir.path(), "Pads/Air.vstpreset", &v);
    let none = Places::default();
    let l = list_in(&info("x", "Phase Plant"), &none, &extra, &[]);
    assert_eq!(paths(&l), [&p]);
    assert_eq!(
        (l[0].name.as_str(), l[0].category.as_str()),
        ("Reese", "Bass")
    );
    let mine = info(&vst3_id(class), "Any Synth");
    assert_eq!(paths(&list_in(&mine, &none, &extra, &[])), [&q]);
    let other = info(&vst3_id(&class.replace('A', "B")), "Any Synth");
    assert!(list_in(&other, &none, &extra, &[]).is_empty());
}

#[test]
fn vital_files_load_into_the_plugin_and_bad_ones_leave_it_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = ClapPlugin::from_info(&vital_info()).unwrap();
    let mut v = vital_json();
    v["preset_name"] = json!("Loaded");
    v["settings"]["filter_1_cutoff"] = json!(100.0);
    let file = put(dir.path(), "a.vital", format!("{v}\n").as_bytes());
    let load = |p: &mut ClapPlugin, f: &Path| {
        p.load_preset(&PresetLocation::File(f.to_owned()), None)
            .map_err(|e| e.to_string())
    };
    load(&mut p, &file).unwrap();
    let state = p.save_state().unwrap();
    let seen = crate::inspect_state(&state, Some("filter_1_cutoff"));
    assert_eq!(seen["settings"]["filter_1_cutoff"], 100.0);
    // 同じものをもう一度読んでも、エラーにはしない
    load(&mut p, &file).unwrap();

    for (name, bytes, why) in [
        ("cut.vital", &v.to_string().as_bytes()[..500], ".vital"),
        ("other.vital", b"{}", "settings"),
        ("empty.phaseplant", b"", "空"),
        ("x.phaseplant", b"garbage", "変わりませんでした"),
        ("x.fxp", &build_fxp(b"XfsX", "x", b"c"), "別のプラグイン"),
        (
            "y.fxp",
            &build_fxp(b"zzzz", "x", b"c"),
            "変わりませんでした",
        ),
        ("short.fxp", b"CcnK", "短すぎます"),
    ] {
        let f = put(dir.path(), name, bytes);
        let e = load(&mut p, &f).unwrap_err();
        assert!(e.contains(why), "{name}: {e}");
        assert_eq!(p.save_state().unwrap(), state, "{name}");
    }
}

/// 状態の書き換えを、偽の Vital に読ませて確かめる(`GV3S` に包まれた状態のまま)
#[test]
fn edits_are_checked_on_the_plugin() {
    let mut p = ClapPlugin::from_info(&vital_info()).unwrap();
    p.load_state(&vital_state(&vital_json())).unwrap();
    let before = p.save_state().unwrap();
    assert_eq!(&before[..4], b"GV3S");
    let edit = |to: &str| {
        let params = json!({ "source": "lfo_1", "destination": to, "amount": 0.3 });
        let params = params.as_object().unwrap();
        crate::edit_state(&before, StateAction::SetModulation, params, &[]).unwrap()
    };
    assert!(edit("filter_1_cutoff").try_on(&mut p).unwrap().is_empty());
    let v = crate::inspect_state(&p.save_state().unwrap(), None);
    assert_eq!(v["modulations"][0]["destination"], "filter_1_cutoff");
    // つなげられない宛先は、プラグインが捨てるのでエラー
    assert!(edit("chorus_on").try_on(&mut p).is_err());
}

/// 実物の Surge XT(VST3 は状態として、CLAP は自前の読み込みで)に、手元の工場出荷の `.fxp` を読ませる
#[test]
fn real_surge_xt_loads_fxp_files() {
    for var in ["GLAUX_TEST_CLAP", "GLAUX_TEST_VST3"] {
        let info = std::env::var_os(var)
            .and_then(|p| crate::describe(Path::new(&p)).ok())
            .into_iter()
            .flatten()
            .find(|p| p.is_instrument() && p.name == "Surge XT");
        let Some(info) = info else {
            eprintln!("{var} に Surge XT が無いためスキップ");
            continue;
        };
        let l = list_ext_presets(&info, &[], &[]);
        eprintln!("{var}: {} 個", l.len());
        assert!(!l.is_empty());
        let mut p = ClapPlugin::from_info(&info).unwrap();
        let mut names = HashSet::new();
        for e in l.iter().step_by((l.len() / 8).max(1)) {
            p.load_preset(&e.location, None).unwrap();
            let v = crate::inspect_state(&p.save_state().unwrap(), None);
            assert_eq!(v["format"], "surge_xt", "{e:?}");
            eprintln!("{} / {} → {}", e.category, e.name, v["preset"]);
            // 前の音色のままになっていない
            assert!(names.insert(v["preset"].to_string()), "{e:?}");
        }
    }
}
