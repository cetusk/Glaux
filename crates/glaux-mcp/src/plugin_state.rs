//! プラグインの状態の中身(配線・LFO の形・ウェーブテーブルなど)を見る・書き換える(MCP の `plugin_state`)。
//!
//! 書き換えは一時的なプラグインに読ませて確かめてから、音源は `set_device`、エフェクトは `set_effect_state` の
//! 1 件で書く(取り消しで元に戻る)。確かめに通らなければエラーで、曲は変わらない。

use crate::clap_presets::{clap_site, clap_track};
use glaux_clap::StateAction;
use glaux_core::{Command, PluginSource, Project};
use glaux_engine::plugins::{parse_param_key, PluginOwner};
use serde_json::{json, Map, Value};

/// 何をするか
#[derive(Clone, Copy, Debug)]
pub enum Action {
    Inspect,
    ListWavetables,
    Edit(StateAction),
}

impl Action {
    const ALL: [(&'static str, Action); 7] = [
        ("inspect", Action::Inspect),
        ("set_modulation", Action::Edit(StateAction::SetModulation)),
        (
            "remove_modulation",
            Action::Edit(StateAction::RemoveModulation),
        ),
        ("set_lfo_shape", Action::Edit(StateAction::SetLfoShape)),
        ("set_wavetable", Action::Edit(StateAction::SetWavetable)),
        ("list_wavetables", Action::ListWavetables),
        ("patch", Action::Edit(StateAction::Patch)),
    ];

    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| *a)
            .ok_or_else(|| {
                let names: Vec<&str> = Self::ALL.iter().map(|(n, _)| *n).collect();
                format!("action は {} のどれかです: {name}", names.join(" / "))
            })
    }
}

/// ウェーブテーブルの一覧で返す件数
const TABLES: usize = 60;

/// 上書きしているつまみがあれば、その注意
fn override_note(params: &glaux_core::ParamMap) -> Option<String> {
    let keys: Vec<&str> = params
        .keys()
        .filter(|k| parse_param_key(k).is_some())
        .map(String::as_str)
        .collect();
    (!keys.is_empty()).then(|| {
        format!(
            "set_param で上書きしたつまみは、状態の値より優先されます: {}",
            keys.join("・")
        )
    })
}

/// 状態の中身を見る(時間がかかることがあるので、別スレッドで呼ぶこと)
pub fn inspect(
    project: &Project,
    owner: &PluginOwner,
    filter: Option<&str>,
) -> Result<Value, String> {
    let site = clap_site(project, owner)?;
    let mut v = glaux_engine::plugin_state::inspect(site.plugin_id, site.state, filter)?;
    v["plugin_id"] = json!(site.plugin_id);
    if let Some(n) = override_note(site.params) {
        v["note"] = json!(n);
    }
    Ok(v)
}

/// 手元のウェーブテーブルの一覧(Vital)
pub fn list_wavetables(filter: Option<&str>) -> Value {
    glaux_engine::plugin_state::wavetables(filter, TABLES)
}

/// 書き換えのコマンド・履歴のラベル・返す情報。一時的にプラグインを作るので、別スレッドで呼ぶこと
pub fn edit_command(
    project: &Project,
    owner: &PluginOwner,
    action: StateAction,
    params: &Map<String, Value>,
) -> Result<(Command, String, Value), String> {
    let site = clap_site(project, owner)?;
    let e = glaux_engine::plugin_state::edit(site.plugin_id, site.state, action, params)?;
    let (ja, en) = match action {
        StateAction::SetModulation => ("配線をつなぐ", "connect modulation"),
        StateAction::RemoveModulation => ("配線を外す", "remove modulation"),
        StateAction::SetLfoShape => ("LFO の形", "LFO shape"),
        StateAction::SetWavetable => ("ウェーブテーブル", "wavetable"),
        StateAction::Patch => ("設定", "settings"),
    };
    let label = glaux_core::tr!(
        "{} のプラグインの中身: {ja}",
        "Plugin internals of {}: {en}",
        site.place
    );
    let command = match owner {
        PluginOwner::Track(tid) => {
            let (_, device, _, _) = clap_track(project, tid)?;
            let mut device = device.clone();
            device.source = PluginSource::Clap {
                plugin_id: site.plugin_id.to_owned(),
                state: Some(e.state),
            };
            Command::SetDevice {
                track: tid.clone(),
                device: Some(device),
            }
        }
        PluginOwner::Effect(fx) => Command::SetEffectState {
            id: fx.clone(),
            state: Some(e.state),
        },
    };
    let mut notes = e.notes;
    notes.extend(override_note(site.params));
    let mut info = json!({ "changed": e.summary });
    if !notes.is_empty() {
        info["notes"] = json!(notes);
    }
    if !e.adjusted.is_empty() {
        info["adjusted"] = json!(e.adjusted);
    }
    Ok((command, label, info))
}
