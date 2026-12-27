//! アプリ内チャット: UI からの指示をヘッドレスの AI(`claude`・`codex`・`gemini`)に渡す。
//!
//! 相手は [`Provider`] で切り替える。Claude(Claude Code)の場合の仕組み:
//! - 送信ごとに `claude -p <指示> --output-format stream-json` を起動する。
//!   認証はホストの Claude Code ログインをそのまま使う(API キー不要)。
//! - その Claude には `--mcp-config` でこのアプリ自身の HTTP MCP サーバーだけを渡し
//!   (`--strict-mcp-config`)、glaux ツールを `--allowedTools mcp__glaux` で自動許可する。
//!   編集は従来どおり MCP → Session アクター経由なので、タイムライン反映・
//!   AI インジケータ・履歴ハイライトはそのまま機能する。
//! - 会話の継続は `--resume <session_id>`。stream-json の init イベントから
//!   session_id を拾って保持する。
//! - stdout の NDJSON を [`parse_line`] で UI 向けイベントに変換し、Tauri イベント
//!   `chat-event` として送る。
//!
//! GPT(Codex CLI)の場合は `codex exec --json` を起動し、同じアプリ内 MCP サーバーを
//! `-c mcp_servers.glaux.url=...` で渡す([`codex_args`])。会話の継続は `codex exec resume <thread_id>`、
//! 出力の JSONL は [`parse_codex_line`] で同じ UI イベントに変換する。認証はホストの Codex のログインを使う。
//!
//! Gemini(Gemini CLI)の場合は `gemini --output-format stream-json` を Glaux 専用の作業フォルダで起動する
//! (引数・隔離・出力の解釈は [`crate::gemini`])。モデルの一覧を CLI に尋ねるのは [`crate::cli_models`]。

use crate::gemini::parse_gemini_line;
use glaux_core::i18n::t;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::Emitter;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

/// UI(チャットパネル)に流すイベント。
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatEvent {
    /// セッション開始(claude プロセスの初期化完了)
    Started,
    /// アシスタントの発話テキスト(メッセージ単位で届く)
    AssistantText { text: String },
    /// ツール呼び出し(名前は `mcp__glaux__` プレフィックスを剥がしたもの)
    ToolUse { name: String },
    /// ターン完了。`text` は最終応答の全文。`chain_end` は Claude の会話のこのターンの最後のメッセージの ID
    /// (送った指示を直して送り直すとき、一つ前のターンの終わりから会話を再開するのに使う。Codex には無い)
    Result {
        ok: bool,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        chain_end: Option<String>,
    },
    /// 補足情報(会話のフォールバックなど。エラーほど深刻ではない)
    Notice { text: String },
    /// 起動失敗・異常終了など
    Error { message: String },
    /// CLI のログインが切れた・していない(認証の失敗)。画面は「ログインし直す」「もう一度送る」を出す。
    /// `command` は別のウィンドウで動かすログインの命令
    LoginNeeded { provider: String, command: String },
    /// 次の指示を受け付けられるようになった(CLI のプロセスが終わり、実行中の印を下ろした後に 1 回)。
    /// `Result` は CLI が終わる前に届くので、画面は送信待ちの次の指示をこれを受けてから送る
    Idle,
}

/// チャットの相手(起動する CLI)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provider {
    /// Claude Code(`claude`)
    #[default]
    Claude,
    /// OpenAI の Codex CLI(`codex`)。GPT のモデルで動く
    Codex,
    /// Google の Gemini CLI(`gemini`)
    Gemini,
}

impl Provider {
    /// UI から届く名前を解釈する(未指定は Claude)。
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.unwrap_or("") {
            "" | "claude" => Ok(Provider::Claude),
            "codex" => Ok(Provider::Codex),
            "gemini" => Ok(Provider::Gemini),
            other => Err(glaux_core::tr!(
                "チャットの相手が不正です: {other}",
                "Invalid chat provider: {other}"
            )),
        }
    }

    /// 画面に出す名前
    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Codex => "GPT",
            Provider::Gemini => "Gemini",
        }
    }

    /// UI と同じ名前("claude" / "codex" / "gemini")。起動する命令の名前でもある
    pub fn id(self) -> &'static str {
        self.command_name()
    }

    /// ログインし直す命令(別のウィンドウで動かす)
    pub fn login_command(self) -> &'static str {
        match self {
            Provider::Claude => "claude auth login",
            Provider::Codex => "codex login",
            // ログインだけの命令は無い。起動した画面の /auth で方法を選ぶ
            Provider::Gemini => "gemini",
        }
    }

    fn command_name(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Gemini => "gemini",
        }
    }

    /// 1 行を UI イベントに変換する。会話(セッション)の ID と、動いているモデルの名前を拾ったら返す
    /// (Codex は出力にモデルの名前が無い)。
    pub fn parse_line(self, line: &str) -> (Vec<ChatEvent>, Option<String>, Option<String>) {
        match self {
            Provider::Claude => {
                let (events, session) = parse_line(line);
                (events, session, init_model(line))
            }
            Provider::Codex => {
                let (events, session) = parse_codex_line(line);
                (events, session, None)
            }
            Provider::Gemini => parse_gemini_line(line),
        }
    }

    /// CLI を起動できなかったときに出す文(入っていなければ入れ方)
    pub fn spawn_error(self, e: &std::io::Error) -> String {
        let command = self.command_name();
        if e.kind() != std::io::ErrorKind::NotFound {
            return glaux_core::tr!(
                "{command} を起動できません: {e}",
                "Can't start {command}: {e}"
            );
        }
        match self {
            Provider::Claude => t(
                "claude コマンドが見つかりません。Claude Code をインストールして PATH を通してください",
                "claude command not found. Install Claude Code and add it to PATH",
            ),
            Provider::Codex => t(
                "codex コマンドが見つかりません。Codex CLI をインストールしてください(npm i -g @openai/codex の後、codex login でログイン)",
                "codex command not found. Install Codex CLI (npm i -g @openai/codex, then log in with codex login)",
            ),
            Provider::Gemini => t(
                "gemini コマンドが見つかりません。Gemini CLI をインストールしてください(npm i -g @google/gemini-cli の後、gemini を起動してログイン)",
                "gemini command not found. Install Gemini CLI (npm i -g @google/gemini-cli, then run gemini and sign in)",
            ),
        }
        .to_owned()
    }

    /// 画面で選んだ考える深さを、この CLI が受け付ける値にする(知らない値を渡すと、無視されるか断られる)。
    /// `auto` は CLI に任せる = 指定しない
    fn effort_value(self, effort: &str) -> Option<&str> {
        match (self, effort) {
            (_, "auto") => None,
            // Claude Code(2.1.340)は low〜max
            (Provider::Claude, "minimal") => Some("low"),
            (Provider::Claude, "ultra" | "ultrathink") => Some("max"),
            // Codex(0.157.0)の一番深い段階は ultra
            (Provider::Codex, "ultrathink") => Some("ultra"),
            (_, e) => Some(e),
        }
    }
}

/// 保存する会話 ID の書式。Claude は ID のみ(以前からの形式)、ほかは `codex:<ID>`・`gemini:<ID>`。
fn encode_session(provider: Provider, id: &str) -> String {
    match provider {
        Provider::Claude => id.to_owned(),
        Provider::Codex | Provider::Gemini => format!("{}:{id}", provider.id()),
    }
}

