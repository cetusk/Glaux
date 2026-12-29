//! 採点・計測・レポートのテスト(`cargo test` で動く。外部の CLI は使わない)。

use super::cli::{list_text, parse, run_all, Action};
use super::meter::{Client, HttpServer};
use super::provider::{self, prompt_text, spawn_cli, valid_model_name, Provider, Said};
use super::report::{
    compare_markdown, passed, run_markdown, score, BenchRun, Check, Musical, RunStatus,
    ScenarioResult, FORMAT, FORMAT_VERSION,
};
use super::runner::{Agent, IsolatedConfig, Stage};
use super::scenarios::{build, select, SCENARIOS};
use super::score::{common_len, need, want};
use serde_json::{json, Value};
use std::time::Duration;

/// 手元の設定(プリセット・モデル)で結果が変わらないように、設定フォルダを差し替える。
/// テストは並んで走るので 1 回だけ。置き場は使い回す(実行のたびに増えない)
fn isolate() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        IsolatedConfig::enter(&std::env::temp_dir().join("glaux-ai-bench-test-config"));
    });
}

fn mock() -> Agent<'static> {
    Agent {
        provider: Provider::Mock,
        model: None,
        user_env: &[],
        timeout: Duration::from_secs(300),
    }
}

#[test]
fn scenarios_are_ten_and_deterministic() {
    let mut ids: Vec<&str> = SCENARIOS.iter().map(|s| s.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 10);
    let list = list_text();
    let tmp = tempfile::tempdir().unwrap();
    for sc in &SCENARIOS {
        assert!(list.contains(sc.id) && list.contains(sc.title));
        // 途中で質問して終わらないよう、おまかせで頼む
        assert!(sc.prompt.contains("【おまかせ】"), "{}", sc.id);
        let read = |name: &str| {
            let dir = tmp.path().join(name).join(sc.id);
            build(sc.id, &dir).unwrap();
            std::fs::read_to_string(dir.join("project.json")).unwrap()
        };
        assert_eq!(read("a"), read("b"), "{}: 作るたびに変わる", sc.id);
    }
}

/// 何もしていない曲は、どの課題も不合格(必須の条件が欠けている)
#[tokio::test(flavor = "multi_thread")]
async fn untouched_projects_do_not_pass() {
    isolate();
    let tmp = tempfile::tempdir().unwrap();
    for sc in &SCENARIOS {
        let dir = tmp.path().join(format!("{}.glaux", sc.id));
        let stage = Stage::open(sc, &dir).await.unwrap();
        let a = stage.assess(sc).await.unwrap();
        assert_eq!((a.history_entries, a.score), (0, 0), "{}", sc.id);
        assert!(
            a.checks.iter().any(|c| c.required && !c.pass),
            "{}: 初めから必須の条件を満たしている: {:?}",
            sc.id,
            a.checks
        );
        // 履歴に関係なく条件だけで数えても、合格の点には届かない
        let s = score(&a.checks, 1);
        assert!(
            !passed(RunStatus::Completed, &a.checks, s),
            "{}: {s}",
            sc.id
        );
        match sc.id {
            "mix_repair" => {
                assert_eq!(a.musical.clipped, Some(true), "{:?}", a.musical);
                assert!(a.musical.mix_warns >= Some(2), "{:?}", a.musical);
                assert!(find(&a.checks, "かぶらない").pass.eq(&false));
            }
            // 録音が小さく、雑音が残っている
            "audio_prep_transcribe" => {
                assert!(!find(&a.checks, "持ち上げた").pass);
                assert!(!find(&a.checks, "雑音を減らした").pass);
            }
            "sound_wobble" => assert!(!find(&a.checks, "うねる").pass),
            _ => {}
        }
        stage.close().await.unwrap();
        glaux_mcp::store::release_lock(&dir);
    }
}

fn find<'a>(checks: &'a [Check], name: &str) -> &'a Check {
    checks.iter().find(|c| c.name.contains(name)).unwrap()
}

