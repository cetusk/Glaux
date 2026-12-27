//! AI の CLI が今使えるモデルの一覧を、CLI 自身に尋ねる(設定 → AI の「CLI から一覧を取得」)。
//!
//! どれもモデルを動かさない(使用量は増えない):
//! - Gemini CLI: `gemini --list-models`(`-o json`。JSON で返らない版は表示用の文を読む)
//! - Codex CLI: `codex debug models`(モデルのカタログの JSON)
//! - Claude Code: 一覧の命令は無いが、stream-json の `initialize`(Agent SDK が最初に送る問い合わせ)の返事に
//!   モデルの一覧が入っている
//!
//! Claude・Codex で取れないとき(古い版など)は空の一覧を返す。画面は、組み込みの選択肢と
//! 人が足したモデルだけで動く。

use crate::chat::{kill_tree, spawn_cli, valid_effort, valid_model_name, Provider};
use serde::Serialize;
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// 待つ時間の上限(ふつうは 1〜3 秒。Codex は一覧を取り直しに行くことがある)
const TIMEOUT: Duration = Duration::from_secs(30);
/// 画面に並べる上限
const MAX_MODELS: usize = 100;

/// CLI が使えるモデル
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CliModel {
    /// `--model` に渡す名前
    pub id: String,
    pub label: String,
    pub description: String,
    /// 選べる考える深さ(CLI が教えてくれるときだけ)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
}

fn configure(provider: Provider, cmd: &mut tokio::process::Command) {
    match provider {
        Provider::Gemini => crate::gemini::configure_list_models(cmd),
        Provider::Codex => {
            cmd.args(["debug", "models"]);
        }
        Provider::Claude => {
            cmd.args(["-p", "--input-format", "stream-json"])
                .args(["--output-format", "stream-json", "--verbose"])
                .args(["--strict-mcp-config", "--tools", ""])
                .arg("--no-session-persistence");
        }
    }
}

/// Claude Code に stdin で送る問い合わせ(1 行)
const CLAUDE_INITIALIZE: &str = concat!(
    r#"{"type":"control_request","request_id":"glaux-models","request":{"subtype":"initialize"}}"#,
    "\n"
);

/// CLI を起動して一覧を取る。CLI が無い・時間切れ・Gemini の失敗はエラー
pub async fn list(provider: Provider) -> Result<Vec<CliModel>, String> {
    let command = provider.id();
    // どのプロジェクトのフォルダでもない場所で動かす(フォルダごとの設定を読ませない)
    let dir = crate::gemini::root_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut child = spawn_cli(command, |cmd| {
        configure(provider, cmd);
        cmd.current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
    })
    .map_err(|e| provider.spawn_error(&e))?;

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // 書く・読むを同時に進める(片方の管が詰まって止まらないように)
    let work = async {
        let write = async {
            if let Some(mut s) = stdin {
                if provider == Provider::Claude {
                    let _ = s.write_all(CLAUDE_INITIALIZE.as_bytes()).await;
                }
                let _ = s.shutdown().await;
            }
        };
        let (_, out, err) = tokio::join!(write, read_all(stdout), read_all(stderr));
        (out, err, child.wait().await)
    };
    let done = tokio::time::timeout(TIMEOUT, work).await;
    let Ok((out, err, status)) = done else {
        kill_tree(&mut child);
        return Err(glaux_core::tr!(
            "{command} から一覧が返ってきませんでした(時間切れ)",
            "{command} didn't return a list (timed out)"
        ));
    };

    let models = parse(provider, &out);
    let failed = !status.is_ok_and(|s| s.success());
    if models.is_empty() && (failed || provider == Provider::Gemini) {
        let tail = err.lines().rev().find(|l| !l.trim().is_empty());
        tracing::warn!("{command} のモデルの一覧を取れません: {tail:?}");
        if provider == Provider::Gemini {
            return Err(glaux_core::tr!(
                "{command} から一覧を取れませんでした: {}",
                "Couldn't get the list from {command}: {}",
                tail.unwrap_or("-")
            ));
        }
    }
    Ok(models)
}

