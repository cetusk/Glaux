//! AI の CLI のヘッドレス起動。引数・隔離・システムプロンプトはアプリのチャット
//! (`app/src-tauri/src/chat.rs`・`gemini.rs`)と同じにする。アプリは Tauri に依存するバイナリのクレートで
//! ここから呼べないので写しを持ち、食い違いはテスト(`tests.rs` の `launch_matches_the_app_chat`)で見張る。
//! 違うのは、会話を CLI の履歴に残さないこと(`--no-session-persistence` / `--ephemeral`)だけ。

use super::report::RunStatus;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    Gemini,
    /// 外部の CLI を使わない、決まった手順の模擬の AI
    Mock,
}

impl Provider {
    pub fn parse(s: &str) -> Result<Provider> {
        Ok(match s {
            "claude" => Provider::Claude,
            "codex" => Provider::Codex,
            "gemini" => Provider::Gemini,
            "mock" => Provider::Mock,
            _ => bail!("--provider は claude / codex / gemini / mock のどれか(got: {s})"),
        })
    }

    pub fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Gemini => "gemini",
            Provider::Mock => "mock",
        }
    }
}

/// `--model` に渡してよい値か(別のオプションの注入と、cmd.exe が特別に扱う文字を防ぐ。chat.rs と同じ規則)
pub fn valid_model_name(m: &str) -> bool {
    m.len() <= 128
        && m.starts_with(|c: char| c.is_ascii_alphanumeric())
        && m.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '[' | ']' | '/' | ':')
        })
}

/// チャット固有の指示(chat.rs の CHAT_PROMPT の写し)
pub const CHAT_PROMPT: &str = "あなたは DAW『Glaux』に組み込まれた作曲アシスタントです。\
    プロジェクトの閲覧・編集は必ず glaux の MCP ツールで行い、project.json などのファイルを直接読み書きしないでください\
    (スクリプトやファイルは作らない)。\
    人間(ユーザー)も UI から並行して編集するので、会話の記憶より各応答の project_version と get_changes を信頼してください。\
    指示には【対象クリップ】【対象範囲の指定】【音作り中のトラック】などの補足が付くことがあります。\
    直す範囲はその対象に限り、確かめる範囲(前後の小節・同じ小節のほかのパート・繰り返しの所)は広く取ってください。\
    前の指示(「〜はまだしない」など)とぶつかるときは、今の指示を優先してください。\
    決め手(ジャンル・雰囲気・長さ・編成など)が読み取れない新しい曲・大きな作り変えは、作る前に ask_user で尋ねてターンを終える。\
    【おまかせ】が付いた指示では尋ねず、決め手を選んで最後まで作る。";

/// 返答の言語の指示(chat.rs の REPLY_JA の写し)
pub const REPLY_JA: &str = "返答は簡潔な日本語で、行った編集の要点だけ述べてください。途中の経過の一言も日本語で書き、英語に切り替えないでください。";

fn system_prompt() -> String {
    format!("{CHAT_PROMPT}{REPLY_JA}\n\n{}", glaux_mcp::guide::CORE)
}

/// Gemini CLI の道具の許可の規則(gemini.rs の POLICY の写し)
pub const GEMINI_POLICY: &str = r#"# Glaux が書いたファイル(毎回書き直す)。Glaux の MCP の道具だけを許し、ほかはすべて断る
[[rule]]
toolName = "*"
mcpName = "glaux"
decision = "allow"
priority = 999

[[rule]]
toolName = "*"
decision = "deny"
priority = 900
"#;

pub fn claude_args(mcp_url: &str, model: Option<&str>) -> Vec<String> {
    let config = json!({ "mcpServers": { "glaux": { "type": "http", "url": mcp_url } } });
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--mcp-config",
        &config.to_string(),
        "--strict-mcp-config",
        "--allowedTools",
        "mcp__glaux",
        "--append-system-prompt",
        &system_prompt(),
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(m) = model {
        args.extend(["--model".to_owned(), m.to_owned()]);
    }
    args
}

/// TOML の基本文字列(JSON の文字列のエスケープは TOML でもそのまま通る)
fn toml_string(s: &str) -> String {
    Value::String(s.to_owned()).to_string()
}

pub fn codex_args(mcp_url: &str, model: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--ephemeral",
    ]
    .map(str::to_owned)
    .to_vec();
    for c in [
        "sandbox_mode=\"read-only\"".to_owned(),
        "approval_policy=\"never\"".to_owned(),
        "web_search=\"disabled\"".to_owned(),
        "features.shell_tool=false".to_owned(),
        "features.unified_exec=false".to_owned(),
        format!("mcp_servers.glaux.url={}", toml_string(mcp_url)),
        "mcp_servers.glaux.default_tools_approval_mode=\"approve\"".to_owned(),
        format!("developer_instructions={}", toml_string(&system_prompt())),
    ] {
        args.extend(["-c".to_owned(), c]);
    }
    if let Some(m) = model {
        args.extend(["-m".to_owned(), m.to_owned()]);
    }
    args.push("-".to_owned());
    args
}

