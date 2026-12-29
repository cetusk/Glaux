//! コマンドラインの引数と、全体の流れ。

use super::provider::{valid_model_name, Provider};
use super::report::{compare_markdown, run_markdown, BenchRun, FORMAT, FORMAT_VERSION};
use super::runner::{self, Agent, IsolatedConfig};
use super::scenarios::{select, Scenario, SCENARIOS};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::time::Duration;

const USAGE: &str = "使い方:
  ai_bench --list
  ai_bench --provider <claude|codex|gemini|mock> [--model <名前>] [--scenarios <all|id1,id2,...>]
           [--timeout <秒>] [--out <結果.json>] [--markdown <レポート.md>]
  ai_bench --compare <a.json> <b.json> [...] [--markdown <比較.md>]";

const DEFAULT_TIMEOUT: u64 = 180;

/// 何をするか
#[derive(Debug, PartialEq)]
pub enum Action {
    Help,
    List,
    Run {
        provider: Provider,
        model: Option<String>,
        scenarios: String,
        timeout: u64,
        out: Option<PathBuf>,
    },
    Compare(Vec<PathBuf>),
}

#[derive(Debug, PartialEq)]
pub struct Args {
    pub action: Action,
    pub markdown: Option<PathBuf>,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Args> {
    let mut args = args.into_iter().peekable();
    let (mut help, mut list) = (false, false);
    let (mut provider, mut model, mut scenarios, mut timeout) = (None, None, None, None);
    let (mut out, mut markdown, mut compare) = (None, None, None);
    while let Some(a) = args.next() {
        let mut value = |what: &str| {
            args.next_if(|v| !v.starts_with("--"))
                .with_context(|| format!("{a} の後に{what}を書いてください"))
        };
        match a.as_str() {
            "--help" | "-h" => help = true,
            "--list" => list = true,
            "--provider" => provider = Some(Provider::parse(&value("相手の名前")?)?),
            "--model" => {
                let m = value("モデルの名前")?;
                if !valid_model_name(&m) {
                    bail!("モデル名に使えない文字があります: {m}");
                }
                model = Some(m);
            }
            "--scenarios" => scenarios = Some(value("課題の ID")?),
            "--timeout" => {
                let v = value("秒数")?;
                match v.parse::<u64>() {
                    Ok(n) if (1..=86_400).contains(&n) => timeout = Some(n),
                    _ => bail!("--timeout は 1〜86400 の秒数(got: {v})"),
                }
            }
            "--out" => out = Some(PathBuf::from(value("ファイル名")?)),
            "--markdown" => markdown = Some(PathBuf::from(value("ファイル名")?)),
            "--compare" => {
                let mut files = Vec::new();
                while let Some(f) = args.next_if(|v| !v.starts_with("--")) {
                    files.push(PathBuf::from(f));
                }
                if files.len() < 2 {
                    bail!("--compare には結果の JSON を 2 つ以上渡してください");
                }
                compare = Some(files);
            }
            _ => bail!("知らない引数です: {a}\n\n{USAGE}"),
        }
    }
    let run_only = model.is_some() || scenarios.is_some() || timeout.is_some() || out.is_some();
    let action = match (help, list, provider, compare) {
        (true, ..) => Action::Help,
        (false, true, None, None) if !run_only && markdown.is_none() => Action::List,
        (false, false, Some(provider), None) => Action::Run {
            provider,
            model,
            scenarios: scenarios.unwrap_or_else(|| "all".to_owned()),
            timeout: timeout.unwrap_or(DEFAULT_TIMEOUT),
            out,
        },
        (false, false, None, Some(files)) if !run_only => Action::Compare(files),
        _ => bail!("--list・--provider・--compare のどれか 1 つを指定してください\n\n{USAGE}"),
    };
    Ok(Args { action, markdown })
}

pub fn list_text() -> String {
    SCENARIOS
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{:>2}. {}\n    {}: {}\n", i + 1, s.id, s.title, s.expect))
        .collect()
}

fn write(path: &PathBuf, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("書けません: {}", path.display()))
}

pub fn main() -> Result<()> {
    let args = parse(std::env::args().skip(1))?;
    let text = match args.action {
        Action::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        Action::List => {
            print!("{}", list_text());
            return Ok(());
        }
        Action::Compare(files) => {
            let runs = files
                .iter()
                .map(|f| {
                    let text = std::fs::read_to_string(f)
                        .with_context(|| format!("読めません: {}", f.display()))?;
                    BenchRun::from_json(&text)
                        .with_context(|| format!("結果として読めません: {}", f.display()))
                })
                .collect::<Result<Vec<_>>>()?;
            compare_markdown(&runs)
        }
        Action::Run {
            provider,
            model,
            scenarios,
            timeout,
            out,
        } => {
            let scenarios = select(&scenarios)?;
            // 設定フォルダの差し替えは、スレッドを作る前に済ませる
            let config = tempfile::Builder::new()
                .prefix("glaux-ai-bench-config-")
                .tempdir()?;
            let isolated = IsolatedConfig::enter(config.path());
            let agent = Agent {
                provider,
                model: model.as_deref(),
                user_env: &isolated.user_env,
                timeout: Duration::from_secs(timeout),
            };
            let run = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(run_all(&agent, &scenarios, out.as_ref()))?;
            run_markdown(&run)
        }
    };
    match &args.markdown {
        Some(path) => write(path, &text)?,
        None => print!("{text}"),
    }
    Ok(())
}

/// 課題を順に実行する(並べると、時間の比較がほかの課題の影響を受ける)。
/// `out` があれば 1 題終わるごとに書き直す(長い実行を途中で止めても、そこまでの結果が残る)
pub async fn run_all(
    agent: &Agent<'_>,
    scenarios: &[&Scenario],
    out: Option<&PathBuf>,
) -> Result<BenchRun> {
    let mut run = BenchRun {
        format: FORMAT.to_owned(),
        version: FORMAT_VERSION,
        provider: agent.provider.id().to_owned(),
        model: agent.model.map(str::to_owned),
        glaux_version: env!("CARGO_PKG_VERSION").to_owned(),
        started: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        timeout_secs: agent.timeout.as_secs(),
        scenarios: Vec::new(),
    };
    for (i, sc) in scenarios.iter().enumerate() {
        eprintln!("[{}/{}] {} {}", i + 1, scenarios.len(), sc.id, sc.title);
        let (r, model) = runner::run(agent, sc)
            .await
            .with_context(|| format!("課題 {} を実行できません", sc.id))?;
        eprintln!(
            "      {} {} 点、道具 {} 回(失敗 {})、{:.1} 秒{}",
            if r.passed { "合格" } else { "不合格" },
            r.score,
            r.tool_calls,
            r.tool_errors,
            r.elapsed_secs,
            r.error
                .as_ref()
                .map(|e| format!("\n      {e}"))
                .unwrap_or_default()
        );
        run.model = run.model.or(model);
        run.scenarios.push(r);
        if let Some(path) = out {
            write(path, &serde_json::to_string_pretty(&run)?)?;
        }
    }
    Ok(run)
}
