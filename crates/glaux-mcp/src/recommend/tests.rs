//! 在庫(環境)を変えて、選ばれる素材とつながりが切り替わることを確かめる。

use super::inventory::{Font, Plugin};
use super::*;
use glaux_clap::{PluginInfo, PresetEntry, PresetLocation};
use glaux_engine::sf2::PresetMeta;

fn info(id: &str, name: &str, features: &[&str]) -> PluginInfo {
    PluginInfo {
        id: id.into(),
        name: name.into(),
        vendor: "Test".into(),
        version: "1".into(),
        path: name.into(),
        features: features.iter().map(|f| (*f).to_owned()).collect(),
    }
}

fn synth(id: &str, name: &str, presets: &[(&str, &str)]) -> Plugin {
    let entry = |(category, name): &(&str, &str)| PresetEntry {
        name: (*name).to_owned(),
        location: PresetLocation::File(format!("{category}/{name}").into()),
        load_key: None,
        category: (*category).to_owned(),
        collection: "Factory".into(),
        factory: true,
        creators: vec![],
        description: String::new(),
        features: vec![],
    };
    Plugin {
        info: info(id, name, &["instrument", "synthesizer"]),
        presets: Arc::new(presets.iter().map(entry).collect()),
    }
}

fn effect(id: &str, name: &str) -> Plugin {
    Plugin {
        info: info(id, name, &["audio-effect"]),
        presets: Arc::default(),
    }
}

/// 一通りの GM の SoundFont を入れた環境
fn with_font() -> Inventory {
    let mut inv = Inventory::builtin_only();
    let names = [
        (0, 0, "Stereo Grand"),
        (0, 1, "Bright Grand"),
        (0, 4, "Tine Electric Piano"),
        (0, 16, "Drawbar Organ"),
        (0, 25, "Steel Guitar"),
        (0, 30, "Distortion Guitar"),
        (0, 32, "Acoustic Bass"),
        (0, 38, "Synth Bass 1"),
        (0, 42, "Cello"),
        (0, 48, "Fast Strings"),
        (0, 56, "Trumpet"),
        (0, 73, "Flute"),
        (0, 81, "Saw Lead"),
        (0, 89, "Warm Pad"),
        (0, 114, "Steel Drums"),
        (128, 0, "Standard Drums"),
        (128, 25, "808/909 Drums"),
    ];
    let presets = names
        .iter()
        .map(|&(bank, preset, name)| PresetMeta {
            bank,
            preset,
            name: name.into(),
        })
        .collect();
    inv.fonts.push(Font {
        file: "GM.sf2".into(),
        presets: Arc::new(presets),
    });
    inv
}

/// さらに EDM の定番のプラグインを入れた環境
fn with_plugins() -> Inventory {
    let mut inv = with_font();
    inv.plugins = vec![
        synth(
            "vst3:vital",
            "Vital",
            &[
                ("Bass", "Heavy Wobble Growl"),
                ("Lead", "Clean Sine"),
                ("Pad", "Cinematic Wide Space"),
                ("Keys", "Soft Piano"),
            ],
        ),
        synth(
            "vst3:serum",
            "Serum",
            &[
                ("Bass Hard", "BA Sharp Wub"),
                ("Percussion", "Industrial Metal Hit"),
            ],
        ),
        synth(
            "org.surge",
            "Surge XT",
            &[
                ("Basses", "Acid Square"),
                ("Leads", "Super Saw Wide"),
                ("Pads", "Dark Drone"),
            ],
        ),
        effect("vst3:ott", "OTT"),
        effect("vst3:supermassive", "ValhallaSupermassive"),
        effect("vst3:proc", "FabFilter Pro-C 2"),
    ];
    inv
}

fn ask(text: &str, inv: &Inventory) -> Vec<Candidate> {
    recommend(&read_intent(text, None, genre_in(text), &[]), inv, 5)
}

fn chain_names(c: &Candidate) -> Vec<&str> {
    c.chain.iter().map(Slot::title).collect()
}

fn show(list: &[Candidate]) -> String {
    list.iter()
        .map(|c| format!("{:5.1} {} fx={:?}\n", c.score, c.title, chain_names(c)))
        .collect()
}

