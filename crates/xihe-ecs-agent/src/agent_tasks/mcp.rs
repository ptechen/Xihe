//! 串行 stdio MCP 子集。等待中取消会丢弃连接，避免迟到响应错配下一次请求。
use super::{Program, invalid};
use crate::{
    Tool, ToolContext, ToolOutcome, ToolRegistry,
    agent_llm::{ToolCall, ToolDescriptor},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, process::Stdio, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    sync::Mutex,
    time::timeout,
};
const VERSION: &str = "2025-06-18";
const MAX: usize = 256 * 1024;
struct Session {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _child: Child,
    _dir: tempfile::TempDir,
    next: u64,
}
type Catalog = BTreeMap<String, ToolDescriptor>;
impl Session {
    async fn send(&mut self, message: Value) -> io::Result<()> {
        let mut data = serde_json::to_vec(&message)?;
        if data.len() >= MAX {
            return Err(invalid("MCP request too large"));
        }
        data.push(b'\n');
        self.input.write_all(&data).await?;
        self.input.flush().await
    }
    async fn request(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.next += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
            .await?;
        for _ in 0..32 {
            let mut buf = Vec::new();
            (&mut self.output)
                .take(MAX as u64)
                .read_until(b'\n', &mut buf)
                .await?;
            if buf.last() != Some(&b'\n') {
                return Err(invalid("incomplete MCP response"));
            }
            let mut v: Value = serde_json::from_slice(&buf)?;
            if v["jsonrpc"] != "2.0" {
                return Err(invalid("invalid JSON-RPC version"));
            }
            if v.get("id").is_none()
                && v["method"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("notifications/"))
            {
                if v["method"] == "notifications/tools/list_changed" {
                    return Err(invalid("MCP catalog changed"));
                }
                continue;
            }
            if v["id"] != self.next
                || v.get("method").is_some()
                || v.get("error").is_some()
                || !v["result"].is_object()
            {
                return Err(invalid("unexpected MCP reply"));
            }
            return Ok(v["result"].take());
        }
        Err(invalid("MCP notification limit"))
    }

    async fn start(program: &Program) -> io::Result<(Self, Catalog)> {
        let dir = tempfile::tempdir()?;
        let mut child = program.command(dir.path()).stdin(Stdio::piped()).spawn()?;
        let mut s = Session {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            _child: child,
            _dir: dir,
            next: 0,
        };
        let hello = s
            .request(
                "initialize",
                json!({
                    "protocolVersion": VERSION,
                    "clientInfo": {"name":"xihe","version":env!("CARGO_PKG_VERSION")},
                    "capabilities": {}
                }),
            )
            .await?;
        if hello["protocolVersion"] != VERSION || !hello["capabilities"]["tools"].is_object() {
            return Err(invalid("MCP tools unsupported"));
        }
        s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        let mut catalog = Catalog::new();
        let mut params = json!({});
        for _ in 0..16 {
            let page = s.request("tools/list", params).await?;
            for d in page["tools"]
                .as_array()
                .ok_or_else(|| invalid("missing tools"))?
            {
                let name = d["name"]
                    .as_str()
                    .ok_or_else(|| invalid("missing tool name"))?;
                if catalog.len() >= 256
                    || d["inputSchema"]["type"] != "object"
                    || catalog.contains_key(name)
                {
                    return Err(invalid("invalid or duplicate MCP tool"));
                }
                catalog.insert(
                    name.to_owned(),
                    ToolDescriptor::new(name, d["description"].as_str().unwrap_or("MCP tool"))
                        .with_parameters(d["inputSchema"].clone()),
                );
            }
            if page["nextCursor"].is_null() {
                return Ok((s, catalog));
            }
            params = json!({"cursor":page["nextCursor"].as_str().ok_or_else(||invalid("invalid cursor"))?});
        }
        Err(invalid("too many MCP pages"))
    }
}

/// 宿主启动一个服务，显式选择需要的工具。失败后只有显式重新连接才恢复，调用不自动重试。
pub struct McpClient {
    program: Program,
    catalog: Catalog,
    session: Mutex<Option<Session>>,
}
impl McpClient {
    /// 初始化并读取分页工具清单。
    pub async fn connect(program: Program) -> io::Result<Arc<Self>> {
        let (session, catalog) = timeout(program.limit, Session::start(&program))
            .await
            .map_err(|_| invalid("MCP handshake timeout"))??;
        Ok(Arc::new(Self {
            program,
            catalog,
            session: Mutex::new(Some(session)),
        }))
    }
    /// 供宿主审查的工具定义。
    pub fn descriptors(&self) -> impl Iterator<Item = &ToolDescriptor> {
        self.catalog.values()
    }
    /// 将远端名称映射到没有冲突的本地名。只有宿主可以指定可信只读工具。
    pub fn register(
        self: &Arc<Self>,
        registry: &mut ToolRegistry,
        remote: &str,
        alias: &str,
        trusted_readonly: bool,
    ) -> io::Result<()> {
        if registry.contains(alias) || crate::Skill::sequence([alias]).is_none() {
            return Err(invalid("invalid MCP alias"));
        }
        let mut descriptor = self
            .catalog
            .get(remote)
            .ok_or_else(|| invalid("unknown MCP tool"))?
            .clone();
        descriptor.name = alias.to_owned();
        registry.register(Remote {
            client: self.clone(),
            descriptor,
            remote: remote.into(),
            trusted_readonly,
        });
        Ok(())
    }
    /// 仅恢复清单未变的连接。外部写入的未知结果须先对账。
    pub async fn reconnect(&self) -> io::Result<()> {
        let mut guard = self.session.lock().await;
        guard.take();
        let (s, catalog) = timeout(self.program.limit, Session::start(&self.program))
            .await
            .map_err(|_| invalid("MCP reconnect timeout"))??;
        if catalog != self.catalog {
            return Err(invalid("MCP catalog changed"));
        }
        *guard = Some(s);
        Ok(())
    }
    async fn invoke(&self, name: &str, args: &Value) -> io::Result<ToolOutcome> {
        let mut guard = self.session.lock().await;
        let mut s = guard.take().ok_or_else(|| invalid("disconnected"))?;
        let reply = s
            .request("tools/call", json!({"name":name,"arguments":args}))
            .await?;
        let content = reply["content"]
            .as_array()
            .ok_or_else(|| invalid("missing result content"))?;
        let mut parts = Vec::new();
        for item in content {
            if item["type"] != "text" {
                return Err(invalid("unsupported MCP content"));
            }
            parts.push(
                item["text"]
                    .as_str()
                    .ok_or_else(|| invalid("missing text"))?,
            );
        }
        let mut text = parts.join("\n");
        if text.is_empty() && reply["structuredContent"].is_object() {
            text = reply["structuredContent"].to_string();
        }
        if reply.get("isError").is_some_and(|v| !v.is_boolean()) {
            return Err(invalid("invalid MCP status"));
        }
        *guard = Some(s);
        if reply["isError"] == true {
            return Ok(ToolOutcome::error(text));
        }
        Ok(ToolOutcome::ok(
            reply
                .get("structuredContent")
                .cloned()
                .unwrap_or_else(|| json!(text)),
            text,
        ))
    }
}
struct Remote {
    client: Arc<McpClient>,
    descriptor: ToolDescriptor,
    remote: String,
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
        match timeout(
            self.client.program.limit,
            self.client.invoke(&self.remote, &c.arguments),
        )
        .await
        {
            Ok(Ok(result)) => result,
            _ => {
                ToolOutcome::error("MCP request failed or outcome unknown; reconcile before retry")
            }
        }
    }
}
