//! # glaux-clap
//!
//! CLAP プラグイン(MIT ライセンスのオープンなプラグイン規格)を Glaux から使うためのホスト。
//! バインディングは `clack-host`(MIT OR Apache-2.0)。
//!
//! - [`scan()`] … インストール済みプラグインを探して一覧にする
//! - [`ClapPlugin`] … インスタンスの生成・起動・状態の保存と復元(メインスレッド側)
//! - [`ClapProcessor`] … 音声処理(オーディオスレッド側。アロケーションなし)
//!
//! スレッドの約束(CLAP の仕様): `ClapPlugin` は作ったスレッドから動かさない。
//! `ClapProcessor` はオーディオスレッドへ渡して使い、止めるときはメインスレッドへ戻して
//! [`ClapPlugin::deactivate`] に渡す。

mod backend;
mod ext_presets;
mod host;
mod paramtext;
mod plugin;
mod presets;
mod scan;
mod scan_cache;
mod state_edit;
#[cfg(any(test, feature = "test-support"))]
mod testing_state;
mod vst3host;
mod vst3param;
mod vstpreset;
#[cfg(windows)]
mod window;
#[cfg(target_os = "linux")]
mod window_x11;

pub use backend::{is_vst3_id, ClapPlugin, ClapProcessor, VST3_PREFIX};
pub use ext_presets::list_ext_presets;
pub use host::{
    mark_audio_thread, mark_event_loop_thread, mark_main_thread, set_event_loop_support,
};
pub use plugin::{GuiEvent, HostTransport, NoteMsg, ParamInfo, MAX_EVENTS, MAX_FRAMES};
pub use presets::{list_presets, PresetEntry, PresetLocation};
pub use scan::{default_search_paths, describe, scan, vst3_search_paths, PluginInfo};
pub use state_edit::{edit_state, inspect_state, list_wavetables, StateAction, StateEdit};

/// ほかのクレートの試験で使う偽のプラグイン(feature `test-support`)
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    pub use crate::testing_state::{vital_json, vital_state, vital_table};
    pub use crate::vst3host::ducker::{ducker_info, vital_info, DUCKER_ID, VITAL_ID};
    pub use crate::vst3host::fake_synth::{gentle_info, steep_info, GENTLE_ID, STEEP_ID};
}

/// プラグインの画面のためのウィンドウメッセージを処理する(プラグインのメインスレッドで
/// こまめに呼ぶ。Windows 以外では何もしない。Linux はウィンドウごとに [`ClapPlugin::gui_tick`] で処理する)。
pub fn pump_gui_events() {
    #[cfg(windows)]
    window::pump_messages();
}

use clack_host::prelude::PluginEntry;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, thiserror::Error)]
pub enum ClapError {
    #[error("プラグインを読み込めません: {0}")]
    Load(String),
    #[error("プラグインを起動できません: {0}")]
    Activate(String),
    #[error("プラグインの状態を扱えません: {0}")]
    State(String),
    #[error("プラグインの画面を開けません: {0}")]
    Gui(String),
}

/// 読み込んだ DLL が、読み込んだときにどのファイルだったか(`.clap` / `.vst3` の場所 → 見分け)
fn loaded_files() -> std::sync::MutexGuard<'static, HashMap<PathBuf, scan_cache::FileKey>> {
    static FILES: OnceLock<Mutex<HashMap<PathBuf, scan_cache::FileKey>>> = OnceLock::new();
    FILES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `path` の DLL を `load` で読み込み、どのファイルを読んだかを控える
/// (読み込みの間に置き換わったかもしれないときは控えない)。
fn load_noted<T>(path: &Path, load: impl FnOnce() -> Result<T, ClapError>) -> Result<T, ClapError> {
    let before = scan_cache::FileKey::of(path);
    let loaded = load()?;
    if let Some(key) = before.filter(|b| scan_cache::FileKey::of(path).as_ref() == Some(b)) {
        loaded_files().insert(path.to_owned(), key);
    }
    Ok(loaded)
}

/// 読み込んである `path` の DLL の、読み込んだときのファイルの見分け
fn loaded_from(path: &Path) -> Option<scan_cache::FileKey> {
    loaded_files().get(path).cloned()
}

/// 読み込んだ `.clap`(DLL)をプロセス内で使い回す(同じファイルを何度も開かない)。
/// 外さない理由は [`scan_cache`]。
fn load_entry(path: &Path) -> Result<PluginEntry, ClapError> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, PluginEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = map.get(path) {
        return Ok(e.clone());
    }
    let entry = load_noted(path, || {
        // SAFETY: CLAP プラグインのエントリを読み込む(プラグインのコードを実行する)。
        // 読み込む対象はユーザーがインストールした CLAP ファイルに限る
        unsafe { PluginEntry::load(path) }
            .map_err(|e| ClapError::Load(format!("{}: {e}", path.display())))
    })?;
    map.insert(path.to_owned(), entry.clone());
    Ok(entry)
}

#[cfg(test)]
mod tests;
