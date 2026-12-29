//! 1 題ずつ、曲の用意 → AI の実行 → 採点。曲は一時フォルダに作り、終わったら消す。

use super::meter::{Client, HttpServer, Meter, MeteredServer};
use super::provider::{self, CliOutcome, Launch, Provider};
use super::report::{passed, score, Check, Musical, RunStatus, ScenarioResult};
use super::scenarios::{build, Scenario};
use super::score::{musical, Evidence};
use super::{checks, mock};
use anyhow::{anyhow, Context, Result};
use glaux_core::Project;
use glaux_mcp::{actor::SessionHandle, server::GlauxServer, store::Store};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 設定フォルダを決める環境変数(Windows は APPDATA、ほかは XDG_CONFIG_HOME)
const CONFIG_VARS: [&str; 2] = ["APPDATA", "XDG_CONFIG_HOME"];

/// 設定フォルダ(プリセット・定石・いつも守らせる指示・音源の置き場)を空の所へ差し替える。
/// 人の手元の設定で結果が変わらないように、また AI がベンチマーク中に保存・削除したプリセットで
/// 手元の設定が変わらないようにする。CLI には元の値を渡す(ログインを読めるように)
pub struct IsolatedConfig {
    pub user_env: Vec<(&'static str, Option<OsString>)>,
}

impl IsolatedConfig {
    /// スレッドを作る前に呼ぶこと(環境変数を書き換えるため)
    pub fn enter(dir: &Path) -> IsolatedConfig {
        let user_env = CONFIG_VARS.map(|v| (v, std::env::var_os(v))).to_vec();
        for v in CONFIG_VARS {
            std::env::set_var(v, dir);
        }
        // アプリを入れた直後と同じ、出荷時のプリセットだけがある状態にする
        glaux_mcp::presets::ensure_factory(&glaux_mcp::presets::default_dir());
        IsolatedConfig { user_env }
    }
}

/// 課題を解く相手
pub struct Agent<'a> {
    pub provider: Provider,
    pub model: Option<&'a str>,
    pub user_env: &'a [(&'static str, Option<OsString>)],
    pub timeout: Duration,
}

/// AI を動かす。CLI を起動できないときだけ Err(課題の失敗は CliOutcome に入る)
async fn solve(
    agent: &Agent<'_>,
    sc: &Scenario,
    server: MeteredServer,
    project_dir: &Path,
    work_dir: &Path,
) -> Result<CliOutcome> {
    if agent.provider == Provider::Mock {
        let ai = Client::connect(server).await?;
        let r = tokio::time::timeout(agent.timeout, mock::solve(&ai, sc.id)).await;
        ai.close().await;
        let (status, error) = match r {
            Ok(Ok(())) => (RunStatus::Completed, None),
            Ok(Err(e)) => (RunStatus::Error, Some(format!("{e:#}"))),
            Err(_) => (RunStatus::Timeout, Some("時間切れ".to_owned())),
        };
        return Ok(CliOutcome {
            status,
            error,
            model: None,
        });
    }
    let http = HttpServer::start(server).await?;
    let child = provider::spawn(&Launch {
        provider: agent.provider,
        model: agent.model,
        mcp_url: &http.url,
        project_dir,
        work_dir,
        user_env: agent.user_env,
    })?;
    let prompt = provider::prompt_text(agent.provider, sc.prompt);
    provider::drive(child, &prompt, agent.timeout).await
}

/// 1 題を実行して採点する。返り値の 2 つ目は、CLI が名乗った実際のモデル名
pub async fn run(agent: &Agent<'_>, sc: &Scenario) -> Result<(ScenarioResult, Option<String>)> {
    let tmp = tempfile::Builder::new()
        .prefix("glaux-ai-bench-")
        .tempdir()
        .context("一時フォルダを作れません")?;
    let dir = tmp.path().join(format!("{}.glaux", sc.id));
    let r = run_in(agent, sc, &dir, tmp.path()).await;
    glaux_mcp::store::release_lock(&dir);
    remove(tmp).await;
    r
}

