use super::*;
use serde::Deserialize;
use std::collections::BTreeMap;
use xihe_ecs_agent::agent_tasks::{McpHttp, Program};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    #[serde(rename = "type")]
    transport: String,
    entry: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    #[serde(alias = "serverUrl")]
    url: String,
    headers: BTreeMap<String, String>,
    client_id: String,
    scope: String,
    port: u16,
    modern: bool,
}

#[derive(Deserialize)]
struct Import {
    #[serde(rename = "mcpServers")]
    servers: BTreeMap<String, Config>,
}

#[derive(Clone, Default)]
pub(super) struct Secrets {
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub grant: Option<Arc<tokio::sync::Mutex<oauth::Grant>>>,
}

#[derive(Clone, Default)]
pub(crate) struct Credentials(Arc<Mutex<HashMap<String, (String, Secrets)>>>);

impl Credentials {
    fn key(s: &McpServer) -> String {
        json!([
            s.name,
            s.entry,
            s.command,
            s.args,
            s.url,
            s.client_id,
            s.scope,
            s.port,
            s.modern
        ])
        .to_string()
    }
    pub(super) fn put(&self, s: &mut McpServer, value: Secrets) -> Result<()> {
        let mut cache = self.0.lock().map_err(|_| "MCP 凭据不可用")?;
        if cache.len() >= 128 {
            return Err("临时凭据过多，请清除不用的凭据".into());
        }
        s.credential = Uuid::new_v4().to_string();
        cache.insert(s.credential.clone(), (Self::key(s), value));
        Ok(())
    }
    pub(super) fn get(&self, s: &McpServer) -> Result<Secrets> {
        if s.credential.is_empty() {
            return Ok(Secrets::default());
        }
        self.0
            .lock()
            .map_err(|_| "MCP 凭据不可用")?
            .get(&s.credential)
            .filter(|(k, _)| *k == Self::key(s))
            .map(|(_, v)| v.clone())
            .ok_or_else(|| "临时凭据已失效，请重新授权或导入配置".into())
    }
}

pub(super) trait ValidateServer {
    fn check(&self) -> Result<()>;
}

impl ValidateServer for McpServer {
    fn check(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 64
            || self.name.chars().any(char::is_control)
            || [
                self.url.is_empty(),
                self.command.is_empty(),
                self.entry.is_empty(),
            ]
            .iter()
            .filter(|v| !**v)
            .count()
                != 1
            || self.args.len() > 64
            || self.args.iter().any(|s| s.len() > 4096 || s.contains('\0'))
            || self.entry.len() > 4096
            || self.command.len() > 4096
            || self.url.len() > 4096
            || (self.command.is_empty() && (!self.args.is_empty() || self.trusted))
            || (self.url.is_empty()
                && (!self.client_id.is_empty() || !self.scope.is_empty() || self.port != 0))
        {
            return Err("请填写唯一的 MCP 名称和一种连接方式".into());
        }
        if !self.url.is_empty() {
            McpHttp::new(&self.url, LIMIT)
                .map_err(|_| "仅支持无凭据、无查询参数的 HTTPS 或回环 HTTP")?;
        }
        Ok(())
    }
}

impl Market {
    /// Discard cached credentials for a removed binding.
    pub fn forget_mcp(&self, id: &str) -> Result<()> {
        self.mcp.0.lock().map_err(|_| "MCP 凭据不可用")?.remove(id);
        Ok(())
    }
    /// Parse server definitions, retaining credentials only in the current process.
    pub fn import_mcp(&self, raw: &str) -> Result<Vec<McpServer>> {
        if raw.len() > 128000 {
            return Err("MCP 配置超过 128 KB".into());
        }
        let doc: Import =
            serde_json::from_str(raw).map_err(|_| "请检查 mcpServers JSON、传输方式和字段")?;
        if !(1..=8).contains(&doc.servers.len()) {
            return Err("每组支持 1 至 8 个 MCP 服务".into());
        }
        let mut pending = vec![];
        for (name, c) in doc.servers {
            let s = McpServer {
                name,
                entry: c.entry,
                command: c.command,
                args: c.args,
                url: c.url,
                client_id: c.client_id,
                scope: c.scope,
                port: c.port,
                modern: c.modern,
                ..Default::default()
            };
            s.check()?;
            if !matches!(
                c.transport.as_str(),
                "" | "stdio" | "http" | "streamable-http" | "streamableHttp"
            ) || (!c.transport.is_empty() && (c.transport == "stdio") != s.url.is_empty())
                || (!c.env.is_empty() && s.command.is_empty())
                || (!c.headers.is_empty() && s.url.is_empty())
                || (!s.client_id.is_empty() && !c.headers.is_empty())
            {
                return Err("连接类型与配置不匹配，OAuth 和自定义请求头请分开使用".into());
            }
            pending.push((
                s,
                Secrets {
                    env: c.env,
                    headers: c.headers,
                    grant: None,
                },
            ));
        }
        pending
            .into_iter()
            .map(|(mut s, secret)| {
                if !secret.headers.is_empty() || !secret.env.is_empty() {
                    self.mcp.put(&mut s, secret)?;
                }
                Ok(s)
            })
            .collect()
    }

    pub(super) async fn open_mcp(&self, s: &McpServer) -> Result<Arc<McpClient>> {
        s.check()?;
        if !s.entry.is_empty() {
            return self.sandbox_server(&s.entry, s.modern).await;
        }
        let secrets = self.mcp.get(s)?;
        let client = if !s.url.is_empty() {
            if !s.client_id.is_empty() && s.credential.is_empty() {
                return Err("请先完成 OAuth 授权".into());
            }
            let mut cfg = McpHttp::new(&s.url, LIMIT).map_err(|_| "地址无效")?;
            if let Some(grant) = secrets.grant {
                let bearer = grant.lock().await.bearer().await?;
                cfg = cfg
                    .with_header("Authorization", &bearer)
                    .map_err(|_| "无效的 OAuth 凭据")?;
            }
            for (k, v) in secrets.headers {
                cfg = cfg
                    .with_header(&k, &v)
                    .map_err(|_| "请求头仅支持 Authorization、Api-Key 和自定义 X- 字段")?;
            }
            if s.modern {
                McpClient::discover_http(cfg).await
            } else {
                McpClient::connect_http(cfg).await
            }
        } else {
            if !s.trusted || cfg!(any(target_os = "android", target_os = "ios")) {
                return Err("运行本机命令需单独确认宿主权限".into());
            }
            let path = if Path::new(&s.command).is_absolute() {
                PathBuf::from(&s.command)
            } else {
                binary(&s.command).ok_or("找不到本机程序，请填写绝对路径")?
            };
            let mut env = secrets.env;
            env.entry("PATH".into())
                .or_insert_with(|| search_path().to_string_lossy().into_owned());
            let p = Program::new(path, s.args.clone(), LIMIT)
                .and_then(|p| p.with_env(env))
                .map_err(|_| "请检查程序、参数及环境变量")?;
            if s.modern {
                McpClient::discover(p).await
            } else {
                McpClient::connect(p).await
            }
        };
        client.map_err(|e| match e.to_string().as_str() {
            "MCP HTTP 401" | "MCP HTTP 403" => "服务拒绝访问，请核对凭据或重新授权".into(),
            "MCP handshake timeout" => "MCP 握手超时".into(),
            msg if msg.starts_with("MCP HTTP ") || msg.starts_with("MCP JSON-RPC ") => msg.into(),
            _ => "MCP 握手失败，请检查启动参数、服务地址及协议版本".into(),
        })
    }
}
