//! Standalone Xihe Web workspace. All assets and inference routes share one loopback service.
mod catalog;
mod store;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use catalog::{Agent, ModelEdit, discover, discover_native};
use futures::StreamExt;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use store::{Route, Run, Store};
use xihe_ecs_agent::agent_llm::{FinishReason, LlmError, TokenUsage};

#[derive(Debug, Clone, Copy)]
struct Error(&'static str);
type Result<T> = std::result::Result<T, Error>;

impl From<xihe_sqlite::Error> for Error {
    fn from(_: xihe_sqlite::Error) -> Self {
        Self("无法写入或读取会话，请检查数据库权限和占用情况")
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self("工作台数据格式错误")
    }
}
impl From<LlmError> for Error {
    fn from(e: LlmError) -> Self {
        Self(match e.root() {
            LlmError::Auth { .. } => "服务拒绝访问，请检查密钥",
            LlmError::RateLimited { .. } => "请求过多，请稍后重试",
            LlmError::Api { status: 404, .. } => "找不到服务路径或模型 ID",
            LlmError::Api { .. } => "模型拒绝请求，请检查模型 ID、流式设置和上下文长度",
            LlmError::Timeout { .. } => "模型响应超时",
            LlmError::Decode { .. } => "响应格式不兼容，请检查模型的流式设置",
            _ => "无法连接模型，请检查地址和服务状态",
        })
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, Json(json!({"error":self.0}))).into_response()
    }
}

fn id() -> String {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("system randomness");
    format!("{:032x}", u128::from_be_bytes(bytes))
}

#[derive(Clone)]
struct Workspace(Arc<Mutex<Store>>);
impl Workspace {
    fn lock(&self) -> Result<MutexGuard<'_, Store>> {
        self.0.lock().map_err(|_| Error("工作台已停止，请重新启动"))
    }

    // Retain partial text for inspection, but only complete text can enter history.
    fn check_text(reason: Option<FinishReason>, has_calls: bool) -> Result<()> {
        if reason.is_some_and(FinishReason::is_incomplete) {
            return Err(Error("模型输出被截断、过滤或中止，未加入后续对话"));
        }
        if has_calls || reason == Some(FinishReason::ToolCalls) {
            return Err(Error("当前对话不支持模型请求的工具调用"));
        }
        Ok(())
    }

    async fn generate(&self, run: &Run) -> Result<TokenUsage> {
        let mut tokens = TokenUsage::default();
        if run.stream {
            let mut stream = run.provider.stream(&run.request).await?;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                if let Some(usage) = chunk.usage {
                    tokens = usage;
                }
                self.lock()?.append(&run.id, &chunk.text)?;
                Self::check_text(chunk.finish_reason, !chunk.tool_calls.is_empty())?;
            }
        } else {
            let reply = run.provider.generate(&run.request).await?;
            self.lock()?.append(&run.id, &reply.content)?;
            Self::check_text(reply.finish_reason, reply.calls_tools())?;
            tokens = reply.usage;
        }
        Ok(tokens)
    }

    fn send(&self, room: String, text: String, routes: Vec<Route>) -> Result<String> {
        let mut store = self.lock()?;
        let (room, runs) = store.prepare(room, text, routes)?;
        for run in runs {
            let key = run.id.clone();
            let app = self.clone();
            let task = tokio::spawn(async move {
                let outcome = tokio::time::timeout(Duration::from_secs(300), app.generate(&run))
                    .await
                    .unwrap_or(Err(Error("生成超过 5 分钟")));
                if let Ok(mut store) = app.lock() {
                    let _ = store.finish(&run.id, Some(outcome));
                }
            });
            store.begin(&room, key, task.abort_handle());
        }
        Ok(room)
    }
}