/// 保存した会話 ID を読む。ID の形でないものは捨てる(プロジェクトのフォルダにあるファイルなので、
/// もらった曲に別のオプション(`--…`)が書かれていても CLI に渡さない)
fn decode_session(raw: &str) -> Option<(Provider, String)> {
    let (provider, id) = [Provider::Codex, Provider::Gemini]
        .into_iter()
        .find_map(|p| Some((p, raw.strip_prefix(p.id())?.strip_prefix(':')?)))
        .unwrap_or((Provider::Claude, raw));
    let ok = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    ok.then(|| (provider, id.to_owned()))
}

/// stream-json の 1 行を UI イベントに変換する。session_id を拾ったら返す。
pub fn parse_line(line: &str) -> (Vec<ChatEvent>, Option<String>) {
    let v: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(_) => return (vec![], None),
    };
    let session_id = v["session_id"].as_str().map(str::to_owned);

    let events = match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => vec![ChatEvent::Started],
        Some("assistant") => {
            let mut out = Vec::new();
            if let Some(blocks) = v["message"]["content"].as_array() {
                for block in blocks {
                    match block["type"].as_str() {
                        Some("text") => {
                            if let Some(t) = block["text"].as_str() {
                                if !t.trim().is_empty() {
                                    out.push(ChatEvent::AssistantText { text: t.to_owned() });
                                }
                            }
                        }
                        Some("tool_use") => {
                            if let Some(name) = block["name"].as_str() {
                                let name = name.strip_prefix("mcp__glaux__").unwrap_or(name);
                                out.push(ChatEvent::ToolUse {
                                    name: name.to_owned(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            out
        }
        Some("result") => {
            let ok = !v["is_error"].as_bool().unwrap_or(false)
                && v["subtype"].as_str() == Some("success");
            let text = v["result"].as_str().unwrap_or_default().to_owned();
            vec![ChatEvent::Result {
                ok,
                text,
                chain_end: None,
            }]
        }
        _ => vec![],
    };
    (events, session_id)
}

/// 認証の失敗(ログインが切れた・していない)を表す文言か。
/// Claude Code: 「Failed to authenticate: OAuth session expired and could not be refreshed」・「Not logged in」・
/// 「Invalid API key」など。Codex: 「401 Unauthorized」など。Gemini: 「API key not valid」・
/// 「Please set an Auth method in your …」・「Manual authorization is required …」など
pub fn is_auth_failure(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "failed to authenticate",
        "oauth session",
        "not logged in",
        "please run /login",
        "invalid api key",
        "authentication_failed",
        "401 unauthorized",
        "api key not valid",
        "unauthenticated",
        "set an auth method",
        "manual authorization is required",
        "authentication consent could not be obtained",
        "must specify the gemini_api_key",
    ]
    .iter()
    .any(|k| t.contains(k))
}

/// stream-json の 1 行が、認証の失敗による再試行(`system` / `api_retry` の error が authentication_failed)か
pub fn is_auth_retry(line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
        return false;
    };
    v["type"] == "system"
        && v["subtype"] == "api_retry"
        && v["error"].as_str().is_some_and(is_auth_failure)
}

/// ログインの命令を、別のウィンドウ(端末)で動かす。ログインはブラウザで行い、Glaux は資格情報を扱わない
pub fn open_login(provider: Provider) -> Result<(), String> {
    let command = provider.login_command();
    // Gemini はふつうの対話の画面が開く(ファイルも触れる)ので、空のフォルダで動かす
    let dir = match provider {
        Provider::Gemini => {
            let dir = crate::gemini::root_dir();
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            dir
        }
        Provider::Claude | Provider::Codex => std::path::PathBuf::from("."),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // cmd /c start "題" cmd /c "call <命令> || pause": 新しいコンソールで動かす。ログインできたら閉じ、
        // できなかったら(終了コードが 0 でない)エラーが読めるよう、キーを押すまで開いたままにする。
        // npm 版の claude は .cmd なので call で呼ぶ(終わった後に || の続きへ戻るため)。
        // 外側の cmd は窓を出さない(CREATE_NO_WINDOW)
        std::process::Command::new("cmd")
            .raw_arg(format!(
                "/c start \"Glaux - {command}\" cmd /c \"call {command} || pause\""
            ))
            .current_dir(&dir)
            .creation_flags(0x0800_0000)
            .spawn()
            .map(|_| ())
            .map_err(|e| {
                glaux_core::tr!(
                    "ログインのウィンドウを開けません: {e}",
                    "Can't open the login window: {e}"
                )
            })
    }
    #[cfg(not(windows))]
    {
        // 端末で動かす。ログインできたら閉じ、できなかったら Enter を押すまで開いたままにする
        let script = format!(
            "{command} || {{ echo; read -r -p 'Enter で閉じます / Press Enter to close' _; }}"
        );
        let terminals: [(&str, &[&str]); 4] = [
            ("x-terminal-emulator", &["-e"]),
            ("gnome-terminal", &["--"]),
            ("konsole", &["-e"]),
            ("xterm", &["-e"]),
        ];
        for (term, pre) in terminals {
            let ok = std::process::Command::new(term)
                .args(pre)
                .args(["bash", "-c", &script])
                .current_dir(&dir)
                .spawn()
                .is_ok();
            if ok {
                return Ok(());
            }
        }
        Err(glaux_core::tr!(
            "端末を開けませんでした。端末で `{command}` を実行してください",
            "Couldn't open a terminal. Run `{command}` in a terminal"
        ))
    }
}

/// stream-json の会話の行(user / assistant)の uuid。会話を途中から再開する目印
pub fn chain_uuid(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    matches!(v["type"].as_str(), Some("user" | "assistant"))
        .then(|| v["uuid"].as_str().map(str::to_owned))
        .flatten()
}

/// `codex exec --json` の 1 行(JSONL)を UI イベントに変換する。thread_id を拾ったら返す。
///
/// 主な行: `thread.started` / `turn.started` / `item.started`・`item.completed`(item.type が
/// `agent_message` / `mcp_tool_call` / `command_execution` / `error` など)/ `turn.completed` /
/// `turn.failed` / `error`(再接続中などの途中経過。致命的なら続けて turn.failed が来る)。
pub fn parse_codex_line(line: &str) -> (Vec<ChatEvent>, Option<String>) {
    let v: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(_) => return (vec![], None),
    };
    let item = &v["item"];
    match v["type"].as_str() {
        Some("thread.started") => (
            vec![ChatEvent::Started],
            v["thread_id"].as_str().map(str::to_owned),
        ),
        Some("item.started") => {
            let name = match item["type"].as_str() {
                Some("mcp_tool_call") => item["tool"].as_str(),
                Some("command_execution") => Some("command_execution"),
                Some("web_search") => Some("web_search"),
                _ => None,
            };
            let events = name
                .map(|n| ChatEvent::ToolUse { name: n.to_owned() })
                .into_iter()
                .collect();
            (events, None)
        }
        Some("item.completed") => {
            let events = match item["type"].as_str() {
                Some("agent_message") => item["text"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| ChatEvent::AssistantText { text: t.to_owned() }),
                // 設定の警告など。古い Codex が知らない設定を無視した旨は出さない
                Some("error") => item["message"]
                    .as_str()
                    .filter(|m| !m.contains("unrecognized configuration"))
                    .map(|m| ChatEvent::Notice { text: m.to_owned() }),
                _ => None,
            };
            (events.into_iter().collect(), None)
        }
        Some("turn.completed") => (
            vec![ChatEvent::Result {
                ok: true,
                text: String::new(),
                chain_end: None,
            }],
            None,
        ),
        Some("turn.failed") => (
            vec![ChatEvent::Result {
                ok: false,
                text: v["error"]["message"]
                    .as_str()
                    .unwrap_or(t("GPT の実行に失敗しました", "GPT run failed"))
                    .to_owned(),
                chain_end: None,
            }],
            None,
        ),
        Some("error") => (
            v["message"]
                .as_str()
                .map(|m| ChatEvent::Notice { text: m.to_owned() })
                .into_iter()
                .collect(),
            None,
        ),
        _ => (vec![], None),
    }
}

/// TOML の基本文字列にする(`-c key=value` の値)。JSON の文字列のエスケープは TOML でもそのまま通る。
fn toml_string(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

/// `codex exec` に渡す引数(指示本文は stdin で `-` として渡す)。
///
/// - `--ignore-user-config`: ユーザーの config.toml(ほかの MCP サーバー・承認設定など)を読まない。
///   Claude の `--strict-mcp-config` に相当。認証(ログイン)は読む
/// - ファイルの読み書きやコマンド実行はさせない(読み取り専用のサンドボックス + シェル系の機能を切る)。
///   Glaux のツールだけを承認なしで呼べるようにする(`approval_policy = "never"` だと既定では MCP も拒否される)
/// - システムプロンプトは `developer_instructions`(開発者の指示)として渡す
pub fn codex_args(
    mcp_url: &str,
    resume: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    prompt: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["exec".into()];
    if resume.is_some() {
        args.push("resume".into());
    }
    for a in ["--json", "--skip-git-repo-check", "--ignore-user-config"] {
        args.push(a.into());
    }
    let configs = [
        "sandbox_mode=\"read-only\"".to_owned(),
        "approval_policy=\"never\"".to_owned(),
        "web_search=\"disabled\"".to_owned(),
        "features.shell_tool=false".to_owned(),
        "features.unified_exec=false".to_owned(),
        format!("mcp_servers.glaux.url={}", toml_string(mcp_url)),
        "mcp_servers.glaux.default_tools_approval_mode=\"approve\"".to_owned(),
        format!("developer_instructions={}", toml_string(prompt)),
    ];
    // 考える深さ(model_reasoning_effort。値は valid_effort で確かめ済み)
    let effort = effort.map(|e| format!("model_reasoning_effort={}", toml_string(e)));
    for c in configs.into_iter().chain(effort) {
        args.push("-c".into());
        args.push(c);
    }
    if let Some(m) = model {
        args.push("-m".into());
        args.push(m.to_owned());
    }
    if let Some(id) = resume {
        args.push(id.to_owned());
    }
    args.push("-".into());
    args
}

/// チャットの実行状態。`AppState` が保持する。
pub struct ChatManager {
    mcp_url: String,
    /// 現在のプロジェクトフォルダ(プロジェクト切り替えで変わる)
    project_dir: Mutex<String>,
    /// 続けている会話(相手と ID)。相手を切り替えたら新しい会話にする
    session: Mutex<Option<(Provider, String)>>,
    /// 次のターンの相手
    provider: Mutex<Provider>,
    /// チャットの AI に最後に見せた履歴エントリ ID。
    /// これ以降の人間の編集を次のターンでコンテキストとして注入する
    last_seen_entry: Mutex<Option<String>>,
    child: Mutex<Option<Child>>,
    running: AtomicBool,
    /// 使うモデル(`claude --model` / `codex -m` / `gemini --model` に渡す)。None なら各 CLI の既定
    model: Mutex<Option<String>>,
    /// 考える深さ(`claude --effort` / Codex の `model_reasoning_effort` / Gemini の thinkingConfig)。
    /// None なら各 CLI の既定
    effort: Mutex<Option<String>>,
    /// AI の返答の言語
    lang: Mutex<ReplyLang>,
    /// 次のターンを、会話のこのメッセージ(一つ前のターンの終わり)から再開する(送った指示を直して送り直す)
    rewind_at: Mutex<Option<String>>,
    /// 今動いている AI のモデル名(MCP サーバーと共有し、履歴の作者名に使う)。
    /// Claude・Gemini は init イベントの model(Claude は既定のモデルでも実際の名前が分かる)、Codex は選んだモデル
    pub chat_model: glaux_mcp::server::ChatModel,
}

/// stream-json の init イベントからモデル名を取り出す
fn init_model(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    (v["type"] == "system" && v["subtype"] == "init")
        .then(|| v["model"].as_str().map(str::to_owned))
        .flatten()
}

/// 考える深さとして受け付ける値か。CLI ごとに違うので、渡す前に [`Provider::effort_value`] で合わせる
/// (モデルが受け付けない値は画面で出さない)
pub fn valid_effort(e: &str) -> bool {
    matches!(
        e,
        "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra" | "ultrathink" | "auto"
    )
}

/// `--model` に渡してよい値か。英数字で始まり、英数字と . _ - [ ] / : だけ、128 文字まで
/// (別のオプションの注入と、cmd.exe・シェルが特別に扱う文字を防ぐ)。画面の `validModelName` と同じ規則
pub fn valid_model_name(m: &str) -> bool {
    m.len() <= 128
        && m.starts_with(|c: char| c.is_ascii_alphanumeric())
        && m.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '[' | ']' | '/' | ':')
        })
}

/// チャット固有の指示(役割・人間との並行編集・返答の書き方)。進め方と道具は glaux-mcp の
/// [`glaux_mcp::guide::CORE`](MCP サーバーの instructions と同じ)を続け、音作りなどの定石は
/// AI が `get_guide` で必要なときに読む。以前はここに約 6,100 字の定石を全部書いていた
const CHAT_PROMPT: &str = "あなたは DAW『Glaux』に組み込まれた作曲アシスタントです。\
    プロジェクトの閲覧・編集は必ず glaux の MCP ツールで行い、project.json などのファイルを直接読み書きしないでください\
    (スクリプトやファイルは作らない)。\
    このプロジェクトは人間(ユーザー)も UI から並行して編集します。会話の記憶は古くなっている可能性があるので、\
    各応答の project_version と get_changes を信頼してください。\
    指示には【対象クリップ】【対象範囲の指定】【音作り中のトラック】などの補足が付くことがあります。\
    直す範囲はその対象に限り、確かめる範囲(前後の小節・同じ小節のほかのパート・繰り返しの所)は広く取ってください。\
    会話の前の方の指示(「〜はまだしない」「〜は使わない」など)とぶつかるときは、今の指示を優先してください。\
    決め手(ジャンル・雰囲気・長さ・編成など)が読み取れない新しい曲・大きな作り変えは、作る前に ask_user で尋ねてターンを終える。\
    【おまかせ】が付いた指示では尋ねず、決め手を選んで最後まで作る。";

/// 返答の言語ごとの指示(チャットの指示文の最後に付ける)
const REPLY_JA: &str = "返答は簡潔な日本語で、行った編集の要点だけ述べてください。途中の経過の一言も日本語で書き、英語に切り替えないでください。";
const REPLY_EN: &str = "Reply to the user in concise English, stating only the key points of your edits. Write everything the user sees in \
    English: short progress notes, final reports, ask_user questions and options, and names you create (sections, tracks, clips, plans). \
    Tool results are in Japanese; translate what you report.";

/// AI の返答の言語(設定 → AI)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReplyLang {
    #[default]
    Ja,
    En,
}