/// 模擬の AI で全 10 題を回す: 合格し、計測と指標が残り、JSON にして読み戻せる
#[tokio::test(flavor = "multi_thread")]
async fn mock_solves_every_scenario() {
    isolate();
    let all = select("all").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("mock.json");
    let run = run_all(&mock(), &all, Some(&out)).await.unwrap();
    assert_eq!(run.scenarios.len(), 10);
    for s in &run.scenarios {
        assert!(s.passed && s.score >= 90, "{s:#?}");
        assert_eq!((s.status, s.tool_errors), (RunStatus::Completed, 0));
        assert!(s.tool_calls >= 2 && s.history_entries >= 1, "{s:#?}");
        assert_eq!(s.tool_calls, s.tools_used.values().sum::<u32>());
        assert_eq!(s.tools_used.get("get_project"), {
            // 譜起こしの課題だけ、起こした後にもう一度読む
            Some(&if s.id == "audio_prep_transcribe" {
                2
            } else {
                1
            })
        });
        assert!(s.elapsed_secs > 0.0);
        assert!(s.musical.loudness_lufs.is_some(), "{s:#?}");
        // 採点の呼び出しは数えない
        assert!(!s.tools_used.contains_key("analyze_audio"), "{s:#?}");
    }
    let get = |id: &str| &run.scenarios.iter().find(|s| s.id == id).unwrap().musical;
    assert_eq!(get("chords_pop").clash_warns, Some(0));
    assert_eq!(get("bass_modal").in_key_ratio, Some(1.0));
    assert!(get("sound_wobble").distortion.is_some());
    let mix = get("mix_repair");
    assert_eq!(mix.clipped, Some(false));
    assert!(mix.mix_warns < mix.mix_warns_before, "{mix:?}");

    let saved = BenchRun::from_json(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(saved, run);
    let md = run_markdown(&run);
    assert!(SCENARIOS.iter().all(|s| md.contains(s.id)), "{md}");
}

/// 回数と失敗はサーバーの側で数える。締め切った後の呼び出しは断り、数えない
#[tokio::test(flavor = "multi_thread")]
async fn meter_counts_calls_and_failures() {
    isolate();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("m.glaux");
    let stage = Stage::open(&SCENARIOS[0], &dir).await.unwrap();
    let (server, meter) = stage.metered();
    let ai = Client::connect(server).await.unwrap();
    ai.call("get_project", json!({})).await.unwrap();
    // 道具の失敗・引数の間違い・無い道具
    let bad = json!({ "track_id": "trk_nothing", "chords": "C" });
    assert!(ai.call("write_chords", bad).await.is_err());
    assert!(ai.call("undo", json!({ "n": "x" })).await.is_err());
    assert!(ai.call("no_such_tool", json!({})).await.is_err());
    let c = meter.counts();
    assert_eq!((c.calls, c.errors), (4, 3), "{c:?}");
    assert_eq!(c.tools.get("write_chords"), Some(&1));
    assert_eq!(c.error_samples.len(), 3);
    assert!(c.error_samples[0].starts_with("write_chords: "), "{c:?}");

    meter.finish(Duration::from_secs(1)).await;
    let late =
        json!({ "commands": [{ "op": "set_title", "title": "遅れて届いた" }], "label": "x" });
    assert!(ai.call("apply_commands", late).await.is_err());
    assert_eq!(meter.counts(), c);
    assert_eq!(
        stage.assess(&SCENARIOS[0]).await.unwrap().history_entries,
        0
    );
    ai.close().await;
    stage.close().await.unwrap();
    glaux_mcp::store::release_lock(&dir);
}

/// CLI がつなぐ HTTP の窓口でも、同じように数える
#[tokio::test(flavor = "multi_thread")]
async fn http_endpoint_is_metered() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    isolate();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("h.glaux");
    let stage = Stage::open(&SCENARIOS[0], &dir).await.unwrap();
    let (server, meter) = stage.metered();
    let http = HttpServer::start(server).await.unwrap();
    let addr = http
        .url
        .trim_start_matches("http://")
        .trim_end_matches("/mcp")
        .to_owned();
    let post = |session: Option<String>, body: Value| {
        let addr = addr.clone();
        async move {
            let body = body.to_string();
            let session = session.map_or(String::new(), |s| format!("Mcp-Session-Id: {s}\r\n"));
            let mut s = tokio::net::TcpStream::connect(&addr).await.unwrap();
            s.write_all(
                format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
                     Accept: application/json, text/event-stream\r\n{session}Connection: close\r\n\
                     Content-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            let mut out = Vec::new();
            tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut out))
                .await
                .expect("応答が終わらない")
                .unwrap();
            String::from_utf8_lossy(&out).into_owned()
        }
    };
    let hello = post(
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "bench-test", "version": "1" } } }),
    )
    .await;
    let session = hello
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("mcp-session-id")
                .then(|| v.trim().to_owned())
        })
        .unwrap_or_else(|| panic!("セッションが無い: {hello}"));
    let s = Some(session);
    post(
        s.clone(),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    let tools = post(
        s.clone(),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert!(tools.contains("apply_commands"), "道具が見えない");
    assert_eq!(meter.counts().calls, 0, "一覧は呼び出しに数えない");
    for (id, args) in [
        (
            3,
            json!({ "commands": [{ "op": "set_title", "title": "T" }], "label": "名前" }),
        ),
        (4, json!({ "commands": [], "label": "空" })),
    ] {
        post(
            s.clone(),
            json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "apply_commands", "arguments": args } }),
        )
        .await;
    }
    let c = meter.counts();
    assert_eq!((c.calls, c.errors), (2, 1), "{c:?}");
    assert_eq!(
        stage.assess(&SCENARIOS[0]).await.unwrap().history_entries,
        1
    );
    drop(http);
    stage.close().await.unwrap();
    glaux_mcp::store::release_lock(&dir);
}

