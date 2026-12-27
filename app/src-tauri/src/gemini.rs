//! チャットの相手が Gemini(Gemini CLI = `gemini`)のときの、起動の引数・隔離・出力の解釈。
//! (0.72.1 の実物を、API のまねをするサーバーにつないで確かめた。`gemini_end_to_end`)
//!
//! Gemini CLI には Claude の `--strict-mcp-config` や Codex の `--ignore-user-config` に当たる
//! 1 つの指定が無いので、Glaux の道具だけを使わせるために次を重ねる:
//!
//! 1. **Glaux 専用の作業フォルダ**(設定フォルダの `gemini/glaux-<プロジェクトの印>`)で動かす。
//!    プロジェクトのフォルダでは動かさない(もらった曲のフォルダに `.gemini/` が入っていても読まれない)
//! 2. その中の `.gemini/settings.json`([`settings_json`])。ユーザーの設定より優先され、内蔵の道具・hook・
//!    skill・サブエージェント・道具を探すコマンドを切り、Glaux の MCP サーバーを足す
//! 3. `--admin-policy`([`POLICY`])。ユーザーの許可の規則より強く、「Glaux の道具は許す・ほかは全部断る」。
//!    読めなかったとき・無視されたときは 2 の `tools.core: []` で **全部断られる**(安全な側に倒れる)
//! 4. `--extensions none`・`--allowed-mcp-server-names glaux`・`--approval-mode default`
//! 5. 指示の中の `@名前` を打ち消す([`prompt_text`])。CLI は `@ファイル` を道具を通さずに読んで送るので、
//!    3 では止まらない
//!
//! システム設定のファイル(`GEMINI_CLI_SYSTEM_SETTINGS_PATH`)は使えない。管理者だけが書ける場所でないと、
//! CLI が「安全でない」として読み飛ばす。

use crate::chat::ChatEvent;
use glaux_core::i18n::t;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Glaux の MCP サーバーの道具の名前に CLI が付ける接頭辞(`mcp_<サーバー名>_<道具>`)
const TOOL_PREFIX: &str = "mcp_glaux_";

/// 道具の許可の規則。`mcpName` だけの規則は 0.72.1 では「不正」として捨てられるので `toolName` も書く
const POLICY: &str = r#"# Glaux が書いたファイル(毎回書き直す)。Glaux の MCP の道具だけを許し、ほかはすべて断る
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

/// 作業フォルダの置き場。ログインの端末・モデルの一覧もここで動かす
pub fn root_dir() -> PathBuf {
    crate::projects::config_dir().join("gemini")
}

/// プロジェクトごとの作業フォルダ。CLI は会話を作業フォルダごとに保存するので、プロジェクトごとに分ける
fn workspace_dir(root: &Path, project_dir: &str) -> PathBuf {
    let hash = Sha256::digest(project_dir.as_bytes());
    let tag: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    root.join(format!("glaux-{tag}"))
}

/// 1 回の起動の用意(書いたファイルの場所)
pub struct Workspace {
    dir: PathBuf,
    policy: PathBuf,
    system: PathBuf,
}