/// 一時フォルダを消す。保存のスレッドや止めた CLI がファイルを手放すまで少し待つ(Windows では開いていると消せない)
async fn remove(tmp: tempfile::TempDir) {
    for _ in 0..30 {
        if std::fs::remove_dir_all(tmp.path()).is_ok() || !tmp.path().exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    eprintln!("一時フォルダを消せません: {}", tmp.path().display());
}

/// 開いた課題の曲と、実行の前の状態
pub struct Stage {
    pub handle: SessionHandle,
    /// 採点用の接続(計測に入らない)
    judge: Client,
    pub before: Project,
    pub musical_before: Musical,
}

/// 採点の結果
pub struct Assessed {
    pub checks: Vec<Check>,
    pub musical: Musical,
    pub history_entries: usize,
    pub score: u32,
}

impl Stage {
    /// 課題の曲を作って開く
    pub async fn open(sc: &Scenario, dir: &Path) -> Result<Stage> {
        build(sc.id, dir)?;
        let (store, session) = Store::open_or_create(dir)?;
        let handle = SessionHandle::spawn(session, store);
        let judge = Client::connect(GlauxServer::new(handle.clone())).await?;
        let (before, _) = handle.get_project().await.map_err(|e| anyhow!(e))?;
        let musical_before = musical(&judge, &before, sc).await?;
        Ok(Stage {
            handle,
            judge,
            before,
            musical_before,
        })
    }

    /// 計測つきの MCP サーバー(AI がつなぐ側)
    pub fn metered(&self) -> (MeteredServer, Arc<Meter>) {
        let meter = Arc::new(Meter::default());
        let server = GlauxServer::new(self.handle.clone());
        (MeteredServer::new(server, meter.clone()), meter)
    }

    /// 今の曲を採点する
    pub async fn assess(&self, sc: &Scenario) -> Result<Assessed> {
        let (after, _) = self.handle.get_project().await.map_err(|e| anyhow!(e))?;
        let history = self
            .handle
            .get_history(None, None, Some(1))
            .await
            .map_err(|e| anyhow!(e))??;
        let mut musical = musical(&self.judge, &after, sc).await?;
        musical.mix_warns_before = self.musical_before.mix_warns;
        let checks = checks::checks(
            sc.id,
            &Evidence {
                before: &self.before,
                after: &after,
                musical_before: &self.musical_before,
                musical: &musical,
                judge: &self.judge,
            },
        )
        .await?;
        Ok(Assessed {
            score: score(&checks, history.total),
            checks,
            musical,
            history_entries: history.total,
        })
    }

    /// 裏で書いている project.json を書き終えてから閉じる(この後フォルダを消せる)
    pub async fn close(self) -> Result<()> {
        self.judge.close().await;
        self.handle.flush().await.map_err(|e| anyhow!(e))
    }
}

async fn run_in(
    agent: &Agent<'_>,
    sc: &Scenario,
    dir: &Path,
    work_dir: &Path,
) -> Result<(ScenarioResult, Option<String>)> {
    let stage = Stage::open(sc, dir).await?;
    let (server, meter) = stage.metered();
    let t0 = Instant::now();
    let outcome = solve(agent, sc, server, dir, work_dir).await;
    let elapsed_secs = (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
    meter.finish(Duration::from_secs(30)).await;
    let outcome = outcome?;
    let a = stage.assess(sc).await?;
    stage.close().await?;

    let counts = meter.counts();
    let result = ScenarioResult {
        id: sc.id.to_owned(),
        title: sc.title.to_owned(),
        status: outcome.status,
        error: outcome.error,
        elapsed_secs,
        tool_calls: counts.calls,
        tool_errors: counts.errors,
        tools_used: counts.tools,
        tool_error_samples: counts.error_samples,
        history_entries: a.history_entries,
        musical: a.musical,
        passed: passed(outcome.status, &a.checks, a.score),
        checks: a.checks,
        score: a.score,
    };
    Ok((result, outcome.model))
}
