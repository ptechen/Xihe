//! MCP 客户端。一个会话串行发送请求，取消或断线时丢弃在途连接，绝不重放。
mod catalog;
mod http;
mod transport;
use super::{Program, invalid};
use crate::{
    Tool, ToolContext, ToolOutcome, ToolRegistry,
    agent_llm::{ToolCall, ToolDescriptor},
};
pub use catalog::{McpItem, McpKind};
pub use http::McpHttp;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, timeout},
};
pub use transport::McpProgress;
use transport::{Events, StdioSession};

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX: usize = 256 * 1024;
type Catalog = BTreeMap<(McpKind, String), McpItem>;
enum Source {
    Local(Program),
    Http(McpHttp),
}
enum Wire {
    Local(StdioSession),
    Http(http::HttpSession),
}

struct Session {
    wire: Wire,
    events: Arc<Events>,
    version: String,
    capabilities: Value,
    next: u64,
    last_activity: Instant,
}

// Only matched RPC errors are recoverable. A parser or transport may also
// return InvalidData and must never be mistaken for a complete response.
#[derive(Debug)]
struct RpcError(i64);
impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MCP JSON-RPC {}", self.0)
    }
}
impl std::error::Error for RpcError {}
impl RpcError {
    fn code(err: &io::Error) -> Option<i64> {
        err.get_ref()?.downcast_ref::<Self>().map(|e| e.0)
    }
}

impl Source {
    fn limit(&self) -> Duration {
        match self {
            Self::Local(p) => p.limit,
            Self::Http(h) => h.limit(),
        }
    }
    async fn start(
        &self,
        progress: &watch::Sender<McpProgress>,
        modern: bool,
    ) -> io::Result<(Session, Catalog)> {
        timeout(self.limit(), async {
            let events = Arc::new(Events {
                changed: false.into(),
                token: 0.into(),
                progress: progress.clone(),
            });
            let wire = match self {
                Self::Local(p) => Wire::Local(StdioSession::start(p, events.clone())?),
                Self::Http(h) => Wire::Http(http::HttpSession::new(h)?),
            };
            let mut session = Session {
                wire,
                events,
                next: 0,
                last_activity: Instant::now(),
                version: String::new(),
                capabilities: Value::Null,
            };
            session.initialize(modern).await?;
            let catalog = session.catalog().await?;
            Ok((session, catalog))
        })
        .await
        .map_err(|_| invalid("MCP handshake timeout"))?
    }
}

impl Session {
    async fn initialize(&mut self, modern: bool) -> io::Result<()> {
        // Do not try a second handshake after an ambiguous transport failure.
        // Some modern-only servers explicitly reject the legacy initialize method.
        let mut hello = None;
        if !modern {
            let params =
                json!({"protocolVersion":LEGACY[0],"clientInfo":Self::info(),"capabilities":{}});
            match self.request("initialize", params).await {
                Ok(result) => {
                    self.version = result["protocolVersion"]
                        .as_str()
                        .filter(|v| LEGACY.contains(v))
                        .ok_or_else(|| invalid("unsupported MCP revision"))?
                        .to_string();
                    self.exchange(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                        .await?;
                    hello = Some(result);
                }
                Err(e)
                    if matches!(RpcError::code(&e), Some(-32601 | -32022))
                        || e.to_string() == "MCP HTTP 400" => {}
                Err(e) => return Err(e),
            }
        }
        let hello = match hello {
            Some(v) => v,
            None => {
                self.version = MODERN.into();
                let result = self.request("server/discover", json!({})).await?;
                if !result["supportedVersions"]
                    .as_array()
                    .is_some_and(|vs| vs.iter().any(|v| v == MODERN))
                {
                    return Err(invalid("unsupported MCP discovery revision"));
                }
                result
            }
        };
        if !["tools", "resources", "prompts"]
            .iter()
            .any(|k| hello["capabilities"][k].is_object())
        {
            return Err(invalid("missing MCP capabilities"));
        }
        self.capabilities = hello["capabilities"].clone();
        Ok(())
    }
    fn info() -> Value {
        json!({"name":"xihe","version":env!("CARGO_PKG_VERSION")})
    }

    async fn exchange(&mut self, msg: &Value) -> io::Result<Value> {
        match &mut self.wire {
            Wire::Local(s) => s.exchange(msg).await,
            Wire::Http(h) => h.exchange(msg, &self.version, &self.events).await,
        }
    }

    async fn request(&mut self, method: &str, mut params: Value) -> io::Result<Value> {
        self.next += 1;
        self.events.token.store(self.next, Ordering::Release);
        if self.version == MODERN {
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":MODERN,
                "io.modelcontextprotocol/clientInfo":Self::info(), "io.modelcontextprotocol/clientCapabilities":{}});
        }
        if matches!(method, "tools/call" | "resources/read" | "prompts/get") {
            params["_meta"]["progressToken"] = json!(self.next);
        }
        let mut v = self
            .exchange(&json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
            .await?;
        self.events.token.store(0, Ordering::Release);
        self.last_activity = Instant::now();
        if v["jsonrpc"] != "2.0"
            || v["id"] != self.next
            || v.get("method").is_some()
            || v.get("error").is_some() == v.get("result").is_some()
        {
            return Err(invalid("unexpected MCP reply"));
        }
        if let Some(code) = v["error"]["code"].as_i64() {
            // A correlated RPC error completes this request. Keep the session usable.
            return Err(io::Error::other(RpcError(code)));
        }
        if !v["result"].is_object() {
            return Err(invalid("invalid MCP result"));
        }
        Ok(v["result"].take())
    }
}