impl ReplyLang {
    /// UI から届く名前を解釈する(未指定・不明は日本語)
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("en") => ReplyLang::En,
            _ => ReplyLang::Ja,
        }
    }
}

/// システムプロンプト(チャット固有の指示 + 返答の言語 + 共通の進め方)
fn system_prompt(lang: ReplyLang) -> &'static str {
    static JA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static EN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let (cell, reply) = match lang {
        ReplyLang::Ja => (&JA, REPLY_JA),
        ReplyLang::En => (&EN, REPLY_EN),
    };
    cell.get_or_init(|| format!("{CHAT_PROMPT}{reply}\n\n{}", glaux_mcp::guide::CORE))
}

/// 毎ターン渡すシステムプロンプト: 固定の部分に、人が設定で書いた「いつも守らせる指示」を付ける
/// (ファイルをターンごとに読むので、書き直すと次の指示から効く)
fn chat_prompt(lang: ReplyLang) -> String {
    let base = system_prompt(lang);
    match glaux_mcp::guide::standing() {
        Some(t) => format!("{base}{}", glaux_mcp::guide::standing_block(&t)),
        None => base.to_owned(),
    }
}

impl ChatManager {
    /// 次のターンの相手を設定する。
    pub fn set_provider(&self, provider: Provider) {
        *self.provider.lock().expect("provider lock") = provider;
    }