#[derive(Deserialize)]
struct View {
    #[serde(default)]
    room: String,
}
async fn state(State(app): State<Workspace>, Query(view): Query<View>) -> Result<Json<Value>> {
    Ok(Json(app.lock()?.state(&view.room)?))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Theme {
        dark: bool,
    },
    Snippet {
        snippet: catalog::Snippet,
    },
    ForgetSnippet {
        id: String,
    },
    Agent {
        agent: Agent,
    },
    Model(ModelEdit),
    Remove {
        id: String,
        model: bool,
    },
    Discover {
        port: u16,
    },
    AnthropicModels {
        base: String,
        secret: Option<String>,
        bearer: bool,
    },
    Send {
        room: String,
        text: String,
        routes: Vec<Route>,
    },
    Stop {
        id: String,
    },
    Room {
        id: String,
        op: String,
        #[serde(default)]
        value: String,
    },
}
async fn action(State(app): State<Workspace>, Json(action): Json<Action>) -> Result<Json<Value>> {
    let mut result = json!({});
    match action {
        Action::Theme { dark } => app.lock()?.update(|c| {
            c.dark = Some(dark);
            Ok(())
        })?,
        Action::Snippet { snippet } => app.lock()?.update(|c| c.save_snippet(snippet))?,
        Action::ForgetSnippet { id } => app.lock()?.update(|c| {
            c.snippets.retain(|s| s.id != id);
            Ok(())
        })?,
        Action::Discover { port } => result["names"] = json!(discover(port).await?),
        Action::AnthropicModels {
            base,
            secret,
            bearer,
        } => result["names"] = json!(discover_native(base, secret, bearer).await?),
        Action::Agent { agent } => {
            result["id"] = json!(app.lock()?.update(|c| c.save_agent(agent))?)
        }
        Action::Model(edit) => result["id"] = json!(app.lock()?.update(|c| c.save_model(edit))?),
        Action::Remove { id, model } => app.lock()?.update(|c| c.remove(&id, model))?,
        Action::Send { room, text, routes } => result["id"] = json!(app.send(room, text, routes)?),
        Action::Stop { id } => app.lock()?.finish(&id, None)?,
        Action::Room { id, op, value } => app.lock()?.room_action(&id, &op, &value)?,
    }
    Ok(Json(result))
}

async fn protect(State(bearer): State<String>, req: Request, next: Next) -> Response {
    if req.uri().path().starts_with("/api/")
        && req
            .headers()
            .get(header::AUTHORIZATION)
            .map(HeaderValue::as_bytes)
            != Some(bearer.as_bytes())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'; img-src 'self' data:; style-src 'self' 'unsafe-inline'"));
    res
}

fn routes(store: Store, token: &str) -> Router {
    Router::new()
        .route("/", get(async || Html(include_str!("web/index.html"))))
        .route(
            "/workspace.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("web/workspace.css"),
                )
            }),
        )
        .route(
            "/workspace.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("web/workspace.js"),
                )
            }),
        )
        .route("/api/state", get(state))
        .route("/api/action", post(action))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(middleware::from_fn_with_state(
            format!("Bearer {token}"),
            protect,
        ))
        .with_state(Workspace(Arc::new(Mutex::new(store))))
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut db = PathBuf::from("xihe-workspace.sqlite");
    let mut port = 0_u16;
    let mut probe = None;
    let invalid = Error("请使用 --db PATH、--port PORT 或 --discover PORT");
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            println!("xihe-workbench [--db PATH] [--port PORT] [--discover LOCAL_MODEL_PORT]");
            return Ok(());
        }
        let value = args.next().ok_or(invalid)?;
        match flag.as_str() {
            "--db" => db = value.into(),
            "--port" => port = value.parse().map_err(|_| invalid)?,
            "--discover" => probe = Some(value.parse::<u16>().map_err(|_| invalid)?),
            _ => return Err(invalid),
        }
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|_| Error("无法绑定工作台端口"))?;
    let addr = listener
        .local_addr()
        .map_err(|_| Error("无法获取本地地址"))?;
    let fresh = !db.exists();
    let mut store = Store::open(&db)?;
    if fresh
        && let Some(port) = probe
        && let Ok(names) = discover(port).await
    {
        store.update(|c| {
            for name in names {
                let _ = c.save_model(ModelEdit {
                    name,
                    base: format!("http://127.0.0.1:{port}/v1"),
                    stream: true,
                    ..Default::default()
                });
            }
            Ok(())
        })?;
    }
    let token = id() + &id();
    println!("http://{addr}/#{token}");
    std::io::stdout()
        .flush()
        .map_err(|_| Error("无法输出地址"))?;
    axum::serve(listener, routes(store, &token))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|_| Error("服务已停止"))
}

#[cfg(test)]
mod tests;
