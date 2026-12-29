//! ベンチマークの本体。
//!
//! - `scenarios`: 10 題(指示文と曲の用意)
//! - `checks`: 課題ごとの達成条件
//! - `score`: 採点の材料(曲の前後・解析の道具の結果)と音の読み取り
//! - `meter`: 道具の呼び出しを数える MCP サーバー(どの AI も同じ基準)
//! - `provider`: AI の CLI の起動(アプリのチャットと同じ引数)
//! - `mock`: 外部の CLI を使わない模擬の AI(決まった手順)
//! - `runner`: 1 題を用意 → 実行 → 採点
//! - `report`: 結果の形(JSON)と Markdown
//! - `cli`: コマンドラインの引数

pub mod checks;
pub mod cli;
pub mod meter;
pub mod mock;
pub mod provider;
pub mod report;
pub mod runner;
pub mod scenarios;
pub mod score;

#[cfg(test)]
mod tests;
