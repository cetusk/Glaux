//! 聞こえ方で音を作る 3 つの操作の本体: 音色を選んで組む([`recommend`])・聞こえ方を変える([`shape`])・
//! 大きなつまみを作る([`set_character`])。
//!
//! MCP の道具(recommend_sound・shape_sound・set_character)と、画面の「かんたん音色」が同じものを呼ぶ。
//! 違うのは履歴に残す作者だけ。編集はどれも 1 つの Batch で、1 回の undo で戻る。
//! 鳴らして測る重い所は別のスレッドで行うので、呼び出し側のスレッドは止まらない。

use crate::actor::SessionHandle;
use crate::recommend::inventory::Inventory;
use crate::server::{
    apply_checked, clap_param_range, clap_params_of, genre_for, mutated_json, param_range,
    RecommendSoundParams, SetCharacterParams, ShapeSoundParams,
};
use glaux_core::i18n::t;
use glaux_core::{Author, Command, Macro, ParamPath, ParamValue, Track};
use serde_json::{json, Value};
use std::sync::Arc;

fn text_of(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn no_track() -> String {
    t("トラックが見つかりません", "Track not found").to_owned()
}

/// 欲しい音の言葉から素材を選び、`apply` なら組み立てる。`inventory` は選ぶ素材(None なら、この PC にあるものを集める)
pub async fn recommend(
    handle: &SessionHandle,
    inventory: Option<Arc<Inventory>>,
    p: RecommendSoundParams,
    author: Author,
) -> Result<Value, String> {
    use crate::recommend::{self, build, words::Role};
    use glaux_core::{TrackId, TrackKind};
    if p.intent.trim().is_empty() {
        return Err(t(
            "intent にどんな音かを書いてください",
            "Describe the sound you want (intent)",
        )
        .into());
    }
    let role = p.role.as_deref().map(Role::parse).transpose()?;
    let feel = p.target_feel.filter(|m| !m.is_empty());
    let goals = match &feel {
        Some(m) => crate::shape_sound::goals(m)?,
        None => vec![],
    };
    let limit = p.limit.unwrap_or(5);
    if !(1..=10).contains(&limit) {
        return Err(format!("limit は 1〜10(got: {limit})"));
    }
    let pick = p.pick.unwrap_or(0);
    if pick >= 10 {
        return Err(format!("pick は 0〜9(got: {pick})"));
    }
    let (apply, knobs) = (p.apply.unwrap_or(false), p.setup_character.unwrap_or(false));
    let (project, _) = handle.get_project_shared().await?;
    let target = match &p.track_id {
        Some(t) => {
            let id = TrackId::parse(t).map_err(|e| e.to_string())?;
            Some(project.track(&id).ok_or_else(no_track)?.clone())
        }
        None => None,
    };
    // ジャンル: 引数 → intent の言葉 → 曲の計画
    let given = p.genre.as_deref().map(str::trim).filter(|g| !g.is_empty());
    let genre = match given {
        Some(g) => glaux_engine::genre::infer(Some(g), &[]).map(|g| g.0),
        None => match recommend::genre_in(&p.intent) {
            Some(g) => Some(g),
            None => genre_for(handle, None).await?.map(|g| g.0),
        },
    };
    let mut intent = recommend::read_intent(&p.intent, role, genre, &goals);
    // 処理だけの頼みで何の音か書いていなければ、足す先の音から
    if intent.fx_only && intent.role.is_none() {
        intent.role = target.as_ref().and_then(|t| {
            let kit = t.device.as_ref().is_some_and(|d| d.source.is_drum_kit());
            let named = recommend::words::read(&t.name).roles;
            kit.then_some(Role::Drums).or(named.last().copied())
        });
    }
    if apply {
        match &target {
            Some(t) if intent.fx_only => {
                if t.kind != TrackKind::Midi && (knobs || !goals.is_empty()) {
                    return Err(
                        "target_feel と setup_character は、音源のあるトラック(MIDI)だけで使えます"
                            .into(),
                    );
                }
            }
            Some(to) if to.kind != TrackKind::Midi => {
                return Err(t(
                    "音源を置けるのは MIDI のトラックだけです(エフェクトだけ足すなら role: \"fx\")",
                    "Only MIDI tracks can hold an instrument",
                )
                .into());
            }
            None if intent.fx_only => {
                return Err("エフェクトを足すトラックを track_id で指定してください".into());
            }
            _ => {}
        }
    }
    // 番号は、選ぶだけのときに見せた並びのもの。見せた数より後ろの番号なら、上限まで見せたとみなす
    let shown = if pick < limit { limit } else { recommend::MAX };
    let given_inventory = inventory;
    let dir = handle.project_dir().await?;
    // プラグインは作ったスレッドから動かせないので、集める・組む・測るを 1 つのスレッドで
    let (intent, inv, list, built, skipped) = tokio::task::spawn_blocking(move || {
        let inv =
            given_inventory.unwrap_or_else(|| std::sync::Arc::new(recommend::inventory::collect()));
        let list = if apply {
            recommend::recommend_with_spares(&intent, &inv, shown)
        } else {
            recommend::recommend(&intent, &inv, shown)
        };
        let mut skipped: Vec<Value> = Vec::new();
        let mut built = None;
        if apply {
            let is_new = target.is_none();
            let track = target.unwrap_or_else(|| {
                let name = intent.role.map_or("音色", Role::name);
                Track::new(TrackId::new(), name, TrackKind::Midi)
            });
            let order = build::Order {
                track,
                is_new,
                goals: &goals,
                knobs,
                dir: std::path::Path::new(&dir),
            };
            for (i, c) in list.iter().enumerate().skip(pick) {
                match build::build(&project, &intent, &order, c) {
                    Ok(b) => {
                        built = Some((i, b));
                        break;
                    }
                    Err(e) => skipped.push(json!({ "pick": i, "title": c.title, "reason": e })),
                }
            }
        }
        (intent, inv, list, built, skipped)
    })
    .await
    .map_err(|e| e.to_string())?;
    if list.is_empty() {
        return Err(t(
            "合う素材が見つかりません。role を省くか、別の言葉で書いてください",
            "Nothing matches. Try other words",
        )
        .into());
    }
    let describe = |v: &mut Value, shown: usize| {
        v["intent"] = recommend::intent_json(&intent);
        v["candidates"] = list
            .iter()
            .take(shown)
            .enumerate()
            .map(|(i, c)| recommend::candidate_json(i, c))
            .collect();
        v["compared"] = recommend::inventory_json(&inv);
        if intent.matched.is_empty() {
            v["note"] = json!(t(
                "言葉を読み取れなかったので、当てずっぽうに近い並び。楽器や役割(ベース・ピアノ…)と質感(暗い・広い・歪んだ…)を書くと絞れる",
                "No words were recognized, so this is close to a guess. Name an instrument or role (bass, piano…) and a texture (dark, wide, distorted…)",
            ));
        }
        if !inv.notes.is_empty() {
            v["inventory_notes"] = json!(inv.notes);
        }
    };
    if !apply {
        let mut v = json!({});
        describe(&mut v, shown);
        v["next"] = json!("apply: true と pick で組み立てる。微調整は shape_sound / set_character");
        return Ok(v);
    }
    let Some((used, b)) = built else {
        let why = if skipped.is_empty() {
            format!("pick {pick} の候補はありません(候補は {} 個)", list.len())
        } else {
            glaux_core::tr!(
                "組み立てられる候補がありませんでした(曲は変えていません): {}",
                "None of the candidates could be built (the song is unchanged): {}",
                skipped
                    .iter()
                    .map(|s| format!("{}: {}", text_of(&s["title"]), text_of(&s["reason"])))
                    .collect::<Vec<_>>()
                    .join(" / ")
            )
        };
        return Err(why);
    };
    let c = &list[used];
    let label = glaux_core::tr!(
        "音色を選んで組む「{}」: {}",
        "Recommend a sound \"{}\": {}",
        intent.text,
        c.title
    );
    let command = Command::batch(label.clone(), b.commands);
    let (entry_id, m) = apply_checked(handle, command, author, label).await?;
    let mut v = mutated_json(&m);
    v["entry_id"] = json!(entry_id);
    describe(&mut v, shown.min(3));
    let effects: Vec<Value> = b
        .track
        .effects
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "name": match &e.source {
                    glaux_core::PluginSource::Builtin { name } => name.clone(),
                    glaux_core::PluginSource::Clap { plugin_id, .. } => {
                        glaux_engine::plugins::find(plugin_id).map_or(plugin_id.clone(), |p| p.name)
                    }
                    _ => String::new(),
                },
                "added": b.added.contains(&e.id),
            })
        })
        .collect();
    v["applied"] = json!({
        "pick": used,
        "title": c.title,
        "name": c.name,
        "track_id": b.track.id,
        "effects": effects,
        "peak_db": b.peak_db,
    });
    if let Some(s) = &b.shaped {
        let mut shaped = json!({});
        crate::shape_sound::describe(&mut shaped, s, true);
        let mut feel = json!({ "results": shaped["results"] });
        for k in ["short", "note"] {
            if let Some(x) = shaped.get(k) {
                feel[k] = x.clone();
            }
        }
        v["applied"]["feel"] = feel;
    }
    if knobs {
        v["applied"]["knobs"] = b
            .track
            .macros
            .iter()
            .enumerate()
            .map(|(i, m)| json!({ "macro": format!("macro/{}", i + 1), "name": m.name, "value": m.value * 100.0 }))
            .collect();
        v["applied"]["calibrated"] = json!(!b.knobs.is_empty());
    }
    if !b.notes.is_empty() {
        v["notes"] = json!(b.notes);
    }
    if !skipped.is_empty() {
        v["skipped"] = json!(skipped);
    }
    v["next"] = json!(
        "微調整は、どの音源でも shape_sound(聞こえ方の変化で)か set_character(大きなつまみで)"
    );
    Ok(v)
}