async fn read_all(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> String {
    let mut buf = Vec::new();
    if let Some(mut p) = pipe {
        let _ = p.read_to_end(&mut buf).await;
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// 出力を一覧にする。`--model` に渡せない名前・重複は除く
fn parse(provider: Provider, out: &str) -> Vec<CliModel> {
    let mut models = match provider {
        Provider::Claude => parse_claude_models(out),
        Provider::Codex => parse_codex_models(out),
        Provider::Gemini => parse_gemini_models(out),
    };
    let mut seen = std::collections::HashSet::new();
    models.retain(|m| valid_model_name(&m.id) && seen.insert(m.id.clone()));
    models.truncate(MAX_MODELS);
    models
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_owned()
}

/// 1 つ目が空なら 2 つ目
fn or(a: String, b: &str) -> String {
    if a.is_empty() {
        b.to_owned()
    } else {
        a
    }
}

/// `gemini --list-models` の出力。JSON(`-o json`)か、表示用の文:
///
/// ```text
/// auto (Auto)
///   Description:   Let Gemini CLI decide the best model for the task: ...
///   Context limit: 1,048,576 input tokens / 65,536 output tokens
/// ```
fn parse_gemini_models(out: &str) -> Vec<CliModel> {
    let model = |id: String, label: String, description: String| CliModel {
        label: or(label, &id),
        id,
        description,
        efforts: None,
    };
    if let Some(at) = out.find('[') {
        if let Ok(list) = serde_json::from_str::<Vec<Value>>(out[at..].trim()) {
            return list
                .iter()
                .map(|m| {
                    let id = or(text(&m["modelId"]), m["id"].as_str().unwrap_or_default());
                    model(id, text(&m["displayName"]), text(&m["description"]))
                })
                .collect();
        }
    }
    let mut models: Vec<CliModel> = Vec::new();
    for line in out.lines() {
        if line.starts_with(char::is_whitespace) {
            if let (Some(d), Some(m)) =
                (line.trim().strip_prefix("Description:"), models.last_mut())
            {
                m.description = d.trim().to_owned();
            }
        } else if let Some((id, name)) = line
            .trim_end()
            .strip_suffix(')')
            .and_then(|l| l.split_once(" ("))
        {
            models.push(model(id.to_owned(), name.to_owned(), String::new()));
        }
    }
    models
}

/// `codex debug models` の出力。画面に出さない印(visibility が list 以外)のモデルは除く
fn parse_codex_models(out: &str) -> Vec<CliModel> {
    let Some(v) = out
        .find('{')
        .and_then(|at| serde_json::from_str::<Value>(out[at..].trim()).ok())
    else {
        return vec![];
    };
    v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .map(|m| {
            let id = text(&m["slug"]);
            CliModel {
                label: or(text(&m["display_name"]), &id),
                description: text(&m["description"]),
                efforts: efforts(&m["supported_reasoning_levels"]),
                id,
            }
        })
        .collect()
}

/// Claude Code の `initialize` の返事(`control_response`)。「default」は画面の「既定」と同じなので除く
fn parse_claude_models(out: &str) -> Vec<CliModel> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|v| v["type"] == "control_response")
        .flat_map(|v| {
            v["response"]["response"]["models"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|m| m["value"] != "default")
        .map(|m| {
            let id = text(&m["value"]);
            // 別名(opus など)は、今どのモデルを指すかも見せる
            let resolved = text(&m["resolvedModel"]);
            let description = [resolved, text(&m["description"])]
                .into_iter()
                .filter(|s| !s.is_empty() && *s != id)
                .collect::<Vec<_>>()
                .join(" · ");
            CliModel {
                label: or(text(&m["displayName"]), &id),
                description,
                efforts: efforts(&m["supportedEffortLevels"]),
                id,
            }
        })
        .collect()
}

/// 考える深さの一覧(文字列か `{"effort": "low"}` の配列)。書かれていなければ None
fn efforts(v: &Value) -> Option<Vec<String>> {
    let list: Vec<String> = v
        .as_array()?
        .iter()
        .filter_map(|e| e.as_str().or_else(|| e["effort"].as_str()))
        .filter(|e| valid_effort(e))
        .map(str::to_owned)
        .collect();
    (!list.is_empty()).then_some(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    // どれも実際の出力から(gemini 0.72.1 / codex 0.157.0 / claude 2.1.340)
    #[test]
    fn parses_gemini_text_list() {
        let out = "Available Gemini Models:\n\n\
            auto (Auto)\n  Description:   Let Gemini CLI decide the best model for the task: gemini-3.1-pro-preview, gemini-3.8-flash\n  Context limit: 1,048,576 input tokens / 65,536 output tokens\n\n\
            gemini-3.1-pro-preview-customtools (gemini-3.1-pro-preview)\n  Context limit: 1,048,576 input tokens / 65,536 output tokens\n\n\
            gemini-3.8-flash (gemini-3.8-flash)\r\n  Context limit: 1,048,576 input tokens / 65,536 output tokens\r\n\r\n";
        let m = parse(Provider::Gemini, out);
        let ids: Vec<_> = m.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "auto",
                "gemini-3.1-pro-preview-customtools",
                "gemini-3.8-flash"
            ]
        );
        assert_eq!(m[0].label, "Auto");
        assert!(m[0].description.starts_with("Let Gemini CLI decide"));
        assert_eq!(m[1].label, "gemini-3.1-pro-preview");
        assert_eq!(m[1].description, "");
    }

    #[test]
    fn parses_gemini_json_list() {
        let out = r#"[
          {"modelId":"auto","id":"auto","name":"Auto","displayName":"Auto","description":"Let Gemini CLI decide","contextLimits":{"inputTokens":1048576}},
          {"modelId":"gemini-2.5-pro","id":"gemini-2.5-pro","name":"gemini-2.5-pro","displayName":"gemini-2.5-pro","description":""},
          {"modelId":"gemini-2.5-pro"},
          {"modelId":"--yolo"}
        ]"#;
        let m = parse(Provider::Gemini, out);
        assert_eq!(m.len(), 2, "重複と、引数に渡せない名前は除く: {m:?}");
        assert_eq!(m[0].description, "Let Gemini CLI decide");
        assert_eq!(m[1].id, "gemini-2.5-pro");
    }

    #[test]
    fn parses_codex_catalog() {
        let out = r#"{"models":[
          {"slug":"gpt-reserve","display_name":"GPT-Reserve","visibility":"hide"},
          {"slug":"gpt-6-astra","display_name":"GPT-6-Astra","description":"For complex work.","visibility":"list",
           "supported_reasoning_levels":[{"effort":"low","description":"x"},{"effort":"ultra","description":"y"}]}
        ]}"#;
        assert_eq!(
            parse(Provider::Codex, out),
            vec![CliModel {
                id: "gpt-6-astra".to_owned(),
                label: "GPT-6-Astra".to_owned(),
                description: "For complex work.".to_owned(),
                efforts: Some(vec!["low".to_owned(), "ultra".to_owned()]),
            }]
        );
    }

    #[test]
    fn parses_claude_initialize_response() {
        let out = concat!(
            "Warning: 何か\n",
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"glaux-models","response":{"commands":[],"models":["#,
            r#"{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)","description":"d"},"#,
            r#"{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5","description":"For complex work","supportedEffortLevels":["low","max"]},"#,
            r#"{"value":"claude-haiku-4-5-20251001","resolvedModel":"claude-haiku-4-5-20251001","displayName":"Haiku 4.5","description":"Fastest"}"#,
            "]}}}\n"
        );
        let m = parse(Provider::Claude, out);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "opus");
        assert_eq!(m[0].description, "claude-opus-5-5 · For complex work");
        assert_eq!(
            m[0].efforts.as_deref(),
            Some(&["low".into(), "max".into()][..])
        );
        assert_eq!(m[1].description, "Fastest");
        assert_eq!(m[1].efforts, None);
    }

    #[test]
    fn unreadable_output_is_an_empty_list() {
        for p in [Provider::Claude, Provider::Codex, Provider::Gemini] {
            for out in [
                "",
                "error: unrecognized subcommand 'models'",
                "[",
                "{",
                "{}",
            ] {
                assert_eq!(parse(p, out), vec![], "{p:?} {out}");
            }
        }
    }

    /// 入っている CLI から実際に一覧を取る(手動用)。`cargo test -p glaux-app -- --ignored --nocapture lists_real_models`
    #[tokio::test]
    #[ignore]
    async fn lists_real_models() {
        for p in [Provider::Claude, Provider::Codex, Provider::Gemini] {
            if crate::chat::find_cli(p).is_none() {
                continue;
            }
            let m = list(p).await.expect("一覧");
            println!("{p:?}");
            for m in &m {
                println!("  {} | {} | {:?}", m.id, m.label, m.efforts);
            }
            assert!(!m.is_empty(), "{p:?}");
        }
    }
}