    fn provider(&self) -> Provider {
        *self.provider.lock().expect("provider lock")
    }

    /// 次のターンから使うモデルを設定する(None / 空文字で既定)。
    pub fn set_model(&self, model: Option<String>) -> Result<(), String> {
        let model = model
            .filter(|m| !m.trim().is_empty())
            .map(|m| m.trim().to_owned());
        if let Some(m) = &model {
            if !valid_model_name(m) {
                return Err(glaux_core::tr!(
                    "モデル名が不正です: {m}",
                    "Invalid model name: {m}"
                ));
            }
        }
        *self.model.lock().expect("model lock") = model;
        Ok(())
    }

    /// 送った指示を直して送り直す: 次のターンを、会話のメッセージ `at`(一つ前のターンの終わり)から再開する。
    /// `at` が無い(最初の指示・Codex・記録の無い古い会話)なら新しい会話にする
    pub fn rewind(&self, at: Option<String>) {
        let at = at.filter(|_| self.provider() == Provider::Claude && self.has_session());
        if at.is_none() {
            self.reset();
        }
        *self.rewind_at.lock().expect("rewind lock") = at;
    }

    /// 次のターンから使う返答の言語を設定する。
    pub fn set_language(&self, lang: ReplyLang) {
        *self.lang.lock().expect("lang lock") = lang;
    }

    fn lang(&self) -> ReplyLang {
        *self.lang.lock().expect("lang lock")
    }

    /// 次のターンから使う考える深さを設定する(None / 空文字で既定)。
    pub fn set_effort(&self, effort: Option<String>) -> Result<(), String> {
        let effort = effort
            .filter(|e| !e.trim().is_empty())
            .map(|e| e.trim().to_owned());
        if let Some(e) = &effort {
            if !valid_effort(e) {
                return Err(glaux_core::tr!(
                    "effort が不正です: {e}",
                    "Invalid effort: {e}"
                ));
            }
        }
        *self.effort.lock().expect("effort lock") = effort;
        Ok(())
    }

    pub fn new(mcp_url: String, project_dir: String) -> Self {
        // 前回のセッション ID があれば読み込み、アプリ再起動をまたいで会話を継続する
        let session = read_cache(&session_file(&project_dir)).and_then(|s| decode_session(&s));
        if session.is_some() {
            tracing::info!("前回のチャットセッションを再開します");
        }
        let last_seen_entry = read_cache(&last_seen_file(&project_dir));
        ChatManager {
            mcp_url,
            project_dir: Mutex::new(project_dir),
            session: Mutex::new(session),
            provider: Mutex::new(Provider::default()),
            last_seen_entry: Mutex::new(last_seen_entry),
            child: Mutex::new(None),
            running: AtomicBool::new(false),
            model: Mutex::new(None),
            effort: Mutex::new(None),
            lang: Mutex::new(ReplyLang::default()),
            rewind_at: Mutex::new(None),
            chat_model: Default::default(),
        }
    }

    /// AI に渡す MCP の接続先(チャットからの接続だと分かる印を付ける)
    fn chat_mcp_url(&self) -> String {
        format!("{}?{}", self.mcp_url, glaux_mcp::server::CHAT_QUERY)
    }

    fn set_chat_model(&self, model: Option<String>) {
        if let Ok(mut m) = self.chat_model.write() {
            *m = model;
        }
    }

    fn project_dir(&self) -> String {
        self.project_dir.lock().expect("project_dir lock").clone()
    }

    /// プロジェクト切り替え。実行中の指示は中断し、新プロジェクトの
    /// 会話キャッシュ(セッション ID / last_seen)を読み込み直す。
    pub fn switch_project(&self, dir: String) {
        self.cancel();
        let session = read_cache(&session_file(&dir)).and_then(|s| decode_session(&s));
        let last_seen = read_cache(&last_seen_file(&dir));
        *self.project_dir.lock().expect("project_dir lock") = dir;
        *self.session.lock().expect("session lock") = session;
        *self.last_seen_entry.lock().expect("last_seen lock") = last_seen;
    }

    pub fn last_seen_entry(&self) -> Option<String> {
        self.last_seen_entry.lock().expect("last_seen lock").clone()
    }

    /// AI に見せた最新の履歴エントリ ID を記録・永続化する。
    pub fn set_last_seen_entry(&self, id: Option<String>) {
        *self.last_seen_entry.lock().expect("last_seen lock") = id.clone();
        write_cache(&last_seen_file(&self.project_dir()), id.as_deref());
    }

    /// 画面の会話ログ(`cache/chat-log.json`)と、それを読んだプロジェクトのフォルダ。
    /// ログの中身は画面が決める JSON(こちらは中身を見ずにそのまま読み書きする)
    pub fn load_log(&self) -> (String, Option<String>) {
        let dir = self.project_dir();
        let log = read_cache(&log_file(&dir));
        (dir, log)
    }