#[test]
fn an_acoustic_piano_uses_the_best_material_available() {
    for text in [
        "アコースティックピアノ",
        "warm acoustic grand piano",
        "生のグランドピアノ",
    ] {
        // 内蔵だけなら弦の物理モデルで代わりを務め、足りない素材を教える
        let list = ask(text, &Inventory::builtin_only());
        assert!(
            list[0].title.contains("グランドピアノ") || list[0].title.contains("バラードピアノ"),
            "{text}\n{}",
            show(&list)
        );
        assert!(
            list[0].missing.iter().any(|m| m.contains("SoundFont")),
            "{text}"
        );
        // SoundFont があればピアノのプリセット。プラグインが増えても変わらない
        for inv in [with_font(), with_plugins()] {
            let list = ask(text, &inv);
            assert!(list[0].title.contains("Grand"), "{text}\n{}", show(&list));
            assert!(list[0].missing.iter().all(|m| !m.contains("SoundFont")));
        }
        // 弾き分けまで録った SFZ があれば、それが上
        let mut inv = with_font();
        inv.sfz = vec!["osiris-piano/Programs/01-natural.sfz".into()];
        let list = ask(text, &inv);
        assert_eq!(list[0].source.kind(), "sfz", "{text}\n{}", show(&list));
    }
}

/// 弓の弦・管の独奏は、内蔵だけなら物理モデル
#[test]
fn a_solo_string_or_wind_falls_back_to_the_modeled_instrument() {
    for (text, name) in [
        ("バイオリンのソロ", "バイオリン"),
        ("ビオラの旋律", "ビオラ"),
        ("温かいチェロ", "チェロ"),
        ("やわらかいフルート", "フルート"),
        ("クラリネット", "クラリネット"),
        ("アルトサックスのソロ", "サックス"),
        ("明るいトランペット", "トランペット"),
        ("温かいホルン", "ホルン"),
        ("solo violin", "バイオリン"),
        ("alto saxophone", "サックス"),
    ] {
        let list = ask(text, &Inventory::builtin_only());
        assert!(list[0].title.contains(name), "{text}\n{}", show(&list));
    }
}

/// 生の打楽器とフォーリーは、内蔵だけなら物理モデル
#[test]
fn acoustic_percussion_falls_back_to_the_modeled_instrument() {
    for (text, name) in [
        ("ティンパニ", "ティンパニ"),
        ("温かいマリンバ", "マリンバ"),
        ("ビブラフォン", "ビブラフォン"),
        ("砂利を歩く足音", "足音"),
        ("timpani", "ティンパニ"),
        ("marimba", "マリンバ"),
        ("footstep foley", "足音"),
        ("ラチェットの効果音", "ラチェット"),
    ] {
        let list = ask(text, &Inventory::builtin_only());
        assert!(list[0].title.contains(name), "{text}\n{}", show(&list));
    }
}

#[test]
fn a_wobble_bass_uses_the_installed_synth() {
    for text in [
        "重くて鋭いダブステップのワブルベース",
        "heavy sharp dubstep wobble bass",
    ] {
        for inv in [Inventory::builtin_only(), with_font()] {
            let list = ask(text, &inv);
            let top = &list[0];
            assert_eq!(top.source.kind(), "glaux_preset", "{}", show(&list));
            let font = list.iter().position(|c| c.source.kind() == "soundfont");
            assert!(font.is_none_or(|i| i >= 3), "{}", show(&list));
            // 内蔵での代わりが、低域を割らない歪みと上向きの圧縮
            let base = list.iter().find(|c| c.source.kind() == "builtin").unwrap();
            assert_eq!(&chain_names(base)[..2], ["distortion", "multiband"]);
            let low_cut = &base.chain[0].builtin.1["low_cut"];
            assert_eq!(low_cut.as_f64(), Some(120.0));
            assert!(base.missing.iter().any(|m| m.contains("OTT")));
        }
        let list = ask(text, &with_plugins());
        assert!(
            list[0].title.starts_with("Vital") || list[0].title.starts_with("Serum"),
            "{}",
            show(&list)
        );
        assert!(
            chain_names(&list[0]).contains(&"OTT"),
            "専用の OTT を使う\n{}",
            show(&list)
        );
        // 専用のものが使えなかったときの内蔵の組も持っている
        assert!(list[0].builtin_chain.iter().all(|s| s.external.is_none()));
        // 1 つの音源ばかりにならない
        let kinds: std::collections::HashSet<&str> = list.iter().map(|c| c.source.kind()).collect();
        assert!(kinds.len() >= 2, "{}", show(&list));
    }
}