/// CLI の終わり方: 時間切れなら止める、異常終了なら理由を残す、ふつうに終われば完了
#[tokio::test(flavor = "multi_thread")]
async fn cli_process_ends_are_told_apart() {
    let shell = |script: &'static str| {
        let (name, flag) = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        spawn_cli(name, |c| {
            c.args([flag, script]);
        })
        .unwrap()
    };
    let slow = if cfg!(windows) {
        "ping -n 60 127.0.0.1"
    } else {
        "sleep 60"
    };
    let t0 = std::time::Instant::now();
    let r = provider::drive(shell(slow), "指示", Duration::from_millis(500))
        .await
        .unwrap();
    assert_eq!(r.status, RunStatus::Timeout);
    assert!(t0.elapsed() < Duration::from_secs(30), "止まっていない");

    let r = provider::drive(
        shell("echo bad-login 1>&2 && exit 3"),
        "指示",
        Duration::from_secs(30),
    )
    .await
    .unwrap();
    assert_eq!(r.status, RunStatus::Error);
    assert!(r.error.as_ref().unwrap().contains("bad-login"), "{r:?}");

    let r = provider::drive(shell("exit 0"), "指示", Duration::from_secs(30))
        .await
        .unwrap();
    assert_eq!((r.status, r.error), (RunStatus::Completed, None));
    // 無い CLI は起動の時点で分かる
    assert!(spawn_cli("glaux-no-such-cli", |_| {}).is_err());
}

#[test]
fn cli_output_tells_the_model_and_the_failure() {
    let read = |lines: &[&str]| {
        let mut s = Said::default();
        lines.iter().for_each(|l| s.read(l));
        s
    };
    let s = read(&[
        r#"{"type":"system","subtype":"init","model":"claude-x"}"#,
        "ただの文字",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"できました"}"#,
    ]);
    assert_eq!((s.model.as_deref(), s.failed), (Some("claude-x"), None));
    let s = read(&[r#"{"type":"result","is_error":true,"result":"Invalid API key"}"#]);
    assert_eq!(s.failed.as_deref(), Some("Invalid API key"));
    let s = read(&[
        r#"{"type":"error","message":"再接続"}"#,
        r#"{"type":"turn.failed","error":{"message":"だめ"}}"#,
    ]);
    assert_eq!(
        (s.failed.as_deref(), s.warning.as_deref()),
        (Some("だめ"), Some("再接続"))
    );
    let s = read(&[
        r#"{"type":"init","session_id":"a","model":"auto"}"#,
        r#"{"type":"result","status":"error","error":{"message":"key"}}"#,
    ]);
    assert_eq!((s.model, s.failed.as_deref()), (None, Some("key")));
}

/// 引数・システムプロンプト・Gemini の許可の規則が、アプリのチャットと食い違っていないこと。
/// アプリの側を変えたら、`provider.rs` の写しも直す
#[test]
fn launch_matches_the_app_chat() {
    let read = |path: &str| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(root.join("../..").join(path))
            .unwrap()
            .replace("\r\n", "\n")
    };
    let chat = read("app/src-tauri/src/chat.rs");
    let gemini = read("app/src-tauri/src/gemini.rs");
    let ours = read("crates/glaux-mcp/examples/ai_bench/provider.rs");
    // 文字列の定数は、書いてあるとおりに同じ
    let constant = |src: &str, name: &str, end: &str| {
        let at = src
            .find(&format!("const {name}: &str = "))
            .unwrap_or_else(|| panic!("{name} が無い"));
        let body = &src[at..];
        body[..body.find(end).unwrap()].to_owned()
    };
    for name in ["CHAT_PROMPT", "REPLY_JA"] {
        assert_eq!(
            constant(&chat, name, "\";\n"),
            constant(&ours, name, "\";\n"),
            "{name}"
        );
    }
    let value = |s: String| s.split_once(" = ").unwrap().1.to_owned();
    assert_eq!(
        value(constant(&gemini, "POLICY", "\"#;")),
        value(constant(&ours, "GEMINI_POLICY", "\"#;"))
    );
    // こちらの引数の文字が、どれもアプリの側にある(会話を残さない指定だけが違う)
    let url = "http://127.0.0.1:1/mcp";
    let policy = std::path::Path::new("p");
    let missing = |src: &str, args: Vec<String>| -> Vec<String> {
        args.into_iter()
            .filter(|a| a.starts_with('-') && a.len() > 2 && !src.contains(&format!("\"{a}\"")))
            .collect()
    };
    assert_eq!(
        missing(&chat, provider::claude_args(url, Some("m"))),
        ["--no-session-persistence"]
    );
    let codex = provider::codex_args(url, Some("m"));
    assert_eq!(missing(&chat, codex.clone()), ["--ephemeral"]);
    for c in codex.iter().filter(|a| a.contains('=')) {
        let key = c.split('=').next().unwrap();
        // 値まで固定のものは値も比べる
        let fixed = !key.ends_with(".url") && key != "developer_instructions";
        let text = if fixed {
            c.replace('"', "\\\"")
        } else {
            format!("{key}=")
        };
        assert!(chat.contains(&text), "{text}");
    }
    assert!(missing(&gemini, provider::gemini_args(policy, Some("m"))).is_empty());
    // アプリの隔離の指定(引数)が、こちらにもある
    for flag in [
        "--strict-mcp-config",
        "--allowedTools",
        "--ignore-user-config",
        "--allowed-mcp-server-names",
        "--admin-policy",
        "--extensions",
        "--skip-trust",
    ] {
        assert!(ours.contains(flag), "{flag}");
    }
    // Gemini CLI の作業フォルダの設定と環境変数の名前
    for line in ours.lines().map(str::trim) {
        let env = line
            .split_once(".env(\"")
            .or_else(|| line.split_once(".env_remove(\""));
        if let Some((_, rest)) = env {
            let name = rest.split('"').next().unwrap();
            assert!(name == "CLAUDECODE" || gemini.contains(name), "{name}");
        }
    }
    // Codex の引数は Windows のコマンドラインの上限(32,767 字)に収まる
    let len: usize = codex.iter().map(|a| a.encode_utf16().count() + 8).sum();
    assert!(len < 32_000, "{len}");
}