    /// 会話ログを保存する。`dir` が今のプロジェクトと違えば(保存の途中で切り替わった)書かない
    pub fn save_log(&self, dir: &str, log: &str) -> bool {
        if self.project_dir() != dir {
            return false;
        }
        write_cache(&log_file(dir), Some(log));
        true
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    fn has_session(&self) -> bool {
        self.session.lock().expect("session lock").is_some()
    }

    /// 続けている会話の相手(会話が無ければ None)
    fn session_provider(&self) -> Option<Provider> {
        self.session
            .lock()
            .expect("session lock")
            .as_ref()
            .map(|(p, _)| *p)
    }

    /// 今の相手との会話の ID(相手が違えば None = 新しい会話)
    fn resume_id(&self) -> Option<String> {
        let provider = self.provider();
        self.session
            .lock()
            .expect("session lock")
            .as_ref()
            .filter(|(p, _)| *p == provider)
            .map(|(_, id)| id.clone())
    }

    /// 会話の ID を更新し、`cache/chat-session.txt` に永続化する。
    fn set_session_id(&self, provider: Provider, sid: String) {
        let mut guard = self.session.lock().expect("session lock");
        if guard.as_ref() == Some(&(provider, sid.clone())) {
            return;
        }
        *guard = Some((provider, sid.clone()));
        drop(guard);
        write_cache(
            &session_file(&self.project_dir()),
            Some(&encode_session(provider, &sid)),
        );
    }

    /// 会話をリセットする(次の送信が新しいセッションになる)。
    /// `last_seen_entry` は会話ではなく「AI に何を見せたか」の記録なので保持する。
    pub fn reset(&self) {
        *self.session.lock().expect("session lock") = None;
        let _ = std::fs::remove_file(session_file(&self.project_dir()));
    }

    /// 実行中の AI のプロセスを止める。
    pub fn cancel(&self) {
        if let Some(mut child) = self.child.lock().expect("child lock").take() {
            kill_tree(&mut child);
        }
    }

    /// 次のターンで CLI に渡す考える深さ(相手が受け付ける値にしたもの)
    fn effort_arg(&self) -> Option<String> {
        let effort = self.effort.lock().expect("effort lock").clone()?;
        self.provider().effort_value(&effort).map(str::to_owned)
    }

    fn configure(&self, cmd: &mut Command, gemini: Option<&crate::gemini::Workspace>) {
        cmd.current_dir(self.project_dir())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let model = self.model.lock().expect("model lock").clone();
        match self.provider() {
            Provider::Claude => self.configure_claude(cmd),
            Provider::Codex => {
                cmd.args(codex_args(
                    &self.chat_mcp_url(),
                    self.resume_id().as_deref(),
                    model.as_deref(),
                    self.effort_arg().as_deref(),
                    &chat_prompt(self.lang()),
                ));
            }
            Provider::Gemini => {
                // 作業フォルダもプロジェクトの外に変わる
                if let Some(ws) = gemini {
                    crate::gemini::configure(
                        cmd,
                        ws,
                        self.resume_id().as_deref(),
                        model.as_deref(),
                    );
                }
            }
        }
    }

    fn configure_claude(&self, cmd: &mut Command) {
        let mcp_config = json!({
            "mcpServers": { "glaux": { "type": "http", "url": self.chat_mcp_url() } }
        });
        // 指示本文は引数ではなく stdin で渡す。「-」で始まる指示がオプション扱い
        // されるのを防ぎ、Windows のコマンドライン長制限も回避できる
        cmd.arg("-p")
            .args(["--output-format", "stream-json", "--verbose"])
            .arg("--mcp-config")
            .arg(mcp_config.to_string())
            .arg("--strict-mcp-config")
            .args(["--allowedTools", "mcp__glaux"])
            .arg("--append-system-prompt")
            .arg(chat_prompt(self.lang()));
        if let Some(sid) = self.resume_id() {
            cmd.args(["--resume", &sid]);
            // 送った指示を直して送り直す: その前のターンの終わりまでの会話から、別の会話として続ける
            if let Some(at) = self.rewind_at.lock().expect("rewind lock").as_ref() {
                cmd.args(["--resume-session-at", at, "--fork-session"]);
            }
        }
        if let Some(model) = self.model.lock().expect("model lock").as_ref() {
            cmd.args(["--model", model]);
        }
        if let Some(effort) = self.effort_arg() {
            cmd.args(["--effort", &effort]);
        }
    }

    fn spawn(&self) -> std::io::Result<Child> {
        // 作者名: 選んだモデル、無ければ Claude は init イベントで分かるまで接続元の名前、
        // Codex・Gemini は「codex」「gemini」(Gemini の auto は、実際のモデルが途中で変わりうる)
        let provider = self.provider();
        let chosen = self.model.lock().expect("model lock").clone();
        self.set_chat_model(match provider {
            Provider::Claude => chosen,
            Provider::Codex => Some(chosen.unwrap_or_else(|| "codex".to_owned())),
            Provider::Gemini => Some(
                chosen
                    .filter(|m| !m.starts_with("auto"))
                    .unwrap_or_else(|| "gemini".to_owned()),
            ),
        });
        let gemini = match provider {
            Provider::Gemini => Some(crate::gemini::prepare(
                &crate::gemini::root_dir(),
                &self.project_dir(),
                &self.chat_mcp_url(),
                &chat_prompt(self.lang()),
                self.model.lock().expect("model lock").as_deref(),
                self.effort_arg().as_deref(),
            )?),
            Provider::Claude | Provider::Codex => None,
        };
        spawn_cli(provider.command_name(), |cmd| {
            self.configure(cmd, gemini.as_ref())
        })
    }
}

/// AI の CLI を起動する。Windows の npm 版は `<名前>.cmd`、ネイティブ版は `<名前>.exe` なので順に試す
/// (Rust の Command は .cmd も安全に(引数をエスケープして)起動できる)
pub(crate) fn spawn_cli(name: &str, configure: impl Fn(&mut Command)) -> std::io::Result<Child> {
    let spawn = |program: &str| {
        let mut cmd = Command::new(program);
        configure(&mut cmd);
        // コンソールウィンドウを出さない(CREATE_NO_WINDOW)
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        cmd.spawn()
    };
    #[cfg(windows)]
    match spawn(&format!("{name}.cmd")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        other => return other,
    }
    spawn(name)
}

/// CLI のプロセスを、その子ごと止める。
/// Windows の npm 版(claude.cmd など)は cmd.exe の子として node.exe が動くので、
/// cmd.exe だけを止めると AI が残って編集を続けてしまう
pub(crate) fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status();
    }
    // kill は非同期だが、start_kill で即シグナルだけ送れば十分
    let _ = child.start_kill();
}

