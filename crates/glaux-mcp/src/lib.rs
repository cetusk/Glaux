//! glaux-mcp のライブラリ部。
//!
//! - [`store`]: `MySong.glaux/` フォルダの読み書き
//! - [`actor`]: `Session` を所有するアクタースレッドとそのハンドル
//! - [`plan_store`]: 旋律の計画 `plans.json` と、曲とは別の計画の履歴の読み書き
//! - [`server`]: MCP ツール定義(rmcp)
//!
//! バイナリ(`main.rs`)はこれらを stdio トランスポートで束ねるだけ。
//! Tauri アプリからも同じ [`actor::SessionHandle`] を使う想定。

pub mod actor;
pub mod argcheck;
pub mod assets;
pub mod bounce;
pub mod changes;
pub mod character;
pub mod clap_presets;
pub mod clip_edit;
pub mod compact;
pub mod design;
pub mod easy_sound;
pub mod export;
pub mod fx_presets;
pub mod game_export;
pub mod guide;
pub mod instruments;
pub mod midi;
pub mod mixcritique;
pub mod models;
pub mod musicxml;
pub mod musicxml_in;
mod peaks;
pub mod plan_store;
pub mod plan_view;
pub mod plugin_catalog;
mod plugin_state;
mod plugin_text;
pub mod preset_index;
pub mod presets;
mod project_view;
pub mod recipes;
pub mod recommend;
pub mod recon;
pub mod recon_physics;
pub mod recon_timbre;
pub mod roles;
pub mod server;
pub mod sfz_packs;
pub mod shape_sound;
pub mod sound;
pub mod stems;
pub mod store;
pub mod transcribe;
pub mod variants;
pub mod wavetables;
pub mod wobble;
pub mod words;
