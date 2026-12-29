//! `set_param` / `set_master_param` で、プラグインのつまみに画面の表示の文字(`"200 Hz"`・`"Comb+"`)を渡せるようにする。
//!
//! 表示から値への変換はプラグインに聞かないとできないので、`Command` を作る前のここで絶対値の数に直す。
//! `Command` に残るのは数だけで、適用・取り消し・履歴の再生はプラグインの有無によらず同じ結果になる。
//!
//! プラグインの外部サイドチェインの元(`fx/<id>/source`)も、効かない指定をここで断る。

use glaux_core::{Command, FxId, ParamPath, ParamValue, Project, TrackId};
use glaux_engine::plugins::{
    has_sidechain, live_param_texts, param_infos, param_labels, param_text_to_value,
    parse_param_key, ParamLabels, PluginOwner, PluginSite,
};
use serde_json::{json, Value};

/// 1 回の編集の返事で、値と表示を知らせるつまみの数の上限
const MAX_CONFIRMED: usize = 32;

/// 動かしたプラグインのつまみ(`track` が None ならマスター)
#[derive(Clone, Debug, PartialEq)]
pub struct Touched {
    track: Option<TrackId>,
    path: ParamPath,
    value: f64,
    /// 値の表示(分かっていれば)
    text: Option<String>,
}

/// プラグインのつまみのパスなら、つまみの ID
fn param_id(path: &ParamPath) -> Option<u32> {
    match path {
        ParamPath::Device { name } | ParamPath::Effect { name, .. } => parse_param_key(name),
        _ => None,
    }
}

/// プラグインのつまみを動かすコマンドなら、(トラック, パス, 値)
fn plugin_param(c: &mut Command) -> Option<(Option<&TrackId>, &ParamPath, &mut ParamValue)> {
    let (track, path, value) = match c {
        Command::SetParam { track, path, value } => (Some(&*track), &*path, value),
        Command::SetMasterParam { path, value } => (None, &*path, value),
        _ => return None,
    };
    param_id(path).map(|_| (track, path, value))
}

/// サイドチェインの元(`fx/<id>/source`)を選ぶコマンドなら、(トラック, エフェクトの ID, 選んだトラックの ID)
fn key_choice(c: &Command) -> Option<(Option<&TrackId>, &FxId, &str)> {
    let (track, path, value) = match c {
        Command::SetParam { track, path, value } => (Some(track), path, value),
        Command::SetMasterParam { path, value } => (None, path, value),
        _ => return None,
    };
    match (path, value) {
        (ParamPath::Effect { id, name }, ParamValue::Enum(key)) if name == "source" => {
            Some((track, id, key))
        }
        _ => None,
    }
}

/// プラグインのエフェクトに、効かないサイドチェインの元を選んでいないか(内蔵エフェクトは見ない)
fn check_key(c: &Command, project: &Project) -> Result<(), String> {
    let Some((track, id, key)) = key_choice(c).filter(|(_, _, key)| !key.is_empty()) else {
        return Ok(());
    };
    let effects = match track {
        Some(t) => project.track(t).map(|t| &t.effects),
        None => Some(&project.master.effects),
    };
    let Some(glaux_core::PluginSource::Clap { plugin_id, .. }) = effects
        .and_then(|l| l.iter().find(|e| e.id == *id))
        .map(|e| &e.source)
    else {
        return Ok(());
    };
    if has_sidechain(plugin_id) == Some(false) {
        return Err(format!(
            "fx/{id}/source: このプラグインに外部サイドチェインの入力はありません(list_params の has_sidechain で確かめる。\
             別のトラックで沈めるなら内蔵の sidechain を使う)"
        ));
    }
    if !project.tracks.iter().any(|t| t.id.as_str() == key) {
        return Err(format!(
            "fx/{id}/source: トラック \"{key}\" はありません(キーにするトラックかバスの ID を渡す。\"\" で外す)"
        ));
    }
    Ok(())
}