/// 大きなつまみ(0〜100 のマクロ)を作る・動かす
pub async fn set_character(
    handle: &SessionHandle,
    p: SetCharacterParams,
    author: Author,
) -> Result<Value, String> {
    use crate::character::{self, name_of, FEELS};
    let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
    let (project, _) = handle.get_project_shared().await?;
    let track = project.track(&tid).ok_or_else(no_track)?;
    if track.kind == glaux_core::TrackKind::Bus {
        return Err("バスには音源が無いので、つまみはエフェクトのものだけになります(音のトラックで使ってください)".into());
    }
    let mut wanted: Vec<(&'static str, f64)> = [
        ("brightness", p.brightness),
        ("body", p.body),
        ("motion", p.motion),
        ("width", p.width),
        ("space", p.space),
        ("attack", p.attack),
        ("grit", p.grit),
        ("release", p.release),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.map(|v| (k, v)))
    .collect();
    for (k, v) in p.more.iter().flatten() {
        let key = character::axis_of(k)?.key();
        if wanted.iter().any(|(w, _)| *w == key) {
            return Err(format!("{key} の値が 2 回あります"));
        }
        wanted.push((key, *v));
    }
    for (k, v) in &wanted {
        if !(0.0..=100.0).contains(v) {
            return Err(format!("{k} は 0〜100(got: {v})"));
        }
    }
    // 作るつまみ: 指定したものか値を渡したもののうち、まだ無いもの(rebuild なら全部)。何も渡さなければ基本の 8 つ
    let rebuild = p.rebuild.unwrap_or(false);
    let named = crate::shape_sound::wanted_keys(p.keys.as_deref().unwrap_or(&[]))?;
    let keys: Vec<&'static str> = FEELS
        .iter()
        .enumerate()
        .filter(|(i, (k, name, _))| {
            let asked = match &named {
                Some(named) => named.contains(k) || wanted.iter().any(|(w, _)| w == k),
                None if wanted.is_empty() => *i < character::BASIC,
                None => wanted.iter().any(|(w, _)| w == k),
            };
            asked && (rebuild || !track.macros.iter().any(|m| m.name == *name))
        })
        .map(|(_, f)| f.0)
        .collect();
    let mut work = track.clone();
    let mut reverb = None;
    let add_reverb = |work: &mut glaux_core::Track| {
        let e = character::space_reverb();
        work.effects.push(e.clone());
        Some(e)
    };
    let has_space = |t: &glaux_core::Track| {
        t.effects.iter().any(|e| {
            matches!(&e.source, glaux_core::PluginSource::Builtin { name }
                if name == "reverb" || name == "convolution" || name == "delay")
        })
    };
    let mut notes: Vec<String> = Vec::new();
    let mut measured: Vec<glaux_engine::shaping::AxisMacro> = Vec::new();
    let mut table: Option<(Vec<character::Knob>, Vec<&'static str>)> = None;
    let measure = match p.calibrate {
        Some(x) => x,
        None => crate::shape_sound::has_plugin(track),
    } && track.kind == glaux_core::TrackKind::Midi;
    if measure && !keys.is_empty() {
        match calibrate_knobs(handle, &project, &mut work, &keys).await {
            Ok((macros, missing, added)) => {
                reverb = added;
                let knobs = macros
                    .iter()
                    .map(|m| (m.axis.key(), m.targets.clone()))
                    .collect();
                measured = macros;
                table = Some((knobs, missing));
            }
            Err(e) => {
                work = track.clone();
                notes.push(glaux_core::tr!(
                    "測れなかったので、決まった幅で作った({e})",
                    "Couldn't measure the sound, so the knobs use preset ranges ({e})"
                ));
            }
        }
    }
    let (knobs, missing) = match table {
        Some(t) => t,
        None => {
            // 空間の行き先(リバーブ・畳み込み・ディレイ)が無ければ、控えめのリバーブを足す
            if keys.contains(&"space") && !has_space(&work) {
                reverb = add_reverb(&mut work);
            }
            character::table_knobs(&work, &clap_params_of(&work), &keys)
        }
    };
    let mut macros = character::add_knobs(&work, &knobs)?;
    for (k, v) in &wanted {
        if let Some(m) = macros.iter_mut().find(|m| m.name == name_of(k)) {
            m.value = (v / 100.0).clamp(0.0, 1.0);
        }
    }
    glaux_core::check_macros(&macros)?;
    let mut cmds: Vec<Command> = reverb
        .into_iter()
        .map(|effect| Command::AddEffect {
            track: tid.clone(),
            effect,
            index: None,
        })
        .collect();
    cmds.extend(settle_released(track, &macros));
    if macros != track.macros {
        cmds.push(Command::SetTrackProp {
            id: tid.clone(),
            prop: glaux_core::TrackProp::Macros(macros.clone()),
        });
    }
    let label = if wanted.is_empty() {
        glaux_core::i18n::t("音のつまみを作る", "Create sound knobs").to_owned()
    } else {
        glaux_core::tr!(
            "音のつまみ: {}",
            "Sound knobs: {}",
            wanted
                .iter()
                .map(|(k, v)| {
                    let name = if glaux_core::i18n::is_en() {
                        k
                    } else {
                        name_of(k)
                    };
                    format!("{name} {v:.0}")
                })
                .collect::<Vec<_>>()
                .join(glaux_core::i18n::t("・", ", "))
        )
    };
    // 作れるつまみが無い・もう全部あるなら、曲も履歴も変えない
    let mut v = if cmds.is_empty() {
        json!({ "changes": [] })
    } else {
        let command = Command::batch(label.clone(), cmds);
        let (entry_id, m) = apply_checked(handle, command, author, label).await?;
        let mut v = mutated_json(&m);
        v["entry_id"] = json!(entry_id);
        v
    };
    v["knobs"] = FEELS
        .iter()
        .filter_map(|(key, name, desc)| {
            let (i, mc) = macros.iter().enumerate().find(|(_, m)| m.name == *name)?;
            let mut k = json!({
                "key": key,
                "name": name,
                "value": (mc.value * 1000.0).round() / 10.0,
                "macro": format!("macro/{}", i + 1),
                "targets": mc.targets.iter().map(|t| t.target.to_string()).collect::<Vec<_>>(),
                "meaning": desc,
            });
            // 実測した、0 と 100 での変化(shape_sound の deltas と同じ単位)
            if let Some(a) = measured.iter().find(|a| a.axis.key() == *key) {
                let r = |x: f32| (f64::from(x) * 100.0).round() / 100.0;
                k["range"] = json!([r(a.low), r(a.high)]);
            }
            Some(k)
        })
        .collect();
    v["made"] = json!(knobs.iter().map(|(k, _)| k).collect::<Vec<_>>());
    v["calibrated"] = json!(!measured.is_empty());
    if !missing.is_empty() {
        v["missing"] = json!(missing);
        notes.push(
            "missing のつまみは、この音源・エフェクトに動かせる行き先が無いので作っていない"
                .to_owned(),
        );
    }
    if !notes.is_empty() {
        v["note"] = json!(notes.join("。"));
    }
    Ok(v)
}

/// マクロを作り直して受け持ちから外れたつまみを、マクロが鳴らしていた値に置く編集。
/// 置かないと、つまみの元の値に戻って、作り直しただけで音が変わる
fn settle_released(track: &Track, macros: &[Macro]) -> Vec<Command> {
    let kept =
        |m: &[Macro], p: &ParamPath| m.iter().any(|m| m.targets.iter().any(|t| &t.target == p));
    let mut out: Vec<(ParamPath, f64)> = Vec::new();
    for (i, m) in track.macros.iter().enumerate() {
        // 時間で動いているマクロには「今の値」が無いので触らない
        let lane = ParamPath::Macro { index: i as u8 + 1 };
        let moving = |l: &glaux_core::AutomationLane| l.target == lane && !l.points.is_empty();
        if track.automation.iter().any(moving) {
            continue;
        }
        for t in m.targets.iter().filter(|t| !kept(macros, &t.target)) {
            let range = param_range(track, &t.target)
                .or_else(|| clap_param_range(track, &t.target).map(|r| (r.0, r.1)));
            let Some((lo, hi)) = range else { continue };
            // 同じつまみを 2 つのマクロが持っていれば、後のものが鳴っている
            out.retain(|(p, _)| *p != t.target);
            out.push((t.target.clone(), t.map(m.value).clamp(lo, hi)));
        }
    }
    out.into_iter()
        .map(|(path, v)| Command::SetParam {
            track: track.id.clone(),
            path,
            value: ParamValue::Float(v),
        })
        .collect()
}

/// set_character のつまみ `keys` を実測で作る。空間を動かせるものが無ければ、リバーブを `work` に足して測り直す。
/// 戻り値は (作れたもの, 作れなかったキー, 足したリバーブ)
async fn calibrate_knobs(
    handle: &SessionHandle,
    project: &std::sync::Arc<glaux_core::Project>,
    work: &mut glaux_core::Track,
    keys: &[&'static str],
) -> Result<
    (
        Vec<glaux_engine::shaping::AxisMacro>,
        Vec<&'static str>,
        Option<glaux_core::Effect>,
    ),
    String,
> {
    let dir = handle.project_dir().await?;
    let (project, track, keys) = (project.clone(), work.clone(), keys.to_vec());
    // プラグインは作ったスレッドから動かせないので、測る間は 1 つのスレッドで
    let (macros, missing, reverb) = tokio::task::spawn_blocking(move || {
        let dir = std::path::Path::new(&dir);
        crate::shape_sound::calibrate_with_space(&project, &track, dir, &keys)
    })
    .await
    .map_err(|e| e.to_string())??;
    work.effects.extend(reverb.clone());
    Ok((macros, missing.iter().map(|a| a.key()).collect(), reverb))
}

/// 聞こえ方の変化で音を動かす
pub async fn shape(
    handle: &SessionHandle,
    p: ShapeSoundParams,
    author: Author,
) -> Result<Value, String> {
    use crate::shape_sound as shape;
    let goal = shape::goals(&p.deltas)?;
    if p.pitch.is_some_and(|x| x > 127) {
        return Err("pitch は 0〜127".into());
    }
    let tid = glaux_core::TrackId::parse(&p.track_id).map_err(|e| e.to_string())?;
    let (project, _) = handle.get_project_shared().await?;
    let track = project.track(&tid).ok_or_else(no_track)?;
    shape::check_track(track)?;
    let track = track.clone();
    let auto_fx = p.auto_fx.unwrap_or(false);
    let dir = handle.project_dir().await?;
    let text = goal
        .iter()
        .map(|(a, d)| {
            let i = a.info();
            format!("{} {d:+.2}", glaux_core::i18n::t(i.name, i.en))
        })
        .collect::<Vec<_>>()
        .join(glaux_core::i18n::t("・", ", "));
    // プラグインは作ったスレッドから動かせないので、測る間は 1 つのスレッドで
    let (track, shaped) = tokio::task::spawn_blocking(move || {
        let dir = std::path::Path::new(&dir);
        shape::plan(&project, &track, dir, &goal, auto_fx, p.pitch).map(|s| (track, s))
    })
    .await
    .map_err(|e| e.to_string())??;
    let label = glaux_core::tr!("音を変える: {}", "Shape sound: {}", text);
    let mut v = match shape::command(&track, &shaped, &label) {
        Some(command) => {
            let (entry_id, m) = apply_checked(handle, command, author, label).await?;
            let mut v = mutated_json(&m);
            v["entry_id"] = json!(entry_id);
            v
        }
        // 動かせるものが無ければ、曲は変えない
        None => json!({ "changes": [] }),
    };
    shape::describe(&mut v, &shaped, auto_fx);
    Ok(v)
}