#[test]
fn gemini_notations_are_escaped_only_for_gemini() {
    assert_eq!(prompt_text(Provider::Gemini, "/a @b \\@c"), " /a \\@b \\@c");
    assert_eq!(prompt_text(Provider::Claude, "/a @b"), "/a @b");
    assert!(valid_model_name("claude-opus-5-5"));
    assert!(!valid_model_name("--x") && !valid_model_name("a&b"));
}

#[test]
fn arguments_are_parsed() {
    let p = |s: &str| parse(s.split_whitespace().map(str::to_owned));
    assert_eq!(p("--list").unwrap().action, Action::List);
    let a = p("--provider codex --model gpt-x --scenarios a,b --timeout 60 --out o.json").unwrap();
    assert_eq!(
        a.action,
        Action::Run {
            provider: Provider::Codex,
            model: Some("gpt-x".to_owned()),
            scenarios: "a,b".to_owned(),
            timeout: 60,
            out: Some("o.json".into()),
        }
    );
    let a = p("--compare a.json b.json c.json --markdown m.md").unwrap();
    assert_eq!(
        a.action,
        Action::Compare(vec!["a.json".into(), "b.json".into(), "c.json".into()])
    );
    assert_eq!(a.markdown, Some("m.md".into()));
    let Action::Run { timeout, .. } = p("--provider mock").unwrap().action else {
        panic!("実行ではない");
    };
    assert_eq!(timeout, 180);
    for bad in [
        "",
        "--provider",
        "--provider gpt",
        "--provider mock --list",
        "--provider mock --timeout 0",
        "--provider mock --model --out",
        "--compare a.json",
        "--compare a.json b.json --timeout 3",
        "--what",
    ] {
        assert!(p(bad).is_err(), "{bad}");
    }
    assert_eq!(
        select("mix_repair, chords_pop,mix_repair").unwrap().len(),
        2
    );
    assert!(select("nope").is_err() && select(" , ").is_err());
}