#[test]
fn industrial_metal_and_cinematic_pads_follow_the_environment() {
    for text in ["インダストリアルな金属打撃", "industrial metallic hit"] {
        let list = ask(text, &Inventory::builtin_only());
        assert!(
            list.iter().take(3).any(|c| c.title.contains("金属打撃")),
            "{}",
            show(&list)
        );
        assert!(list[0].score > 85.0, "{}", show(&list));
        let base = list.iter().find(|c| c.source.kind() == "builtin").unwrap();
        let names = chain_names(base);
        assert!(names.contains(&"resonator") && names.contains(&"ring_mod"));
        let list = ask(text, &with_plugins());
        assert!(
            list.iter().take(3).any(|c| c.title.contains("Serum")),
            "{}",
            show(&list)
        );
    }
    for text in ["広いシネマティックパッド", "wide cinematic pad"] {
        let list = ask(text, &with_font());
        assert_eq!(list[0].source.kind(), "glaux_preset", "{}", show(&list));
        let named = list.iter().take(2);
        assert!(
            named
                .into_iter()
                .any(|c| c.title.contains("シネマティック")),
            "{}",
            show(&list)
        );
        let list = ask(text, &with_plugins());
        let vital = list.iter().position(|c| c.title.contains("Vital")).unwrap();
        assert!(vital <= 2, "{}", show(&list));
        assert!(chain_names(&list[vital]).contains(&"ValhallaSupermassive"));
    }
}

#[test]
fn processing_requests_only_return_effects() {
    for text in [
        "パンチのあるバスコンプ",
        "punchy drum bus",
        "ドラムバスの処理",
    ] {
        let i = read_intent(text, None, None, &[]);
        assert!(i.fx_only, "{text}");
        let list = recommend(&i, &with_font(), 5);
        assert!(list.iter().all(|c| c.source.kind() == "effects"));
        let names = chain_names(&list[0]);
        assert!(names.contains(&"compressor") && names.contains(&"saturation"));
        // 専用のコンプがあれば 1 番の組で使い、内蔵だけの組も並ぶ
        let list = recommend(&i, &with_plugins(), 5);
        assert!(chain_names(&list[0]).contains(&"FabFilter Pro-C 2"));
        assert!(list
            .iter()
            .any(|c| c.chain.iter().all(|s| s.external.is_none())));
    }
    // 役割の指定が優先。fx なら音源の言葉があってもエフェクトだけ
    assert!(read_intent("ワブルベース", Some(Role::Fx), None, &[]).fx_only);
    // 音の頼みの中のエフェクトの言葉は、音の一部
    assert!(!read_intent("リバーブの深いパッド", None, None, &[]).fx_only);
    assert!(read_intent("深いリバーブ", None, None, &[]).fx_only);
}

#[test]
fn intents_are_read_in_both_languages() {
    for (text, role, nature) in [
        ("warm acoustic grand piano", Role::Keys, Nature::Acoustic),
        ("ピアノのパッド", Role::Pad, Nature::Acoustic),
        ("シンセブラス", Role::Brass, Nature::Electronic),
        ("チェロのソロ", Role::Strings, Nature::Acoustic),
        ("太いスーパーソー", Role::Lead, Nature::Electronic),
        ("うねるアシッド", Role::Bass, Nature::Electronic),
        ("エレピ", Role::Keys, Nature::Hybrid),
        ("shoegaze guitar", Role::Guitar, Nature::Acoustic),
    ] {
        let i = read_intent(text, None, None, &[]);
        assert_eq!((i.role, i.nature), (Some(role), nature), "{text}");
    }
    // 頼みの文のジャンル。生楽器・金属という意味の言葉は、ジャンルとは読まない
    let genre = |t: &str| genre_in(t).map(|g| g.name);
    assert_eq!(genre("重いダブステップのベース"), Some("dubstep"));
    assert_eq!(genre("jazz piano"), Some("jazz"));
    assert_eq!(genre("アコースティックピアノ"), None);
    assert_eq!(genre("industrial metal hit"), Some("industrial"));
    assert_eq!(genre("metal guitar"), Some("metal"));
    // 聞こえ方の目標とジャンルは、弱い手がかりになる
    let genre = glaux_engine::genre::profile("dubstep");
    let i = read_intent("ベース", None, genre, &[(Axis::Metallic, 0.5)]);
    assert!(i.hints.contains(&Tag::Metallic) && i.hints.contains(&Tag::Wobble));
}

#[test]
fn unwanted_effects_are_left_out() {
    let list = ask("リバーブなしのシンセリード", &Inventory::builtin_only());
    for c in &list {
        assert!(!chain_names(c).contains(&"reverb"), "{}", show(&list));
    }
    // プリセットがもう持っているエフェクトは重ねない
    let list = ask("ワブルベース", &Inventory::builtin_only());
    for c in &list {
        for n in chain_names(c) {
            assert!(!c.own_effects.iter().any(|o| o == n), "{}: {n}", c.title);
        }
    }
}