/// プラグインに聞いて直す・確かめるもの(表示の文字で指定したつまみ・サイドチェインの元)があるか
pub fn has_text(c: &Command) -> bool {
    match c {
        Command::Batch { commands, .. } => commands.iter().any(has_text),
        Command::SetParam { path, value, .. } | Command::SetMasterParam { path, value } => {
            (matches!(value, ParamValue::Enum(_)) && param_id(path).is_some())
                || key_choice(c).is_some()
        }
        _ => false,
    }
}

/// 表示の文字で指定した値を、すべて数に直す。同じ呼び出しの中で先に載せたプラグインにも効くよう、
/// 前のコマンドを `project`(写し)に当てながら進める。プラグインを読み込むことがある
pub fn resolve(
    mut commands: Vec<Command>,
    mut project: Project,
) -> Result<(Vec<Command>, Vec<Touched>), String> {
    let mut found = Vec::new();
    let end = commands.iter().rposition(has_text).map_or(0, |i| i + 1);
    for (i, c) in commands.iter_mut().take(end).enumerate() {
        resolve_one(c, &mut project, &mut found).map_err(|e| format!("commands[{i}]: {e}"))?;
    }
    Ok((commands, found))
}

fn resolve_one(
    c: &mut Command,
    project: &mut Project,
    found: &mut Vec<Touched>,
) -> Result<(), String> {
    if let Command::Batch { commands, .. } = c {
        return commands
            .iter_mut()
            .try_for_each(|c| resolve_one(c, project, found));
    }
    if let Some((track, path, value)) = plugin_param(c) {
        if let ParamValue::Enum(text) = value {
            let (v, shown) = text_to_value(project, track, path, text)?;
            *value = ParamValue::Float(v);
            found.push(Touched {
                track: track.cloned(),
                path: path.clone(),
                value: v,
                text: shown,
            });
        }
    }
    check_key(c, project)?;
    // 失敗するコマンドは、本物の適用が「何番目がなぜ」を付けて断る
    let _ = project.apply(c);
    Ok(())
}

/// `path` のプラグイン: (持ち主, プラグイン ID, 状態)
fn site_of<'a>(
    project: &'a Project,
    track: Option<&TrackId>,
    path: &ParamPath,
) -> Option<(PluginOwner, &'a str, Option<&'a str>)> {
    let clap = |s: &'a glaux_core::PluginSource| match s {
        glaux_core::PluginSource::Clap { plugin_id, state } => {
            Some((plugin_id.as_str(), state.as_deref()))
        }
        _ => None,
    };
    let track = match track {
        Some(t) => Some(project.track(t)?),
        None => None,
    };
    match path {
        ParamPath::Device { .. } => {
            let t = track?;
            let (id, state) = clap(&t.device.as_ref()?.source)?;
            Some((PluginOwner::Track(t.id.clone()), id, state))
        }
        ParamPath::Effect { id, .. } => {
            let effects = track.map_or(&project.master.effects, |t| &t.effects);
            let e = effects.iter().find(|e| e.id == *id)?;
            let (plugin, state) = clap(&e.source)?;
            Some((PluginOwner::Effect(e.id.clone()), plugin, state))
        }
        _ => None,
    }
}

fn text_to_value(
    project: &Project,
    track: Option<&TrackId>,
    path: &ParamPath,
    text: &str,
) -> Result<(f64, Option<String>), String> {
    let (owner, plugin_id, state) = site_of(project, track, path)
        .ok_or_else(|| format!("{path}: ここにはプラグインが載っていません"))?;
    let site = PluginSite {
        owner: &owner,
        plugin_id,
        state,
    };
    let infos = param_infos(plugin_id).ok_or_else(|| {
        format!(
            "{path}: プラグイン {plugin_id} を読み込めないので、表示の文字 \"{text}\" を値に直せません(数で指定する)"
        )
    })?;
    let info = param_id(path)
        .and_then(|id| infos.iter().find(|p| p.id == id))
        .ok_or_else(|| {
            format!("{path}: このつまみはプラグインにありません(list_params で確かめる)")
        })?;
    if let Some(v) = param_text_to_value(site, info.id, text).map_err(|e| format!("{path}: {e}"))? {
        return Ok(v);
    }
    let labels = param_labels(site, &[info.id])
        .ok()
        .and_then(|mut l| l.pop());
    let (head, list) = match labels {
        Some(ParamLabels::Choices(c)) => ("選べる値", c),
        Some(ParamLabels::Scale(s)) => ("目盛り", s),
        None => ("目盛り", vec![]),
    };
    let list = if list.is_empty() {
        format!("値の範囲は {}〜{}", info.min, info.max)
    } else {
        let items: Vec<String> = list.iter().map(|(v, t)| format!("{v} = \"{t}\"")).collect();
        format!("{head}: {}", items.join(", "))
    };
    Err(format!(
        "{path}({})の値 \"{text}\" を決められません。{list}。この表示の書き方か、数で指定してください",
        info.name
    ))
}