/// 只允许调用宿主明确注册的项目。重连会重新核对目录。
pub struct McpClient {
    source: Source,
    version: String,
    catalog: Catalog,
    progress: watch::Sender<McpProgress>,
    session: Mutex<Option<Session>>,
}

impl McpClient {
    /// 通过 stdio 启动本机服务，使用 initialize 协商协议版本。
    pub async fn connect(program: Program) -> io::Result<Arc<Self>> {
        Self::open(Source::Local(program), false).await
    }
    /// 通过 Streamable HTTP 连接固定地址。
    pub async fn connect_http(http: McpHttp) -> io::Result<Arc<Self>> {
        Self::open(Source::Http(http), false).await
    }
    /// 直接通过 server/discover 接入采用逐请求版本信息的服务。
    pub async fn discover(program: Program) -> io::Result<Arc<Self>> {
        Self::open(Source::Local(program), true).await
    }
    /// 使用逐请求版本信息接入 Streamable HTTP。
    pub async fn discover_http(http: McpHttp) -> io::Result<Arc<Self>> {
        Self::open(Source::Http(http), true).await
    }
    async fn open(source: Source, modern: bool) -> io::Result<Arc<Self>> {
        let (progress, _) = watch::channel(McpProgress::default());
        let (session, catalog) = source.start(&progress, modern).await?;
        Ok(Arc::new(Self {
            source,
            version: session.version.clone(),
            catalog,
            progress,
            session: Mutex::new(Some(session)),
        }))
    }
    /// 协商的版本。
    pub fn version(&self) -> &str {
        &self.version
    }
    /// 订阅最近一次请求的进度。
    pub fn progress(&self) -> watch::Receiver<McpProgress> {
        self.progress.subscribe()
    }
    /// 包含资源与提示模板的完整目录。
    pub fn items(&self) -> impl Iterator<Item = &McpItem> {
        self.catalog.values()
    }
    /// 工具定义，保持原有 API。
    pub fn descriptors(&self) -> impl Iterator<Item = &ToolDescriptor> {
        self.items()
            .filter(|v| v.kind == McpKind::Tool)
            .map(|v| &v.descriptor)
    }
    /// 将远端工具映射到本地别名。只读信任只能由宿主指定。
    pub fn register(
        self: &Arc<Self>,
        registry: &mut ToolRegistry,
        remote: &str,
        alias: &str,
        trusted_readonly: bool,
    ) -> io::Result<()> {
        self.register_item(registry, McpKind::Tool, remote, alias, trusted_readonly)
    }
    /// 将指定工具、单一资源或提示模板注册为模型可调用的函数。
    pub fn register_item(
        self: &Arc<Self>,
        registry: &mut ToolRegistry,
        kind: McpKind,
        remote: &str,
        alias: &str,
        trusted_readonly: bool,
    ) -> io::Result<()> {
        if registry.contains(alias) || crate::Skill::sequence([alias]).is_none() {
            return Err(invalid("invalid MCP alias"));
        }
        let item = self
            .catalog
            .get(&(kind, remote.into()))
            .ok_or_else(|| invalid("unknown MCP item"))?;
        let mut descriptor = item.descriptor.clone();
        descriptor.name = alias.into();
        registry.register(Remote {
            client: self.clone(),
            descriptor,
            key: (kind, remote.into()),
            trusted_readonly,
        });
        Ok(())
    }
    /// 仅在版本和完整目录一致时恢复连接。不会重试已发出的请求。
    pub async fn reconnect(&self) -> io::Result<()> {
        let mut guard = self.session.lock().await;
        guard.take();
        *guard = Some(self.reopen().await?);
        Ok(())
    }