#[test]
fn special_sources_do_not_lead() {
    let inv = with_plugins();
    // 別の入力が要るボコーダーは、普通の頼みでは出てこない
    for text in ["シンセリード", "広いパッド", "ロボットの声"] {
        let list = ask(text, &inv);
        assert!(
            !list[0].title.contains("ボコーダー"),
            "{text}\n{}",
            show(&list)
        );
    }
    // 名指しは強い
    let list = ask("Surge XT のリード", &inv);
    assert!(list[0].title.starts_with("Surge XT"), "{}", show(&list));
    // 何度やっても同じ並び
    let again = ask("Surge XT のリード", &inv);
    assert_eq!(show(&list), show(&again));
}

#[test]
fn plain_choices_come_before_variations() {
    // ミュート付き・変種のバンクより、頼まれたそのものの楽器
    let mut inv = with_font();
    let font = &mut inv.fonts[0];
    let mut list = font.presets.to_vec();
    for (bank, preset, name) in [(0, 59, "Muted Trumpet"), (8, 56, "A Trumpet Variation")] {
        list.push(PresetMeta {
            bank,
            preset,
            name: name.into(),
        });
    }
    font.presets = Arc::new(list);
    let list = ask("トランペット", &inv);
    assert!(list[0].title.ends_with("/ Trumpet"), "{}", show(&list));
    // 「jazz」のように表に無い言葉も、名前にあれば手がかりにする
    let mut jazz = with_font();
    let mut kits = jazz.fonts[0].presets.to_vec();
    kits.push(PresetMeta {
        bank: 128,
        preset: 32,
        name: "Jazz".into(),
    });
    jazz.fonts[0].presets = Arc::new(kits);
    let list = ask("jazz drum kit", &jazz);
    assert!(list[0].title.ends_with("/ Jazz"), "{}", show(&list));
    // ドラム一式を頼まれたら、キック 1 つの音は上に来ない
    inv.plugins = vec![synth(
        "org.surge",
        "Surge XT",
        &[("Percussion", "808 Kick")],
    )];
    let list = ask("808 のドラム", &inv);
    assert!(list[0].title.contains("808/909 Drums"), "{}", show(&list));
    let list = ask("808 のキック", &inv);
    assert!(list[0].title.contains("808 Kick"), "{}", show(&list));
}

/// どの役割でも候補があり、点は 0〜100 で大きい順
#[test]
fn every_role_has_a_candidate_even_without_extras() {
    let inv = Inventory::builtin_only();
    for role in Role::ALL {
        let i = read_intent("いい音", Some(*role), None, &[]);
        let list = recommend(&i, &inv, 10);
        assert!(!list.is_empty(), "{role:?}");
        assert!(list.windows(2).all(|w| w[0].score >= w[1].score));
        assert!(list.iter().all(|c| (0.0..=100.0).contains(&c.score)));
        for (n, c) in list.iter().enumerate() {
            let v = candidate_json(n, c);
            assert!(v["why"].as_str().is_some_and(|w| !w.is_empty()), "{v}");
        }
    }
}

/// 組み立てるときの番号は、見せた並びと同じものを指す(画面は 5 個を見せ、選ばれた番号で選び直して組み立てる)
#[test]
fn a_pick_means_the_candidate_that_was_shown() {
    for inv in [Inventory::builtin_only(), with_font(), with_plugins()] {
        for text in [
            "太いシンセベース",
            "広いパッド",
            "warm piano",
            "punchy drum bus",
        ] {
            let i = read_intent(text, None, genre_in(text), &[]);
            let titles = |l: Vec<Candidate>| l.into_iter().map(|c| c.title).collect::<Vec<_>>();
            let shown = titles(recommend(&i, &inv, 5));
            let built = titles(recommend_with_spares(&i, &inv, 5));
            assert_eq!(shown[..], built[..shown.len()], "{text}");
            let mut once = built.clone();
            once.sort_unstable();
            once.dedup();
            assert_eq!(once.len(), built.len(), "{text}: {built:?}");
        }
    }
}

/// 画面の見出しに使う名前には、どこのものかを混ぜない
#[test]
fn names_leave_out_the_origin() {
    let list = recommend(&read_intent("piano", None, None, &[]), &with_font(), 10);
    let c = list.iter().find(|c| matches!(c.source, Source::Sf2 { .. }));
    let c = c.unwrap_or_else(|| panic!("{}", show(&list)));
    assert_eq!(c.title, format!("{}.sf2 / {}", c.origin, c.name));
    let list = recommend(
        &read_intent("super saw lead", None, None, &[]),
        &with_plugins(),
        10,
    );
    let c = list
        .iter()
        .find(|c| matches!(c.source, Source::Plugin { .. }));
    let c = c.unwrap_or_else(|| panic!("{}", show(&list)));
    assert_eq!(c.title, format!("{}「{}」", c.origin, c.name));
}
