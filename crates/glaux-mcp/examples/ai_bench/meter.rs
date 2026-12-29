//! 道具の呼び出しの計測。本物の [`GlauxServer`] を包み、呼び出しの回数・失敗・道具ごとの回数を数える。
//! 数えるのはサーバーの側なので、どの AI の CLI でも同じ基準になる。道具の定義・説明は変えない。

use anyhow::{bail, Context, Result};
use glaux_mcp::server::GlauxServer;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
        PaginatedRequestParams, ServerConfig, Tool,
    },
    service::{RequestContext, RoleClient, RoleServer, RunningService},
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ServerHandler, ServiceExt,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// 残しておく失敗の例の数と、1 件の長さ(文字)
const ERROR_SAMPLES: usize = 10;
const ERROR_CHARS: usize = 200;

/// 数えた結果
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    pub calls: u32,
    pub errors: u32,
    pub tools: BTreeMap<String, u32>,
    /// 失敗の例(「道具: 理由」。先頭から [`ERROR_SAMPLES`] 件)
    pub error_samples: Vec<String>,
}

#[derive(Default)]
pub struct Meter {
    counts: Mutex<Counts>,
    running: AtomicUsize,
    closed: AtomicBool,
}

/// 動いている呼び出し 1 つ(途中で打ち切られても数が戻るように、drop で減らす)
struct Running<'a>(&'a Meter);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Meter {
    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn counts(&self) -> Counts {
        self.lock().clone()
    }

    /// 呼び出しの始まり。締め切った後なら None(数えない)
    fn begin(&self, tool: &str) -> Option<Running<'_>> {
        // 先に running を増やしてから締め切りを見る(finish が見落とさないように)
        self.running.fetch_add(1, Ordering::SeqCst);
        let guard = Running(self);
        if self.closed.load(Ordering::SeqCst) {
            return None;
        }
        let mut c = self.lock();
        c.calls += 1;
        *c.tools.entry(tool.to_owned()).or_default() += 1;
        Some(guard)
    }

    fn fail(&self, tool: &str, why: &str) {
        let mut c = self.lock();
        c.errors += 1;
        if c.error_samples.len() < ERROR_SAMPLES {
            let why: String = why.chars().take(ERROR_CHARS).collect();
            c.error_samples.push(format!("{tool}: {why}"));
        }
    }

    /// 締め切る: 以後の呼び出しを断り、動いている呼び出しが終わるのを待つ
    /// (時間切れの後に遅れて届いた編集が、採点の途中で曲を変えないように)
    pub async fn finish(&self, wait: Duration) {
        self.closed.store(true, Ordering::SeqCst);
        let until = tokio::time::Instant::now() + wait;
        while self.running.load(Ordering::SeqCst) > 0 && tokio::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// 計測つきの MCP サーバー
#[derive(Clone)]
pub struct MeteredServer {
    inner: GlauxServer,
    meter: Arc<Meter>,
}

impl MeteredServer {
    pub fn new(inner: GlauxServer, meter: Arc<Meter>) -> Self {
        MeteredServer { inner, meter }
    }
}

fn result_text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

impl ServerHandler for MeteredServer {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let name = request.name.to_string();
        let Some(_running) = self.meter.begin(&name) else {
            return Ok(CallToolResponse::Complete(CallToolResult::error(vec![
                ContentBlock::text("この課題は時間切れで締め切りました"),
            ])));
        };
        let result = self.inner.call_tool(request, context).await;
        match &result {
            Err(e) => self.meter.fail(&name, &e.message),
            Ok(CallToolResponse::Complete(r)) if r.is_error == Some(true) => {
                self.meter.fail(&name, &result_text(r));
            }
            Ok(_) => {}
        }
        result
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        self.inner.list_tools(request, context).await
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.inner.get_tool(name)
    }

    fn get_info(&self) -> ServerConfig {
        self.inner.get_info()
    }
}

/// プロセスの中でつないだ MCP クライアント(模擬の AI と採点に使う)
pub struct Client(RunningService<RoleClient, ()>);

impl Client {
    pub async fn connect(server: impl ServerHandler) -> Result<Client> {
        let (server_side, client_side) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            if let Ok(running) = server.serve(server_side).await {
                let _ = running.waiting().await;
            }
        });
        let client = ().serve(client_side).await.context("MCP サーバーにつなげません")?;
        Ok(Client(client))
    }

    /// 道具を呼び、結果の JSON を返す。道具の失敗は Err
    pub async fn call(&self, tool: &'static str, args: Value) -> Result<Value> {
        let Value::Object(args) = args else {
            bail!("{tool} の引数がオブジェクトではありません");
        };
        let r = self
            .0
            .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
            .await
            .with_context(|| format!("{tool} を呼べません"))?;
        let text = result_text(&r);
        if r.is_error == Some(true) {
            bail!("{tool}: {text}");
        }
        serde_json::from_str(&text).with_context(|| format!("{tool} の結果が JSON ではありません"))
    }

    pub async fn close(self) {
        let _ = self.0.cancel().await;
    }
}

/// AI の CLI がつなぐ HTTP の窓口(アプリの中の MCP サーバーと同じ streamable HTTP)
pub struct HttpServer {
    pub url: String,
    config: StreamableHttpServerConfig,
    task: tokio::task::JoinHandle<()>,
}

impl HttpServer {
    pub async fn start(server: MeteredServer) -> Result<HttpServer> {
        let config = StreamableHttpServerConfig::default();
        let service: StreamableHttpService<MeteredServer, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(server.clone()),
                Default::default(),
                config.clone(),
            );
        let router = axum::Router::new().nest_service("/mcp", service);
        // 空いているポートを使う(動いている Glaux の窓口と重ならない)
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("MCP サーバーのポートを開けません")?;
        let port = listener.local_addr()?.port();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(HttpServer {
            url: format!("http://127.0.0.1:{port}/mcp"),
            config,
            task,
        })
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        // 残っている接続(セッション)も終わらせ、曲を手放させる
        self.config.cancellation_token.cancel();
        self.task.abort();
    }
}