#[test]
fn scoring_needs_the_required_checks() {
    let checks = vec![
        need("a", true, ""),
        need("b", true, ""),
        want("c", false, ""),
    ];
    assert_eq!(score(&checks, 1), 80);
    assert!(passed(RunStatus::Completed, &checks, 80));
    assert!(!passed(RunStatus::Timeout, &checks, 80));
    assert_eq!(score(&checks, 0), 0, "何も編集していなければ 0 点");
    let mut missed = vec![need("a", false, "")];
    missed.extend((0..9).map(|_| want("c", true, "")));
    assert_eq!(score(&missed, 1), 82);
    assert!(
        !passed(RunStatus::Completed, &missed, 82),
        "必須が欠けている"
    );
    assert_eq!(common_len(&[1, 9, 2, 3], &[1, 2, 3, 4]), 3);
}

fn result(id: &str, score: u32, status: RunStatus) -> ScenarioResult {
    ScenarioResult {
        id: id.to_owned(),
        title: format!("{id} の題"),
        status,
        error: (status != RunStatus::Completed).then(|| "止まった|理由".to_owned()),
        elapsed_secs: 12.5,
        tool_calls: 7,
        tool_errors: 2,
        tools_used: [("get_project".to_owned(), 7)].into(),
        tool_error_samples: vec!["get_project: だめ".to_owned()],
        history_entries: 3,
        musical: Musical {
            loudness_lufs: Some(-14.25),
            ..Musical::default()
        },
        checks: vec![need("条件", score >= 70, "詳細")],
        score,
        passed: score >= 70 && status == RunStatus::Completed,
    }
}

fn bench(provider: &str, model: Option<&str>, scenarios: Vec<ScenarioResult>) -> BenchRun {
    BenchRun {
        format: FORMAT.to_owned(),
        version: FORMAT_VERSION,
        provider: provider.to_owned(),
        model: model.map(str::to_owned),
        glaux_version: "0.0.0".to_owned(),
        started: "2026-01-01T00:00:00Z".to_owned(),
        timeout_secs: 180,
        scenarios,
    }
}

#[test]
fn comparison_puts_providers_side_by_side() {
    let runs = vec![
        bench(
            "claude",
            Some("claude-x"),
            vec![
                result("chords_pop", 100, RunStatus::Completed),
                result("mix_repair", 40, RunStatus::Completed),
            ],
        ),
        bench(
            "codex",
            None,
            vec![
                result("chords_pop", 88, RunStatus::Completed),
                result("mix_repair", 90, RunStatus::Timeout),
            ],
        ),
        bench(
            "gemini",
            None,
            vec![result("chords_pop", 75, RunStatus::Completed)],
        ),
        bench(
            "codex",
            None,
            vec![result("chords_pop", 0, RunStatus::Error)],
        ),
    ];
    // JSON にして読み戻しても同じ
    for r in &runs {
        let text = serde_json::to_string(r).unwrap();
        assert_eq!(&BenchRun::from_json(&text).unwrap(), r);
    }
    let md = compare_markdown(&runs);
    let line = |start: &str| {
        md.lines()
            .find(|l| l.starts_with(start))
            .unwrap_or_else(|| panic!("{start} が無い:\n{md}"))
    };
    assert_eq!(
        line("| 課題 |"),
        "| 課題 | claude (claude-x) | codex | gemini | codex #2 |"
    );
    assert_eq!(
        line("| `chords_pop`"),
        "| `chords_pop` chords_pop の題 | 合格 100 点 / 7 回(失敗 2)/ 12.5 秒 \
         | 合格 88 点 / 7 回(失敗 2)/ 12.5 秒 | 合格 75 点 / 7 回(失敗 2)/ 12.5 秒 \
         | エラー 0 点 / 7 回(失敗 2)/ 12.5 秒 |"
    );
    let mix = line("| `mix_repair`");
    assert!(mix.contains("不合格 40 点") && mix.contains("時間切れ 90 点"));
    assert!(mix.ends_with("| — | — |"), "{mix}");
    assert_eq!(line("| 合格 |"), "| 合格 | 1/2 | 1/2 | 1/1 | 0/1 |");
    assert_eq!(line("| 平均点 |"), "| 平均点 | 70.0 | 89.0 | 75.0 | 0.0 |");
    assert!(md.contains("実行した課題が同じではありません"));
    // 表の列の数がそろっている(文中の | は打ち消す)
    for l in md.lines().filter(|l| l.starts_with('|')) {
        assert_eq!(l.replace("\\|", "").matches('|').count(), 6, "{l}");
    }
    assert!(md.contains("- `mix_repair` codex: 止まった\\|理由"));

    // 違うファイル・新しい版は読まない
    assert!(BenchRun::from_json("{}").is_err());
    let mut v = serde_json::to_value(&runs[0]).unwrap();
    v["version"] = json!(FORMAT_VERSION + 1);
    assert!(BenchRun::from_json(&v.to_string()).is_err());
}