/// Gemini CLI の作業フォルダ(設定・許可の規則・システムプロンプト)。課題の一時フォルダの中に作る
struct GeminiWorkspace {
    dir: PathBuf,
    policy: PathBuf,
    system: PathBuf,
}

fn gemini_settings(mcp_url: &str) -> Value {
    json!({
        "mcpServers": { "glaux": { "httpUrl": mcp_url, "trust": true } },
        "mcp": { "allowed": ["glaux"], "serverCommand": "" },
        "tools": {
            "core": [], "allowed": [], "sandbox": false,
            "discoveryCommand": "", "callCommand": ""
        },
        "hooksConfig": { "enabled": false },
        "skills": { "enabled": false },
        "experimental": {
            "enableAgents": false,
            "autoMemory": false,
            "adk": { "agentSessionNoninteractiveEnabled": false }
        },
        "context": { "includeDirectoryTree": false },
        "ide": { "enabled": false },
        "advanced": { "ignoreLocalEnv": true }
    })
}

fn prepare_gemini(work: &Path, mcp_url: &str) -> Result<GeminiWorkspace> {
    let dir = work.join("gemini");
    let conf = dir.join(".gemini");
    std::fs::create_dir_all(&conf)?;
    let ws = GeminiWorkspace {
        policy: conf.join("glaux-policy.toml"),
        system: conf.join("glaux-system.md"),
        dir,
    };
    std::fs::write(
        conf.join("settings.json"),
        gemini_settings(mcp_url).to_string(),
    )?;
    std::fs::write(&ws.policy, GEMINI_POLICY)?;
    std::fs::write(&ws.system, system_prompt())?;
    Ok(ws)
}

pub fn gemini_args(policy: &Path, model: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "--output-format",
        "stream-json",
        "--skip-trust",
        "--approval-mode",
        "default",
        "--extensions",
        "none",
        "--allowed-mcp-server-names",
        "glaux",
        "--admin-policy",
    ]
    .map(str::to_owned)
    .to_vec();
    args.push(policy.to_string_lossy().into_owned());
    if let Some(m) = model {
        args.extend(["--model".to_owned(), m.to_owned()]);
    }
    args
}

/// stdin で渡す指示。Gemini CLI が自分の記法として読む所(`@ファイル`・先頭の `/`)を打ち消す(gemini.rs と同じ)
pub fn prompt_text(provider: Provider, prompt: &str) -> String {
    if provider != Provider::Gemini {
        return prompt.to_owned();
    }
    let mut out = String::with_capacity(prompt.len() + 8);
    if prompt.starts_with('/') {
        out.push(' ');
    }
    let mut prev = '\0';
    for c in prompt.chars() {
        if c == '@' && prev != '\\' {
            out.push('\\');
        }
        out.push(c);
        prev = c;
    }
    out
}

/// 1 回の起動に要るもの
pub struct Launch<'a> {
    pub provider: Provider,
    pub model: Option<&'a str>,
    pub mcp_url: &'a str,
    /// 課題の曲のフォルダ(CLI の作業フォルダ)
    pub project_dir: &'a Path,
    /// 課題の一時フォルダ
    pub work_dir: &'a Path,
    /// 設定フォルダの環境変数の元の値(CLI には、ログインが読めるよう元の値を渡す)
    pub user_env: &'a [(&'static str, Option<OsString>)],
}

/// CLI の実行の結果
#[derive(Debug, PartialEq)]
pub struct CliOutcome {
    pub status: RunStatus,
    pub error: Option<String>,
    /// CLI が名乗った実際のモデル名(Claude・Gemini)
    pub model: Option<String>,
}

pub fn spawn(l: &Launch) -> Result<Child> {
    let gemini = match l.provider {
        Provider::Gemini => Some(prepare_gemini(l.work_dir, l.mcp_url)?),
        _ => None,
    };
    let configure = |cmd: &mut Command| {
        cmd.current_dir(l.project_dir);
        match l.provider {
            Provider::Claude => {
                cmd.args(claude_args(l.mcp_url, l.model))
                    // Claude Code の中からこのベンチマークを動かしても、ふつうの起動と同じにする
                    .env_remove("CLAUDECODE");
            }
            Provider::Codex => {
                cmd.args(codex_args(l.mcp_url, l.model));
            }
            Provider::Gemini => {
                if let Some(ws) = &gemini {
                    cmd.args(gemini_args(&ws.policy, l.model))
                        .current_dir(&ws.dir)
                        .env("GEMINI_SYSTEM_MD", &ws.system)
                        .env("GEMINI_CLI_TRUST_WORKSPACE", "true")
                        .env("GEMINI_CLI_NO_RELAUNCH", "true")
                        .env("GEMINI_SANDBOX", "false")
                        .env("NO_COLOR", "1")
                        .env_remove("GEMINI_WRITE_SYSTEM_MD")
                        .env_remove("GEMINI_CLI_IDE_WORKSPACE_PATH");
                }
            }
            Provider::Mock => {}
        }
        for (name, value) in l.user_env {
            match value {
                Some(v) => cmd.env(name, v),
                None => cmd.env_remove(name),
            };
        }
    };
    let name = l.provider.id();
    spawn_cli(name, configure).with_context(|| {
        format!("{name} を起動できません(PATH にあるか、ログインしてあるかを確認)")
    })
}