/// PATH から AI の CLI を探す(初回の案内の確認用)。見つかったらそのパス。
/// チャットの起動と同じ PATH を見るので、ここで見つかれば起動もできる
pub fn find_cli(provider: Provider) -> Option<String> {
    let name = provider.command_name();
    let path = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let names = [
        format!("{name}.cmd"),
        format!("{name}.exe"),
        format!("{name}.bat"),
    ];
    #[cfg(not(windows))]
    let names = [name.to_owned()];
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// セッション ID の保存先(`cache/` は再生成可能データ置き場。Git 管理外)。
fn session_file(project_dir: &str) -> std::path::PathBuf {
    std::path::Path::new(project_dir)
        .join("cache")
        .join("chat-session.txt")
}

fn last_seen_file(project_dir: &str) -> std::path::PathBuf {
    std::path::Path::new(project_dir)
        .join("cache")
        .join("chat-last-seen.txt")
}

fn log_file(project_dir: &str) -> std::path::PathBuf {
    std::path::Path::new(project_dir)
        .join("cache")
        .join("chat-log.json")
}

fn read_cache(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn write_cache(path: &std::path::Path, value: Option<&str>) {
    match value {
        Some(v) => {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(path, v) {
                tracing::warn!("キャッシュを保存できません({}): {e}", path.display());
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn emit(app: &tauri::AppHandle, event: &ChatEvent) {
    let _ = app.emit("chat-event", event);
}

/// 1 回の指示を実行する。完了(または失敗)までブロックするので、
/// 呼び出し側は tauri::async_runtime::spawn で回すこと。
pub async fn run_turn(app: tauri::AppHandle, mgr: std::sync::Arc<ChatManager>, prompt: String) {
    if mgr.running.swap(true, Ordering::SeqCst) {
        emit(
            &app,
            &ChatEvent::Error {
                message: t(
                    "前の指示がまだ実行中です",
                    "The previous instruction is still running",
                )
                .to_owned(),
            },
        );
        return;
    }

    // 相手を切り替えたら新しい会話にする(もう一方の会話の記録は引き継げない)
    let provider = mgr.provider();
    if mgr.session_provider().is_some_and(|p| p != provider) {
        mgr.reset();
        emit(
            &app,
            &ChatEvent::Notice {
                text: glaux_core::tr!(
                    "相手を {} に切り替えたので、新しい会話を始めます",
                    "Switched to {}, so starting a new conversation",
                    provider.label()
                ),
            },
        );
    }
    let had_resume = mgr.has_session();
    let mut saw_init = false;
    let mut auth_failed = false;
    let mut result = run_turn_inner(&app, &mgr, &prompt, &mut saw_init, &mut auth_failed).await;
    if let Err(message) = &result {
        auth_failed |= is_auth_failure(message);
    }

    // 保存していたセッションが claude 側に残っていない場合、init 前に失敗する。
    // その場合だけ新しい会話にフォールバックして 1 回やり直す(ログインが切れているだけなら会話はそのまま)。
    if result.is_err() && had_resume && !saw_init && !auth_failed {
        mgr.reset();
        emit(
            &app,
            &ChatEvent::Notice {
                text: t(
                    "前回の会話を再開できなかったため、新しい会話で続けます",
                    "Couldn't resume the previous conversation, so continuing in a new one",
                )
                .to_owned(),
            },
        );
        result = run_turn_inner(&app, &mgr, &prompt, &mut saw_init, &mut auth_failed).await;
        if let Err(message) = &result {
            auth_failed |= is_auth_failure(message);
        }
    }

    mgr.child.lock().expect("child lock").take();
    mgr.running.store(false, Ordering::SeqCst);

    if let Err(message) = result {
        emit(&app, &ChatEvent::Error { message });
    }
    if auth_failed {
        emit(
            &app,
            &ChatEvent::LoginNeeded {
                provider: provider.id().to_owned(),
                command: provider.login_command().to_owned(),
            },
        );
    }
    emit(&app, &ChatEvent::Idle);
}

async fn run_turn_inner(
    app: &tauri::AppHandle,
    mgr: &ChatManager,
    prompt: &str,
    saw_init: &mut bool,
    auth_failed: &mut bool,
) -> Result<(), String> {
    let provider = mgr.provider();
    let command = provider.command_name();
    let mut child = mgr.spawn().map_err(|e| provider.spawn_error(&e))?;
    let prompt = match provider {
        Provider::Gemini => std::borrow::Cow::Owned(crate::gemini::prompt_text(prompt)),
        Provider::Claude | Provider::Codex => std::borrow::Cow::Borrowed(prompt),
    };

    // 指示本文を stdin で渡す(書き終えたら閉じて EOF を伝える)
    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        stdin.write_all(prompt.as_bytes()).await.map_err(|e| {
            glaux_core::tr!(
                "指示の送信に失敗: {e}",
                "Failed to send the instruction: {e}"
            )
        })?;
        stdin.shutdown().await.map_err(|e| {
            glaux_core::tr!(
                "指示の送信に失敗: {e}",
                "Failed to send the instruction: {e}"
            )
        })?;
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| t("stdout を取得できません", "Can't get stdout").to_owned())?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| t("stderr を取得できません", "Can't get stderr").to_owned())?;
    *mgr.child.lock().expect("child lock") = Some(child);

    // stderr は別タスクで吸っておき、異常終了時のエラーメッセージに使う
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut got_result = false;
    // このターンの会話の最後のメッセージ(user / assistant の行の uuid)
    let mut chain_end: Option<String> = None;
    // Gemini の発話は細切れで届くので、ほかの相手と同じ「メッセージ単位」につなぐ
    let mut joiner = crate::gemini::TextJoiner::default();
    while let Ok(Some(line)) = lines.next_line().await {
        let (mut events, session_id, model) = provider.parse_line(&line);
        if provider == Provider::Gemini {
            events = joiner.push(events);
        }
        if is_auth_retry(&line) {
            *auth_failed = true;
        }
        if provider == Provider::Claude {
            if let Some(uuid) = chain_uuid(&line) {
                chain_end = Some(uuid);
            }
            for ev in events.iter_mut() {
                if let ChatEvent::Result { chain_end: c, .. } = ev {
                    *c = chain_end.clone();
                }
            }
        }
        if model.is_some() {
            mgr.set_chat_model(model);
        }
        if let Some(sid) = session_id {
            mgr.set_session_id(provider, sid);
        }
        for ev in &events {
            match ev {
                ChatEvent::Started => {
                    *saw_init = true;
                    // 巻き戻しての再開は 1 回だけ(以後はふつうに続ける)
                    *mgr.rewind_at.lock().expect("rewind lock") = None;
                }
                ChatEvent::Result { ok, text, .. } => {
                    got_result = true;
                    if !ok && is_auth_failure(text) {
                        *auth_failed = true;
                    }
                }
                _ => {}
            }
            emit(app, ev);
        }
    }
    // 終わりの行が来ないまま切れたときも、届いた所までは見せる
    if let Some(ev) = joiner.flush() {
        emit(app, &ev);
    }

    // プロセス終了を待つ(child は cancel() に取られている可能性がある)
    let status = {
        let child = mgr.child.lock().expect("child lock").take();
        match child {
            Some(mut child) => Some(child.wait().await.map_err(|e| e.to_string())?),
            None => None, // cancel 済み
        }
    };

    match status {
        None => Err(t("キャンセルしました", "Cancelled").to_owned()),
        Some(s) if s.success() || got_result => Ok(()),
        Some(s) => {
            let stderr_text = stderr_task.await.unwrap_or_default();
            let tail: String = stderr_text
                .lines()
                .rev()
                .take(5)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            let hint = match provider {
                Provider::Codex => t(
                    "\n(codex login でログインしてあるか、モデル名が正しいかも確認してください)",
                    "\n(Also check that you're logged in with codex login and the model name is correct)",
                ),
                Provider::Gemini => t(
                    "\n(端末で gemini を起動してログインしてあるか、モデル名が正しいかも確認してください)",
                    "\n(Also check that you're signed in by running gemini in a terminal, and that the model name is correct)",
                ),
                Provider::Claude => "",
            };
            Err(glaux_core::tr!(
                "{command} が異常終了しました({s})\n{tail}{hint}",
                "{command} exited abnormally ({s})\n{tail}{hint}"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn auth_failures_are_recognized() {
        use super::{is_auth_failure, is_auth_retry};
        assert!(is_auth_failure(
            "Failed to authenticate: OAuth session expired and could not be refreshed"
        ));
        assert!(is_auth_failure("Not logged in · Please run /login"));
        assert!(is_auth_failure("unexpected status 401 Unauthorized"));
        // Gemini(0.72.1 の実際の文)
        for gemini in [
            "[API Error: API key not valid. Please pass a valid API key.]",
            "Please set an Auth method in your C:\\Users\\x\\.gemini\\settings.json or specify one of the following environment variables before running: GEMINI_API_KEY",
            "Manual authorization is required but the current session is non-interactive.",
            "When using Gemini API, you must specify the GEMINI_API_KEY environment variable.",
        ] {
            assert!(is_auth_failure(gemini), "{gemini}");
        }
        assert!(!is_auth_failure("ツールの呼び出しに失敗しました"));
        assert!(is_auth_retry(
            r#"{"type":"system","subtype":"api_retry","attempt":1,"error":"authentication_failed"}"#
        ));
        assert!(!is_auth_retry(
            r#"{"type":"system","subtype":"api_retry","attempt":1,"error":"rate_limit"}"#
        ));
    }

    use super::*;

    #[test]
    fn model_names_are_validated() {
        for ok in [
            "opus",
            "sonnet",
            "haiku",
            "claude-opus-5-5",
            "claude-opus-5-5[1m]",
            "claude-3.5",
            "claude-opus-5-6[1m]",
            "models/gemini-3.1-pro-preview",
            "us.anthropic.claude-opus-5-6:0",
            "9b",
            &"a".repeat(128),
        ] {
            assert!(valid_model_name(ok), "{ok}");
        }
        for bad in [
            "",
            "--dangerously-skip-permissions",
            "opus sonnet",
            "/x",
            "[1m]",
            "モデル",
            "a\nb",
            "a\0",
            &"a".repeat(129),
        ] {
            assert!(!valid_model_name(bad), "{bad}");
        }
        // cmd.exe・シェルが特別に扱う文字
        for c in "\"';&|<>`$%^!()*?~#=,\\{} \t\r@+".chars() {
            assert!(!valid_model_name(&format!("a{c}b")), "{c:?}");
        }
    }

    #[test]
    fn init_model_is_read_for_the_author_name() {
        assert_eq!(
            init_model(
                r#"{"type":"system","subtype":"init","session_id":"a","model":"claude-opus-5-5"}"#
            ),
            Some("claude-opus-5-5".to_owned())
        );
        assert_eq!(init_model(r#"{"type":"assistant","model":"x"}"#), None);
    }

    #[test]
    fn chain_uuid_reads_only_conversation_lines() {
        assert_eq!(
            chain_uuid(r#"{"type":"assistant","uuid":"u-1","message":{"content":[]}}"#).as_deref(),
            Some("u-1")
        );
        assert_eq!(
            chain_uuid(r#"{"type":"user","uuid":"u-2","message":{"content":[]}}"#).as_deref(),
            Some("u-2")
        );
        // 結果や初期化の行は会話の位置にならない
        assert_eq!(chain_uuid(r#"{"type":"result","uuid":"r-1"}"#), None);
        assert_eq!(
            chain_uuid(r#"{"type":"system","subtype":"init","uuid":"s-1"}"#),
            None
        );
        assert_eq!(chain_uuid("not json"), None);
    }

    #[test]
    fn parses_init_and_captures_session_id() {
        let (events, sid) =
            parse_line(r#"{"type":"system","subtype":"init","session_id":"abc-123","tools":[]}"#);
        assert_eq!(events, vec![ChatEvent::Started]);
        assert_eq!(sid.as_deref(), Some("abc-123"));
    }

    #[test]
    fn parses_assistant_text_and_tool_use() {
        let line = r#"{"type":"assistant","session_id":"abc","message":{"content":[
            {"type":"text","text":"ベースを追加します"},
            {"type":"tool_use","name":"mcp__glaux__apply_commands","input":{}}
        ]}}"#;
        let (events, _) = parse_line(line);
        assert_eq!(
            events,
            vec![
                ChatEvent::AssistantText {
                    text: "ベースを追加します".to_owned()
                },
                ChatEvent::ToolUse {
                    name: "apply_commands".to_owned()
                },
            ]
        );
    }

    #[test]
    fn parses_result_success_and_error() {
        let (events, _) =
            parse_line(r#"{"type":"result","subtype":"success","is_error":false,"result":"完了"}"#);
        assert_eq!(
            events,
            vec![ChatEvent::Result {
                ok: true,
                text: "完了".to_owned(),
                chain_end: None
            }]
        );

        let (events, _) = parse_line(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":""}"#,
        );
        assert_eq!(
            events,
            vec![ChatEvent::Result {
                ok: false,
                text: String::new(),
                chain_end: None
            }]
        );
    }

    // 以下の Codex の行は codex-cli 0.156.1 の `codex exec --json` の実際の出力から取った
    #[test]
    fn parses_codex_thread_tools_and_messages() {
        let (events, sid) =
            parse_codex_line(r#"{"type":"thread.started","thread_id":"01a0d570-4eae-7923"}"#);
        assert_eq!(events, vec![ChatEvent::Started]);
        assert_eq!(sid.as_deref(), Some("01a0d570-4eae-7923"));

        assert_eq!(parse_codex_line(r#"{"type":"turn.started"}"#).0, vec![]);

        let started = r#"{"type":"item.started","item":{"id":"item_0","type":"mcp_tool_call","server":"glaux","tool":"get_project","arguments":{"include_notes":false},"result":null,"error":null,"status":"in_progress"}}"#;
        assert_eq!(
            parse_codex_line(started).0,
            vec![ChatEvent::ToolUse {
                name: "get_project".to_owned()
            }]
        );
        // 同じ呼び出しの完了は出さない(開始時に 1 回だけ表示する)
        let done = started
            .replace("item.started", "item.completed")
            .replace("in_progress", "completed");
        assert_eq!(parse_codex_line(&done).0, vec![]);

        let msg = r#"{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"ベースを追加しました"}}"#;
        assert_eq!(
            parse_codex_line(msg).0,
            vec![ChatEvent::AssistantText {
                text: "ベースを追加しました".to_owned()
            }]
        );

        let completed = r#"{"type":"turn.completed","usage":{"input_tokens":20,"cached_input_tokens":0,"output_tokens":10}}"#;
        assert_eq!(
            parse_codex_line(completed).0,
            vec![ChatEvent::Result {
                ok: true,
                text: String::new(),
                chain_end: None
            }]
        );
    }

    #[test]
    fn parses_codex_errors_and_warnings() {
        let failed =
            r#"{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized"}}"#;
        assert_eq!(
            parse_codex_line(failed).0,
            vec![ChatEvent::Result {
                ok: false,
                text: "unexpected status 401 Unauthorized".to_owned(),
                chain_end: None
            }]
        );
        // 再接続中などの途中経過は補足として出す(致命的なら続けて turn.failed が来る)
        let retry = r#"{"type":"error","message":"Reconnecting... waiting for network"}"#;
        assert_eq!(
            parse_codex_line(retry).0,
            vec![ChatEvent::Notice {
                text: "Reconnecting... waiting for network".to_owned()
            }]
        );
        // 知らない設定を無視した旨(古い Codex)は出さない
        let ignored = r#"{"type":"item.completed","item":{"id":"item_0","type":"error","message":"Codex is ignoring 1 unrecognized configuration setting."}}"#;
        assert_eq!(parse_codex_line(ignored).0, vec![]);
        assert_eq!(parse_codex_line("WARNING: not json").0, vec![]);
    }

    #[test]
    fn sessions_remember_their_provider() {
        // 以前の形式(ID だけ)は Claude の会話として読む
        assert_eq!(
            decode_session("abc-123"),
            Some((Provider::Claude, "abc-123".to_owned()))
        );
        for p in [Provider::Claude, Provider::Codex, Provider::Gemini] {
            assert_eq!(
                decode_session(&encode_session(p, "01a0-ff")),
                Some((p, "01a0-ff".to_owned()))
            );
            assert_eq!(Provider::parse(Some(p.id())), Ok(p));
        }
        assert_eq!(encode_session(Provider::Gemini, "7720"), "gemini:7720");
        // ID の形でないもの(別のオプションなど)は渡さない
        for bad in ["--yolo", "gemini:--yolo", "codex:", "a b", "gemini:a&b", ""] {
            assert_eq!(decode_session(bad), None, "{bad}");
        }
        assert_eq!(Provider::parse(None), Ok(Provider::Claude));
        assert_eq!(Provider::parse(Some("codex")), Ok(Provider::Codex));
        assert!(Provider::parse(Some("--x")).is_err());
    }

    #[test]
    fn efforts_are_mapped_to_what_each_cli_accepts() {
        for e in [
            "minimal",
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "ultrathink",
            "auto",
        ] {
            assert!(valid_effort(e), "{e}");
            let claude = Provider::Claude.effort_value(e);
            assert!(
                matches!(
                    claude,
                    None | Some("low" | "medium" | "high" | "xhigh" | "max")
                ),
                "{e} → {claude:?}"
            );
        }
        for bad in ["", "--x", "HIGH", "low;", "auto "] {
            assert!(!valid_effort(bad), "{bad}");
        }
        assert_eq!(Provider::Claude.effort_value("ultrathink"), Some("max"));
        assert_eq!(Provider::Codex.effort_value("ultrathink"), Some("ultra"));
        assert_eq!(Provider::Codex.effort_value("ultra"), Some("ultra"));
        for p in [Provider::Claude, Provider::Codex, Provider::Gemini] {
            assert_eq!(p.effort_value("auto"), None);
        }
    }

    #[test]
    fn codex_args_are_built_in_order() {
        let url = "http://127.0.0.1:41920/mcp";
        let args = codex_args(
            url,
            None,
            Some("gpt-6-astra"),
            Some("high"),
            system_prompt(ReplyLang::Ja),
        );
        assert_eq!(
            &args[..4],
            [
                "exec",
                "--json",
                "--skip-git-repo-check",
                "--ignore-user-config"
            ]
        );
        assert!(args.contains(&"mcp_servers.glaux.url=\"http://127.0.0.1:41920/mcp\"".to_owned()));
        assert_eq!(&args[args.len() - 3..], ["-m", "gpt-6-astra", "-"]);
        assert!(args.contains(&"model_reasoning_effort=\"high\"".to_owned()));
        assert!(
            valid_effort("ultra")
                && valid_effort("max")
                && !valid_effort("--x")
                && !valid_effort("")
        );

        let args = codex_args(
            url,
            Some("01a0d570-4eae"),
            None,
            None,
            system_prompt(ReplyLang::En),
        );
        assert_eq!(&args[..2], ["exec", "resume"]);
        assert_eq!(&args[args.len() - 2..], ["01a0d570-4eae", "-"]);

        // システムプロンプトは TOML の文字列として元に戻せる
        let dev = args
            .iter()
            .find_map(|a| a.strip_prefix("developer_instructions="))
            .expect("developer_instructions");
        let back: String = serde_json::from_str(dev).expect("TOML/JSON 文字列");
        assert_eq!(back, system_prompt(ReplyLang::En));
        assert!(back.contains("Reply to the user in concise English"));
    }

    /// システムプロンプトは短く保つ(毎ターン送る。定石は get_guide で必要なときに読ませる)
    #[test]
    fn system_prompt_stays_short() {
        for lang in [ReplyLang::Ja, ReplyLang::En] {
            let n = system_prompt(lang).chars().count();
            assert!(
                n <= 1_900,
                "システムプロンプトが長すぎます({lang:?}: {n} 字)"
            );
        }
        assert!(system_prompt(ReplyLang::Ja).contains("英語に切り替えないで"));
    }

    /// Windows で npm 版(codex.cmd)を起動すると cmd.exe を通るので、コマンドライン全体が
    /// 8191 文字を超えると起動できない。システムプロンプトを伸ばしたときに気付けるようにする
    #[test]
    fn codex_args_fit_windows_cmd_line_limit() {
        let args = codex_args(
            "http://127.0.0.1:41920/mcp",
            Some("01a0d570-4eae-7923-ae85-8c56e471244d"),
            Some("gpt-6-astra-2026-09-01"),
            Some("xhigh"),
            // いつも守らせる指示を上限まで書いても入る(引用符で 2 重になる " も入れておく)
            &format!(
                "{}{}",
                system_prompt(ReplyLang::En),
                glaux_mcp::guide::standing_block(
                    &"\"あ".repeat(glaux_mcp::guide::STANDING_MAX / 2)
                )
            ),
        );
        // 引数ごとの引用符と、内側の " を 2 重にする分を見込む(文字数は UTF-16 単位)
        let len: usize = args
            .iter()
            .map(|a| a.encode_utf16().count() + 3 + a.matches('"').count())
            .sum::<usize>()
            + "cmd.exe /e:ON /v:OFF /d /c \"codex.cmd\"".len();
        assert!(len < 7800, "コマンドラインが長すぎます({len} 文字)");
    }

    /// 実際の Codex CLI を、OpenAI の API を真似たサーバーにつないで動かす(手動用)。
    /// GLAUX_CODEX_BIN(codex の実行ファイル)と GLAUX_CODEX_MOCK(模擬サーバーの base_url)、
    /// GLAUX_CODEX_MCP(MCP サーバーの URL)を設定して `cargo test -p glaux-app -- --ignored codex_end_to_end`
    #[test]
    #[ignore]
    fn codex_end_to_end() {
        let (Ok(bin), Ok(mock), Ok(mcp)) = (
            std::env::var("GLAUX_CODEX_BIN"),
            std::env::var("GLAUX_CODEX_MOCK"),
            std::env::var("GLAUX_CODEX_MCP"),
        ) else {
            panic!("GLAUX_CODEX_BIN / GLAUX_CODEX_MOCK / GLAUX_CODEX_MCP を設定してください");
        };
        let run = |resume: Option<&str>| {
            let mut args = codex_args(&mcp, resume, None, None, system_prompt(ReplyLang::Ja));
            let at = if resume.is_some() { 2 } else { 1 };
            let provider = [
                "model_provider=\"mock\"".to_owned(),
                "model_providers.mock.name=\"mock\"".to_owned(),
                format!("model_providers.mock.base_url={}", toml_string(&mock)),
                "model_providers.mock.wire_api=\"responses\"".to_owned(),
            ];
            for (i, c) in provider.iter().enumerate() {
                args.insert(at + i * 2, "-c".into());
                args.insert(at + i * 2 + 1, c.clone());
            }
            let mut child = std::process::Command::new(&bin)
                .args(&args)
                .current_dir(std::env::temp_dir())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("codex を起動");
            {
                use std::io::Write;
                let mut stdin = child.stdin.take().expect("stdin");
                stdin.write_all("ベースを作って".as_bytes()).expect("stdin");
            }
            let out = child.wait_with_output().expect("codex の終了");
            let mut events = Vec::new();
            let mut thread = None;
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let (ev, sid) = parse_codex_line(line);
                events.extend(ev);
                thread = thread.or(sid);
            }
            (events, thread)
        };

        let (events, thread) = run(None);
        let thread = thread.expect("thread_id");
        assert_eq!(events.first(), Some(&ChatEvent::Started), "{events:?}");
        assert!(
            events.contains(&ChatEvent::ToolUse {
                name: "get_project".to_owned()
            }),
            "{events:?}"
        );
        assert!(
            matches!(events.last(), Some(ChatEvent::Result { ok: true, .. })),
            "{events:?}"
        );
        // 同じ会話を再開できる
        let (events, again) = run(Some(&thread));
        assert_eq!(again.as_deref(), Some(thread.as_str()));
        assert!(
            matches!(events.last(), Some(ChatEvent::Result { ok: true, .. })),
            "{events:?}"
        );
    }

    #[test]
    fn ignores_garbage_and_unknown_types() {
        assert_eq!(parse_line("not json").0, vec![]);
        assert_eq!(parse_line(r#"{"type":"user","message":{}}"#).0, vec![]);
        // 空テキストブロックは出さない
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"  "}]}}"#;
        assert_eq!(parse_line(line).0, vec![]);
    }
}