/// 数で動かしたプラグインのつまみ(同じつまみは最後の値だけ)
pub fn touched(commands: &[Command]) -> Vec<Touched> {
    fn walk(commands: &[Command], out: &mut Vec<Touched>) {
        for c in commands {
            let (track, path, value) = match c {
                Command::Batch { commands, .. } => {
                    walk(commands, out);
                    continue;
                }
                Command::SetParam { track, path, value } => (Some(track), path, value),
                Command::SetMasterParam { path, value } => (None, path, value),
                _ => continue,
            };
            let (Some(_), Some(value)) = (param_id(path), value.as_f64()) else {
                continue;
            };
            out.retain(|t| t.track.as_ref() != track || t.path != *path);
            out.push(Touched {
                track: track.cloned(),
                path: path.clone(),
                value,
                text: None,
            });
        }
    }
    let mut out = Vec::new();
    walk(commands, &mut out);
    out
}

/// 編集の返事に載せる、動かしたつまみの値と表示。`resolved` は表示の文字から直したもの。
/// 数で動かしたものは、載っているプラグインがすぐ答えられるときだけ載せる
pub fn confirm(project: &Project, touched: &[Touched], resolved: &[Touched]) -> Vec<Value> {
    let known = |t: &Touched| {
        resolved
            .iter()
            .find(|r| r.track == t.track && r.path == t.path && r.value == t.value)
    };
    // 聞くのはプラグインごとに 1 回
    /// (`touched` の何番目か, つまみの ID, 値)
    type Item = (usize, u32, f64);
    let mut ask: Vec<(PluginSite, Vec<Item>)> = Vec::new();
    let sites: Vec<Option<(PluginOwner, &str, Option<&str>)>> = touched
        .iter()
        .take(MAX_CONFIRMED)
        .map(|t| site_of(project, t.track.as_ref(), &t.path))
        .collect();
    for (i, (t, site)) in touched.iter().zip(&sites).enumerate() {
        let (None, Some(id), Some((owner, plugin_id, state))) = (known(t), param_id(&t.path), site)
        else {
            continue;
        };
        let item = (i, id, t.value);
        match ask.iter_mut().find(|(s, _)| s.owner == owner) {
            Some((_, list)) => list.push(item),
            None => ask.push((
                PluginSite {
                    owner,
                    plugin_id,
                    state: *state,
                },
                vec![item],
            )),
        }
    }
    let mut texts: Vec<Option<String>> = touched
        .iter()
        .take(MAX_CONFIRMED)
        .map(|t| known(t).and_then(|r| r.text.clone()))
        .collect();
    for (site, list) in ask {
        let values: Vec<(u32, f64)> = list.iter().map(|(_, id, v)| (*id, *v)).collect();
        for ((i, _, _), t) in list.iter().zip(live_param_texts(site, &values)) {
            texts[*i] = t;
        }
    }
    touched
        .iter()
        .zip(texts)
        .filter(|(t, text)| text.is_some() || known(t).is_some())
        .map(|(t, text)| {
            let mut v = json!({ "path": t.path, "value": t.value, "text": text });
            if let Some(track) = &t.track {
                v["track"] = json!(track);
            }
            v
        })
        .collect()
}