    async fn reopen(&self) -> io::Result<Session> {
        let (s, catalog) = self
            .source
            .start(&self.progress, self.version == MODERN)
            .await?;
        if catalog != self.catalog || s.version != self.version {
            return Err(invalid("MCP catalog changed"));
        }
        Ok(s)
    }

    /// 在下一次新调用前检查闲置会话。仅空闲断线或心跳失败会触发自动重连。
    /// 在途调用被取消后仍需宿主先对账，再显式重连。
    pub async fn check_idle(&self, idle: Duration) -> io::Result<bool> {
        let mut guard = self.session.lock().await;
        let mut s = guard.take().ok_or_else(|| invalid("MCP disconnected"))?;
        let closed = matches!(&s.wire,Wire::Local(w) if w.closed());
        let mut reconnect = closed;
        if !closed && s.last_activity.elapsed() >= idle && s.version != MODERN {
            reconnect = match timeout(self.source.limit(), s.request("ping", json!({}))).await {
                Ok(Ok(_)) => false,
                Ok(Err(e)) if RpcError::code(&e) == Some(-32601) => false,
                _ => true,
            };
        }
        if reconnect {
            drop(s);
            s = self.reopen().await?;
        }
        *guard = Some(s);
        Ok(reconnect)
    }
    /// 发送心跳，超时后关闭失效连接。
    pub async fn ping(&self) -> io::Result<()> {
        self.call("ping", json!({})).await.map(|_| ())
    }

    async fn call(&self, method: &str, params: Value) -> io::Result<Value> {
        timeout(self.source.limit(), async {
            let mut guard = self.session.lock().await;
            let mut s = guard.take().ok_or_else(|| invalid("MCP disconnected"))?;
            if s.events.changed.swap(false, Ordering::AcqRel) {
                let catalog = s.catalog().await?;
                if self
                    .catalog
                    .iter()
                    .any(|(k, item)| catalog.get(k) != Some(item))
                    || s.events.changed.load(Ordering::Acquire)
                {
                    return Err(invalid("MCP catalog changed"));
                }
            }
            let result = s.request(method, params).await;
            if result.is_ok() || result.as_ref().is_err_and(|e| RpcError::code(e).is_some()) {
                *guard = Some(s);
            }
            result
        })
        .await
        .map_err(|_| invalid("MCP timeout"))?
    }
}
struct Remote {
    client: Arc<McpClient>,
    descriptor: ToolDescriptor,
    key: (McpKind, String),
    trusted_readonly: bool,
}
#[async_trait::async_trait]
impl Tool for Remote {
    fn descriptor(&self) -> ToolDescriptor {
        self.descriptor.clone()
    }
    fn readonly(&self) -> bool {
        self.trusted_readonly
    }
    fn requires_approval(&self) -> bool {
        !self.trusted_readonly
    }
    async fn run(&self, _: &ToolContext, c: &ToolCall) -> ToolOutcome {
        let item = &self.client.catalog[&self.key];
        let Ok((method, params)) = item.request(&c.arguments) else {
            return ToolOutcome::refused("invalid MCP arguments");
        };
        match self.client.call(method, params).await {
            Ok(reply) => item.outcome(reply).unwrap_or_else(|_| {
                ToolOutcome::error("invalid MCP result; reconcile before retry")
            }),
            Err(e) if RpcError::code(&e).is_some() => ToolOutcome::error(e.to_string()),
            Err(e) if e.to_string() == "MCP catalog changed" => {
                ToolOutcome::refused("MCP catalog changed")
            }
            Err(_) => {
                ToolOutcome::error("MCP request failed or outcome unknown; reconcile before retry")
            }
        }
    }
}
