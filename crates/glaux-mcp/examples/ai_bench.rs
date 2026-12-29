//! AI プロバイダ(Claude / Codex / Gemini)の品質を、同じ 10 題で比べる。
//!
//! 1 題ごとに一時的な曲を作り、AI の CLI をアプリのチャットと同じ引数でヘッドレス起動して指示を渡す。
//! 道具の呼び出し・失敗は MCP サーバーの側で数え(CLI の出力の形に左右されない)、できた曲を自動で採点する。
//!
//! ```text
//! cargo run -p glaux-mcp --example ai_bench -- --list
//! cargo run -p glaux-mcp --example ai_bench -- --provider mock
//! cargo run -p glaux-mcp --example ai_bench -- --provider claude --out claude.json
//! cargo run -p glaux-mcp --example ai_bench -- --compare claude.json codex.json --markdown compare.md
//! ```
//!
//! 使い方の詳細は `docs/MUSIC_BENCHMARK.md`。

#[path = "ai_bench/mod.rs"]
mod ai_bench;

fn main() -> std::process::ExitCode {
    match ai_bench::cli::main() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("エラー: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