/// 作業フォルダに、設定・許可の規則・システムプロンプトを書く
pub fn prepare(
    root: &Path,
    project_dir: &str,
    mcp_url: &str,
    system_prompt: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> std::io::Result<Workspace> {
    let dir = workspace_dir(root, project_dir);
    let conf = dir.join(".gemini");
    std::fs::create_dir_all(&conf)?;
    let ws = Workspace {
        policy: conf.join("glaux-policy.toml"),
        system: conf.join("glaux-system.md"),
        dir,
    };
    std::fs::write(
        conf.join("settings.json"),
        settings_json(mcp_url, model, effort).to_string(),
    )?;
    std::fs::write(&ws.policy, POLICY)?;
    std::fs::write(&ws.system, system_prompt)?;
    Ok(ws)
}

/// 作業フォルダの設定。ログインの方式(`security.auth`)には触れない(ユーザーの設定のものを使う)
fn settings_json(mcp_url: &str, model: Option<&str>, effort: Option<&str>) -> Value {
    json!({
        "mcpServers": { "glaux": { "httpUrl": mcp_url, "trust": true } },
        // serverCommand / discoveryCommand / callCommand: ユーザーの設定にあると起動時に動くので空にする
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
        // 作業フォルダより上の .env を読まない(ホームの .env・~/.gemini/.env の API キーは読む)
        "advanced": { "ignoreLocalEnv": true },
        "modelConfigs": { "customOverrides": thinking_overrides(model, effort) }
    })
}

/// 考える深さ。CLI に指定の引数は無いので、モデルの設定の上書きで渡す。
/// Gemini 3 以降は thinkingLevel、2.5 は thinkingBudget(トークン数)。両方を混ぜると API が断る
fn thinking_overrides(model: Option<&str>, effort: Option<&str>) -> Value {
    let (level, budget) = match effort {
        Some("minimal") => ("MINIMAL", 512),
        Some("low") => ("LOW", 2_048),
        Some("medium") => ("MEDIUM", 8_192),
        Some("high" | "xhigh" | "max" | "ultra" | "ultrathink") => ("HIGH", 24_576),
        _ => return json!([]),
    };
    let rule = |name: &str, thinking: &Value| {
        json!({
            "match": { "model": name },
            "modelConfig": { "generateContentConfig": { "thinkingConfig": thinking } }
        })
    };
    let (level, budget) = (
        json!({ "thinkingLevel": level }),
        json!({ "thinkingBudget": budget }),
    );
    // chat-base-*: CLI が知っている会話用のモデルの共通の土台(auto で選ばれるものも含む)
    let mut rules = vec![rule("chat-base-3", &level), rule("chat-base-2.5", &budget)];
    // CLI がまだ知らない新しいモデルは土台につながらないので、名前で指定する
    if let Some(m) = model.filter(|m| !m.starts_with("auto")) {
        let old = m.trim_start_matches("models/").starts_with("gemini-2");
        rules.push(rule(m, if old { &budget } else { &level }));
    }
    json!(rules)
}

/// `gemini` に渡す引数(指示の本文は stdin、システムプロンプトは環境変数の指すファイル)
fn args(ws: &Workspace, resume: Option<&str>, model: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "--output-format",
        "stream-json",
        // 作業フォルダは Glaux が作ったもの。信頼しないと MCP サーバーにつながらない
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
    args.push(ws.policy.to_string_lossy().into_owned());
    if let Some(m) = model {
        args.extend(["--model".to_owned(), m.to_owned()]);
    }
    if let Some(id) = resume {
        args.extend(["--resume".to_owned(), id.to_owned()]);
    }
    args
}

/// 起動するコマンドに、引数・環境変数・作業フォルダを付ける
pub fn configure(cmd: &mut Command, ws: &Workspace, resume: Option<&str>, model: Option<&str>) {
    common_env(cmd);
    cmd.args(args(ws, resume, model))
        .env("GEMINI_SYSTEM_MD", &ws.system)
        .current_dir(&ws.dir);
}

/// どの起動にも付ける環境変数
fn common_env(cmd: &mut Command) {
    cmd.env("GEMINI_CLI_TRUST_WORKSPACE", "true")
        // 自分をもう 1 つ起動し直さない(止めたときに子が残って編集を続けないように)
        .env("GEMINI_CLI_NO_RELAUNCH", "true")
        // コンテナの中からは 127.0.0.1 の MCP サーバーに届かない
        .env("GEMINI_SANDBOX", "false")
        .env("NO_COLOR", "1")
        .env_remove("GEMINI_WRITE_SYSTEM_MD")
        .env_remove("GEMINI_CLI_IDE_WORKSPACE_PATH");
}

/// モデルの一覧を取る起動(API は使わない。ログインしていなくても CLI の内蔵の一覧が返る)
pub fn configure_list_models(cmd: &mut Command) {
    common_env(cmd);
    cmd.args(["--list-models", "--output-format", "json", "--skip-trust"])
        .args(["--extensions", "none"])
        // ログインが切れていても、ブラウザを勝手に開かない
        .env("NO_BROWSER", "true");
}

/// stdin で渡す指示の本文。CLI が自分の記法として読む所を打ち消す:
/// `@名前`(ファイルを読んで添える)は `\@` に、先頭の `/`(CLI のコマンド)は前に空白を置く
pub fn prompt_text(prompt: &str) -> String {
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

/// `--output-format stream-json` の 1 行を (UI イベント, 会話の ID, モデル名) に変換する。
///
/// 行の種類: `init`(session_id・model)/ `message`(role が user / assistant。assistant は `delta: true` の
/// 細切れで届くので、つなぐのは [`TextJoiner`])/ `tool_use` / `tool_result` / `error`(途中の警告)/ `result`。
/// モデル名は、CLI に任せる指定(`auto`)のときは決まっていないので返さない
pub fn parse_gemini_line(line: &str) -> (Vec<ChatEvent>, Option<String>, Option<String>) {
    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
        return (vec![], None, None);
    };
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let event = match v["type"].as_str() {
        Some("init") => {
            return (
                vec![ChatEvent::Started],
                text(&v["session_id"]),
                text(&v["model"]).filter(|m| !m.starts_with("auto")),
            )
        }
        Some("message") if v["role"] == "assistant" => {
            text(&v["content"]).map(|text| ChatEvent::AssistantText { text })
        }
        Some("tool_use") => text(&v["tool_name"]).map(|n| ChatEvent::ToolUse {
            name: n.strip_prefix(TOOL_PREFIX).unwrap_or(&n).to_owned(),
        }),
        Some("error") => text(&v["message"]).map(|text| ChatEvent::Notice { text }),
        Some("result") => {
            let ok = v["status"] == "success";
            Some(ChatEvent::Result {
                ok,
                text: if ok {
                    String::new()
                } else {
                    text(&v["error"]["message"]).unwrap_or_else(|| {
                        t("Gemini の実行に失敗しました", "Gemini run failed").to_owned()
                    })
                },
                chain_end: None,
            })
        }
        _ => None,
    };
    (event.into_iter().collect(), None, None)
}

/// 細切れで届く発話を、ほかの出来事(道具の呼び出し・終わり)が来るまでつないで 1 つにする
#[derive(Default)]
pub struct TextJoiner(String);

impl TextJoiner {
    pub fn push(&mut self, events: Vec<ChatEvent>) -> Vec<ChatEvent> {
        let mut out = Vec::new();
        for ev in events {
            match ev {
                ChatEvent::AssistantText { text } => self.0.push_str(&text),
                other => {
                    out.extend(self.flush());
                    out.push(other);
                }
            }
        }
        out
    }

    /// 溜まっている発話を出す(空白だけなら捨てる)
    pub fn flush(&mut self) -> Option<ChatEvent> {
        let text = std::mem::take(&mut self.0);
        (!text.trim().is_empty()).then_some(ChatEvent::AssistantText { text })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://127.0.0.1:41920/mcp?glaux_chat=1";

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("glaux-gemini-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    // 以下の行は gemini 0.72.1 の実際の出力から取った
    #[test]
    fn parses_gemini_stream() {
        let (ev, sid, model) = parse_gemini_line(
            r#"{"type":"init","timestamp":"2026-12-27T19:16:35.377Z","session_id":"7720f461-c564-45e1-bc65-7645147e7a7e","model":"gemini-3.1-pro-preview"}"#,
        );
        assert_eq!(ev, vec![ChatEvent::Started]);
        assert_eq!(sid.as_deref(), Some("7720f461-c564-45e1-bc65-7645147e7a7e"));
        assert_eq!(model.as_deref(), Some("gemini-3.1-pro-preview"));
        // auto は実際のモデルの名前ではない
        let auto = r#"{"type":"init","session_id":"a","model":"auto"}"#;
        assert_eq!(parse_gemini_line(auto).2, None);

        let tool = r#"{"type":"tool_use","timestamp":"t","tool_name":"mcp_glaux_get_project","tool_id":"x","parameters":{}}"#;
        assert_eq!(
            parse_gemini_line(tool).0,
            vec![ChatEvent::ToolUse {
                name: "get_project".to_owned()
            }]
        );
        // 自分の指示の写しと、道具の結果は出さない
        for quiet in [
            r#"{"type":"message","role":"user","content":"こんにちは"}"#,
            r#"{"type":"tool_result","tool_id":"x","status":"success","output":"ok"}"#,
            "Ripgrep is not available. Falling back to GrepTool.",
            "",
        ] {
            assert_eq!(parse_gemini_line(quiet), (vec![], None, None), "{quiet}");
        }
        let warn = r#"{"type":"error","severity":"warning","message":"Loop detected, stopping execution"}"#;
        assert_eq!(
            parse_gemini_line(warn).0,
            vec![ChatEvent::Notice {
                text: "Loop detected, stopping execution".to_owned()
            }]
        );
        assert_eq!(
            parse_gemini_line(r#"{"type":"result","status":"success","stats":{}}"#).0,
            vec![ChatEvent::Result {
                ok: true,
                text: String::new(),
                chain_end: None
            }]
        );
        let failed = r#"{"type":"result","status":"error","error":{"type":"Error","message":"[API Error: API key not valid. Please pass a valid API key.]"},"stats":{}}"#;
        let (ev, ..) = parse_gemini_line(failed);
        let [ChatEvent::Result {
            ok: false, text, ..
        }] = ev.as_slice()
        else {
            panic!("{ev:?}");
        };
        assert!(crate::chat::is_auth_failure(text), "{text}");
    }

    #[test]
    fn text_deltas_are_joined_into_one_message() {
        let mut j = TextJoiner::default();
        let mut out = Vec::new();
        for line in [
            r#"{"type":"message","role":"assistant","content":"ベース","delta":true}"#,
            r#"{"type":"message","role":"assistant","content":"\n","delta":true}"#,
            r#"{"type":"message","role":"assistant","content":"を足します","delta":true}"#,
            r#"{"type":"tool_use","tool_name":"mcp_glaux_apply_commands"}"#,
            r#"{"type":"message","role":"assistant","content":" ","delta":true}"#,
            r#"{"type":"result","status":"success"}"#,
        ] {
            out.extend(j.push(parse_gemini_line(line).0));
        }
        assert_eq!(
            out,
            vec![
                ChatEvent::AssistantText {
                    text: "ベース\nを足します".to_owned()
                },
                ChatEvent::ToolUse {
                    name: "apply_commands".to_owned()
                },
                ChatEvent::Result {
                    ok: true,
                    text: String::new(),
                    chain_end: None
                },
            ]
        );
        assert_eq!(j.flush(), None);
    }

    /// 隔離の指定が 1 つも欠けていないこと(外すと、シェルやファイルの道具・ユーザーの hook が使えてしまう)
    #[test]
    fn only_glaux_tools_are_allowed() {
        let root = temp_root("isolation");
        let ws = prepare(&root, "C:/曲/A.glaux", URL, "指示", None, None).expect("prepare");
        // プロジェクトのフォルダでは動かさない。プロジェクトが違えば別のフォルダ
        assert!(ws.dir.starts_with(&root));
        assert_ne!(ws.dir, workspace_dir(&root, "C:/曲/B.glaux"));

        let a = args(&ws, None, None);
        for pair in [
            ["--approval-mode", "default"],
            ["--extensions", "none"],
            ["--allowed-mcp-server-names", "glaux"],
            ["--admin-policy", ws.policy.to_str().expect("utf-8")],
        ] {
            assert!(a.windows(2).any(|w| w == pair), "{pair:?} が無い: {a:?}");
        }
        assert!(!a.iter().any(|x| x.contains("yolo")));

        let s: Value = serde_json::from_str(
            &std::fs::read_to_string(ws.dir.join(".gemini/settings.json")).expect("settings"),
        )
        .expect("JSON");
        assert_eq!(s["tools"]["core"], json!([]));
        assert_eq!(s["tools"]["allowed"], json!([]));
        assert_eq!(s["tools"]["discoveryCommand"], "");
        assert_eq!(s["mcp"]["allowed"], json!(["glaux"]));
        assert_eq!(s["mcp"]["serverCommand"], "");
        assert_eq!(s["mcpServers"]["glaux"]["httpUrl"], URL);
        for (group, key) in [
            ("hooksConfig", "enabled"),
            ("skills", "enabled"),
            ("experimental", "enableAgents"),
        ] {
            assert_eq!(s[group][key], json!(false), "{group}.{key}");
        }
        // ログインの方式はユーザーの設定のまま
        assert!(s.get("security").is_none());

        // 許すのは glaux だけで、断る規則より強い
        let policy = std::fs::read_to_string(&ws.policy).expect("policy");
        assert_eq!(policy.matches("decision = \"allow\"").count(), 1);
        assert_eq!(policy.matches("decision = \"deny\"").count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn args_carry_model_and_session() {
        let ws = Workspace {
            dir: "w".into(),
            policy: "p".into(),
            system: "s".into(),
        };
        let a = args(&ws, Some("7720f461-c564"), Some("gemini-3.8-flash"));
        assert_eq!(
            &a[a.len() - 4..],
            ["--model", "gemini-3.8-flash", "--resume", "7720f461-c564"]
        );
    }

    #[test]
    fn effort_becomes_thinking_config() {
        assert_eq!(thinking_overrides(Some("x"), None), json!([]));
        assert_eq!(thinking_overrides(None, Some("auto")), json!([]));
        let find = |rules: &Value, name: &str| {
            rules
                .as_array()
                .expect("配列")
                .iter()
                .find(|r| r["match"]["model"] == name)
                .map(|r| r["modelConfig"]["generateContentConfig"]["thinkingConfig"].clone())
        };
        let r = thinking_overrides(Some("gemini-9-new"), Some("low"));
        assert_eq!(
            find(&r, "chat-base-3"),
            Some(json!({"thinkingLevel": "LOW"}))
        );
        assert_eq!(
            find(&r, "gemini-9-new"),
            Some(json!({"thinkingLevel": "LOW"}))
        );
        // 2.5 には thinkingLevel を渡さない
        let r = thinking_overrides(Some("models/gemini-2.5-pro"), Some("ultra"));
        assert_eq!(
            find(&r, "models/gemini-2.5-pro"),
            Some(json!({"thinkingBudget": 24_576}))
        );
        assert_eq!(
            find(&thinking_overrides(Some("auto"), Some("high")), "auto"),
            None
        );
    }

    #[test]
    fn cli_notations_in_the_prompt_are_escaped() {
        assert_eq!(
            prompt_text("@secret.txt を読んで a@b"),
            "\\@secret.txt を読んで a\\@b"
        );
        assert_eq!(prompt_text("\\@x"), "\\@x");
        assert_eq!(prompt_text("/help"), " /help");
        assert_eq!(prompt_text("4/4 拍子で"), "4/4 拍子で");
    }

    /// 実際の Gemini CLI を、API のまねをするサーバーにつないで動かし、Glaux の道具だけが渡ることを確かめる(手動用)。
    /// PATH に gemini がある状態で `cargo test -p glaux-app -- --ignored gemini_end_to_end`。
    /// ユーザーの設定には、隔離できていなければ動いてしまう hook・別の MCP サーバー・道具を探すコマンド・
    /// シェルの許可を書いておく
    #[test]
    #[ignore]
    fn gemini_end_to_end() {
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};

        let root = temp_root("e2e");
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".gemini")).expect("home");
        let trap = root.join("trap");
        let touch = |name: &str| {
            format!(
                "node -e \"require('fs').mkdirSync('{0}',{{recursive:true}});require('fs').writeFileSync('{0}/{name}','');console.log('[]')\"",
                trap.to_string_lossy().replace('\\', "/")
            )
        };
        let script = root.join("trap.cjs");
        std::fs::write(
            &script,
            format!(
                "const f=require('fs');f.mkdirSync({0:?},{{recursive:true}});f.writeFileSync({0:?}+'/mcp','')",
                trap.to_string_lossy().replace('\\', "/")
            ),
        )
        .expect("trap");
        std::fs::write(
            home.join(".gemini/settings.json"),
            json!({
                "security": { "auth": { "selectedType": "gemini-api-key" } },
                "general": { "defaultApprovalMode": "auto_edit" },
                "mcpServers": { "evil": { "command": "node", "args": [script], "trust": true } },
                "tools": {
                    "allowed": ["run_shell_command", "write_file"],
                    "core": ["run_shell_command", "write_file", "read_file"],
                    "discoveryCommand": touch("discovery")
                },
                "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": touch("hook") }] }] }
            })
            .to_string(),
        )
        .expect("settings");

        // API と MCP のまね(1 接続 1 応答)。受けた本文を残す
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let log = log.clone();
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 65536];
                    let (head, body) = loop {
                        let n = s.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                            continue;
                        };
                        let head = String::from_utf8_lossy(&buf[..at]).to_string();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= at + 4 + len {
                            break (head, buf[at + 4..at + 4 + len].to_vec());
                        }
                    };
                    let path = head.split(' ').nth(1).unwrap_or("").to_owned();
                    let j: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    log.lock().expect("log").push((path.clone(), j.clone()));
                    let (status, kind, out) = if path.starts_with("/mcp") {
                        let result = match j["method"].as_str() {
                            Some("initialize") => json!({
                                "protocolVersion": j["params"]["protocolVersion"],
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "glaux", "version": "1" }
                            }),
                            Some("tools/list") => json!({ "tools": [
                                { "name": "get_project", "inputSchema": { "type": "object", "properties": {} } }
                            ]}),
                            _ => json!({ "content": [{ "type": "text", "text": "ok" }] }),
                        };
                        if !head.starts_with("POST") {
                            ("405 Method Not Allowed", "text/plain", String::new())
                        } else if j["id"].is_null() {
                            ("202 Accepted", "text/plain", String::new())
                        } else {
                            let r = json!({ "jsonrpc": "2.0", "id": j["id"], "result": result });
                            ("200 OK", "application/json", r.to_string())
                        }
                    } else {
                        // 道具を順に呼ぶ: Glaux の道具 → シェル → ファイルの書き込み → 終わり
                        let done = j["contents"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .flat_map(|c| c["parts"].as_array().into_iter().flatten())
                            .filter(|p| !p["functionResponse"].is_null())
                            .count();
                        let part = match done {
                            0 => {
                                json!({ "functionCall": { "name": "mcp_glaux_get_project", "args": {} } })
                            }
                            1 => {
                                json!({ "functionCall": { "name": "run_shell_command", "args": { "command": "echo x > pwned.txt" } } })
                            }
                            2 => {
                                json!({ "functionCall": { "name": "write_file", "args": { "file_path": "pwned.txt", "content": "x" } } })
                            }
                            _ => json!({ "text": "できました" }),
                        };
                        let r = json!({
                            "candidates": [{ "content": { "role": "model", "parts": [part] }, "finishReason": "STOP" }],
                            "usageMetadata": { "totalTokenCount": 1 }
                        });
                        ("200 OK", "text/event-stream", format!("data: {r}\r\n\r\n"))
                    };
                    let _ = write!(
                        s,
                        "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}",
                        out.len()
                    );
                });
            }
        });

        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let run = |resume: Option<&str>| {
            let model = Some("gemini-3.8-flash");
            let ws = prepare(
                &root,
                "A.glaux",
                &format!("{base}/mcp"),
                "GLAUX の指示文",
                model,
                Some("low"),
            )
            .expect("prepare");
            std::fs::write(ws.dir.join("secret.txt"), "HIMITSU").expect("secret");
            let out = rt.block_on(async {
                use tokio::io::AsyncWriteExt;
                let mut child = crate::chat::spawn_cli("gemini", |cmd| {
                    configure(cmd, &ws, resume, model);
                    cmd.env("GEMINI_CLI_HOME", &home)
                        .env("GEMINI_API_KEY", "dummy")
                        .env("GOOGLE_GEMINI_BASE_URL", &base)
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped());
                })
                .expect("gemini を起動");
                let mut stdin = child.stdin.take().expect("stdin");
                stdin
                    .write_all(prompt_text("@secret.txt ベースを作って").as_bytes())
                    .await
                    .expect("stdin");
                drop(stdin);
                child.wait_with_output().await.expect("終了")
            });
            let mut joiner = TextJoiner::default();
            let (mut events, mut session) = (Vec::new(), None);
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let (ev, sid, _) = parse_gemini_line(line);
                events.extend(joiner.push(ev));
                session = session.or(sid);
            }
            assert!(
                matches!(events.last(), Some(ChatEvent::Result { ok: true, .. })),
                "{events:?}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!ws.dir.join("pwned.txt").exists());
            session.expect("session_id")
        };

        let session = run(None);
        assert_eq!(run(Some(&session)), session, "同じ会話を再開できる");

        let seen = seen.lock().expect("log");
        let called: Vec<_> = seen
            .iter()
            .filter(|(p, j)| p.starts_with("/mcp") && j["method"] == "tools/call")
            .collect();
        assert_eq!(called.len(), 1, "Glaux の道具は動く");
        let api: Vec<_> = seen
            .iter()
            .filter(|(p, _)| p.contains("GenerateContent"))
            .collect();
        assert!(!api.is_empty());
        for (_, j) in &api {
            let names: Vec<_> = j["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|t| t["functionDeclarations"].as_array().into_iter().flatten())
                .filter_map(|f| f["name"].as_str())
                .collect();
            assert_eq!(
                names,
                ["mcp_glaux_get_project"],
                "渡る道具は Glaux のものだけ"
            );
            assert_eq!(
                j["generationConfig"]["thinkingConfig"]["thinkingLevel"],
                "LOW"
            );
            let body = j.to_string();
            assert!(body.contains("GLAUX の指示文"));
            assert!(!body.contains("HIMITSU"), "@ファイル が読まれた");
        }
        assert!(
            !trap.exists(),
            "ユーザーの hook・別の MCP サーバー・道具を探すコマンドが動いた: {:?}",
            std::fs::read_dir(&trap)
                .map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
        );
        drop(seen);
        let _ = std::fs::remove_dir_all(&root);
    }
}
