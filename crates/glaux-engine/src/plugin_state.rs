//! プラグインの状態の中身(モジュレーションの配線・LFO の形・ウェーブテーブルなど)を調べる・書き換える。
//!
//! 再生中のプラグインには触らず、呼んだスレッドに一時的に作ったもので確かめてから、新しい状態(base64)を返す。
//! それをプロジェクトに書けば、再生中のプラグインは同期で読み込み直す。重いので UI スレッドで呼ばないこと。

use crate::plugins::{
    decode_state, dll_locks, encode_state, find, temporary_plugin as temporary, DllLocks,
};
use glaux_clap::{ClapPlugin, PluginInfo, StateAction};
use serde_json::{Map, Value};
use std::sync::Arc;

fn plugin(plugin_id: &str) -> Result<(PluginInfo, Arc<DllLocks>), String> {
    let info =
        find(plugin_id).ok_or_else(|| format!("CLAP プラグインが見つかりません: {plugin_id}"))?;
    let locks = dll_locks(&info.path);
    Ok((info, locks))
}

fn decode(state: &str) -> Result<Vec<u8>, String> {
    decode_state(state).ok_or_else(|| "プロジェクトに保存された状態を読めません".to_owned())
}

/// プロジェクトに書いてある状態を読み込んだ、一時的なプラグイン。状態がまだ無ければ初期状態のまま
fn open(
    info: &PluginInfo,
    locks: &DllLocks,
    state: Option<&str>,
) -> Result<(ClapPlugin, Vec<u8>), String> {
    let saved = state.map(decode).transpose()?;
    let mut p = temporary(info, locks)?;
    let bytes = match saved {
        Some(b) => {
            p.load_state(&b).map_err(|e| e.to_string())?;
            p.poll();
            b
        }
        None => p.save_state().map_err(|e| e.to_string())?,
    };
    Ok((p, bytes))
}

/// 状態の中身の要約。`state` はプロジェクトに書いてある状態(base64)で、まだ無ければプラグインの初期状態を見る
pub fn inspect(
    plugin_id: &str,
    state: Option<&str>,
    filter: Option<&str>,
) -> Result<Value, String> {
    let bytes = match state {
        Some(s) => decode(s)?,
        None => {
            let (info, locks) = plugin(plugin_id)?;
            let _one = locks.inspect.lock().unwrap_or_else(|e| e.into_inner());
            open(&info, &locks, None)?.1
        }
    };
    Ok(glaux_clap::inspect_state(&bytes, filter))
}

/// 書き換えて、プラグインに受け付けられた状態
#[derive(Debug)]
pub struct EditedState {
    /// 新しい状態(base64)
    pub state: String,
    /// 何をどう変えたか
    pub summary: Value,
    pub notes: Vec<String>,
    /// プラグインが範囲に収めるなどして直した値
    pub adjusted: Vec<Value>,
}

/// 状態を書き換え、実際のプラグインに読ませて残っていることを確かめる。受け付けられなければエラー
pub fn edit(
    plugin_id: &str,
    state: Option<&str>,
    action: StateAction,
    params: &Map<String, Value>,
) -> Result<EditedState, String> {
    let (info, locks) = plugin(plugin_id)?;
    let _one = locks.inspect.lock().unwrap_or_else(|e| e.into_inner());
    // 今の状態を先に読ませておくと、書き換えた方を黙って無視されたときに見分けられる
    let (mut p, now) = open(&info, &locks, state)?;
    let e = glaux_clap::edit_state(&now, action, params, &crate::preset_paths::all())
        .map_err(|e| e.to_string())?;
    let adjusted = e.try_on(&mut p).map_err(|e| e.to_string())?;
    Ok(EditedState {
        state: encode_state(&e.bytes),
        summary: e.summary,
        notes: e.notes,
        adjusted,
    })
}

/// 手元の Vital のウェーブテーブルの一覧
pub fn wavetables(filter: Option<&str>, limit: usize) -> Value {
    glaux_clap::list_wavetables(&crate::preset_paths::all(), filter, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glaux_clap::testing::{vital_info, vital_json, vital_state, VITAL_ID};
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn states_are_edited_only_when_the_plugin_accepts_them() {
        crate::plugins::add_plugin_for_test(vital_info());
        // まだ状態の無いプラグインでも、初期状態から始められる
        let route = |to: &str| map(json!({ "source": "lfo_1", "destination": to, "amount": 0.5 }));
        let set = StateAction::SetModulation;
        let e = edit(VITAL_ID, None, set, &route("filter_1_cutoff")).unwrap();
        let v = inspect(VITAL_ID, Some(&e.state), None).unwrap();
        assert_eq!(v["format"], "vital");
        assert_eq!(v["modulations"][0]["destination"], "filter_1_cutoff");
        // 受け付けられない配線・無いプラグイン・壊れた状態はエラー
        let err = edit(VITAL_ID, Some(&e.state), set, &route("chorus_on")).unwrap_err();
        assert!(err.contains("受け付けませんでした"), "{err}");
        assert!(edit("no.such.plugin", None, set, &route("filter_1_cutoff")).is_err());
        assert!(edit(VITAL_ID, Some("@@"), set, &route("filter_1_cutoff")).is_err());
        // 範囲に収められた値は、実際の値を返す
        let p = map(json!({ "set": { "modulation_1_amount": 9 } }));
        let e = edit(VITAL_ID, Some(&e.state), StateAction::Patch, &p).unwrap();
        assert_eq!(e.adjusted[0]["actual"], 1.0);
    }

    #[test]
    fn vital_files_in_added_folders_are_listed_and_loaded() {
        crate::plugins::add_plugin_for_test(vital_info());
        let dir = tempfile::tempdir().unwrap();
        let mut v = vital_json();
        v["preset_name"] = json!("Glaux Test Growl");
        v["settings"]["filter_1_cutoff"] = json!(99.0);
        let file = dir.path().join("Bass").join("growl.vital");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, vital_state(&v).strip_suffix(&[0]).unwrap()).unwrap();
        let mine = |l: &[glaux_clap::PresetEntry]| {
            let p = l.iter().find(|p| p.name == "Glaux Test Growl")?;
            Some((p.id(), p.category.clone()))
        };
        assert!(mine(&crate::plugins::presets(VITAL_ID, false).unwrap()).is_none());
        // フォルダを足すと、探し直しを頼まなくても出る
        crate::preset_paths::add_for_test(dir.path().to_owned());
        let (id, category) = mine(&crate::plugins::presets(VITAL_ID, false).unwrap()).unwrap();
        assert_eq!(category, "Bass");
        let state = crate::plugins::state_with_preset(VITAL_ID, None, &id).unwrap();
        let v = inspect(VITAL_ID, Some(&state), Some("filter_1_cutoff")).unwrap();
        assert_eq!(v["settings"]["filter_1_cutoff"], 99.0);
    }
}