/// Windows の npm 版は `<名前>.cmd`、ネイティブ版は `<名前>.exe` なので順に試す(chat.rs と同じ)
pub fn spawn_cli(name: &str, configure: impl Fn(&mut Command)) -> std::io::Result<Child> {
    let spawn = |program: &str| {
        let mut cmd = Command::new(program);
        configure(&mut cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd.spawn()
    };
    #[cfg(windows)]
    match spawn(&format!("{name}.cmd")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        other => return other,
    }
    spawn(name)
}

/// CLI のプロセスを、その子ごと止める(Windows の npm 版は cmd.exe の子として node.exe が動く。chat.rs と同じ)
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    let _ = child.start_kill();
}

/// CLI の出力から分かったこと。採点と道具の数え上げには使わない(実際のモデル名と、失敗の理由だけ)
#[derive(Default, Debug, PartialEq)]
pub struct Said {
    pub model: Option<String>,
    /// ターンが失敗で終わった理由
    pub failed: Option<String>,
    /// 途中の警告・エラーの最後の 1 つ(異常終了したときの説明に使う)
    pub warning: Option<String>,
}

impl Said {
    pub fn read(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            return;
        };
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => self.model = text(&v["model"]),
            // Gemini の auto は実際のモデルの名前ではない
            Some("init") => self.model = text(&v["model"]).filter(|m| !m.starts_with("auto")),
            Some("result") if v["is_error"] == true => {
                self.failed = text(&v["result"]).or_else(|| text(&v["subtype"]));
            }
            Some("result") if v["status"] == "error" => {
                self.failed = text(&v["error"]["message"]).or(Some("error".to_owned()));
            }
            Some("turn.failed") => {
                self.failed = text(&v["error"]["message"]).or(Some("turn.failed".to_owned()));
            }
            Some("error") => self.warning = text(&v["message"]),
            _ => {}
        }
    }
}

/// 起動した CLI に指示を渡し、終わるか時間切れになるまで待つ
pub async fn drive(mut child: Child, prompt: &str, timeout: Duration) -> Result<CliOutcome> {
    let mut stdin = child.stdin.take().context("stdin を開けません")?;
    let stdout = child.stdout.take().context("stdout を開けません")?;
    let mut stderr = child.stderr.take().context("stderr を開けません")?;
    let prompt = prompt.as_bytes().to_vec();
    // 書き込み・読み取りは別々に進める(どちらかの管が詰まって止まらないように)
    let writer = tokio::spawn(async move {
        // CLI が先に終わっていたら書けない。理由は終了コードと stderr で分かる
        let _ = stdin.write_all(&prompt).await;
        let _ = stdin.shutdown().await;
    });
    let said = tokio::spawn(async move {
        let mut said = Said::default();
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            said.read(&line);
        }
        said
    });
    let errors = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    });

    let exited = tokio::time::timeout(timeout, child.wait()).await;
    if exited.is_err() {
        kill_tree(&mut child);
        let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
    }
    writer.abort();
    // 孫のプロセスが管を握ったままでも、ここで待ち続けない
    let grace = Duration::from_secs(5);
    let said = match tokio::time::timeout(grace, said).await {
        Ok(Ok(s)) => s,
        _ => Said::default(),
    };
    let errors = match tokio::time::timeout(grace, errors).await {
        Ok(Ok(s)) => s,
        _ => String::new(),
    };

    let (status, error) = match exited {
        Err(_) => (
            RunStatus::Timeout,
            Some(format!("{} 秒で終わらなかった", timeout.as_secs())),
        ),
        Ok(code) => {
            let code = code.context("CLI の終了を待てません")?;
            match said.failed {
                Some(e) => (RunStatus::Error, Some(e)),
                None if code.success() => (RunStatus::Completed, None),
                None => {
                    let lines: Vec<&str> =
                        errors.lines().filter(|l| !l.trim().is_empty()).collect();
                    let tail = lines[lines.len().saturating_sub(5)..].join(" / ");
                    let why = said.warning.unwrap_or(tail);
                    (RunStatus::Error, Some(format!("異常終了({code}): {why}")))
                }
            }
        }
    };
    Ok(CliOutcome {
        status,
        error,
        model: said.model,
    })
}
