//! Per-job MCP sessions. Credentials stay in the service process.
mod config;
mod media;
pub use media::{CollectMedia, take_media};
mod oauth;
#[cfg(test)]
mod tests;
use super::*;
use crate::shared::{Connections, McpReport, McpServer, RemoteTool};
pub(super) use config::Credentials;
use config::ValidateServer;
use sha2::{Digest, Sha256};
use xihe_ecs_agent::{
    ToolRegistry,
    agent_tasks::{McpClient, McpItem, McpKind},
};
const LIMIT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Bindings {
    pub registry: ToolRegistry,
    routes: HashMap<String, Route>,
}

/// The exact server session and operation bound to an alias.
pub struct Route {
    /// Display label for approval prompts.
    pub label: String,
    /// Whether the host has authorized automatic execution.
    pub automatic: bool,
    /// Whether the operation is classified as read-only.
    pub read_only: bool,
    /// Live MCP session.
    pub client: Arc<McpClient>,
}

/// Map discovered items to stored definitions and model-facing names.
pub trait McpTool {
    /// Pin a discovered definition with automatic execution disabled.
    fn from_item(item: &McpItem) -> Self;
    /// Verify a live item against the stored definition.
    fn matches(&self, item: &McpItem) -> bool;
    /// Derive a stable model-facing name scoped to the server.
    fn alias(&self, server: &str) -> String;
}

impl McpTool for RemoteTool {
    fn from_item(item: &McpItem) -> Self {
        let d = &item.descriptor;
        Self {
            kind: match item.kind {
                McpKind::Tool => "tool",
                McpKind::Resource => "resource",
                McpKind::Prompt => "prompt",
            }
            .into(),
            fingerprint: format!("{:x}", Sha256::digest(item.definition.to_string())),
            name: d.name.clone(),
            description: d.description.clone(),
            schema: d.parameters.clone(),
            automatic: false,
        }
    }
    fn matches(&self, item: &McpItem) -> bool {
        let d = Self::from_item(item);
        let old = self.kind.is_empty() && self.fingerprint.is_empty() && item.kind == McpKind::Tool;
        (old || (self.kind == d.kind && self.fingerprint == d.fingerprint))
            && self.name == d.name
            && self.schema == d.schema
            && self.description == d.description
    }
    fn alias(&self, server: &str) -> String {
        let kind = match self.kind.as_str() {
            "resource" => "resource_",
            "prompt" => "prompt_",
            _ => "",
        };
        let prefix = if server == "local" {
            String::new()
        } else {
            format!("{server}_")
        };
        let raw = format!("mcp_{prefix}{kind}{}", self.name);
        if raw.len() <= 64 && xihe_ecs_agent::Skill::sequence([&raw]).is_some() {
            return raw;
        }
        let stem: String = raw
            .chars()
            .take(46)
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        format!(
            "{stem}_{:.16}",
            format!("{:x}", Sha256::digest(raw.as_bytes()))
        )
    }
}

/// Validate the MCP subset of an agent connection.
pub trait McpConnections {
    /// Reject conflicting aliases or invalid transport settings.
    fn validate_mcp(&self) -> Result<()>;
}

impl McpConnections for Connections {
    fn validate_mcp(&self) -> Result<()> {
        let servers = self.mcp_servers();
        if servers.len() > 8 {
            return Err("每组最多 8 个 MCP 服务".into());
        }
        let mut aliases = std::collections::HashSet::new();
        for (i, s) in servers.iter().enumerate() {
            s.check()?;
            if servers[..i].iter().any(|p| p.name == s.name) {
                return Err("服务名称不能重复".into());
            }
            if !s.enabled {
                continue;
            }
            if !s.command.is_empty() && !s.trusted {
                return Err("请核对命令并确认宿主权限".into());
            }
            if !(1..=20).contains(&s.tools.len()) {
                return Err(format!("请为 {} 授权 1 至 20 个项目", s.name));
            }
            if s.tools.iter().any(|t| !aliases.insert(t.alias(&s.name))) {
                return Err("MCP 别名冲突，请更换服务名称".into());
            }
        }
        Ok(())
    }
}

impl Market {
    /// Inspect a server and return its advertised capabilities.
    pub async fn inspect_mcp(&self, s: &McpServer) -> Result<McpReport> {
        let client = self.open_mcp(s).await?;
        let items: Vec<_> = client.items().map(RemoteTool::from_item).collect();
        if items.is_empty() {
            return Err("服务未提供工具、资源或提示模板".into());
        }
        Ok(McpReport {
            items,
            version: client.version().into(),
        })
    }
}

impl Toolbox {
    /// Look up the current binding of a model-facing tool name.
    pub fn route(&self, alias: &str) -> Option<&Route> {
        self.extras.mcp.routes.get(alias)
    }

    fn attach(
        &mut self,
        client: Arc<McpClient>,
        server: &McpServer,
        interactive: bool,
    ) -> Result<()> {
        // Build the complete allowlist first. A partial failure must not expose any aliases.
        let mut registry = ToolRegistry::default();
        let mut routes = HashMap::new();
        for t in &server.tools {
            if !interactive && !t.automatic {
                continue;
            }
            let item = client
                .items()
                .find(|i| t.matches(i))
                .ok_or("定义已变化，请重新发现并授权")?;
            let alias = t.alias(&server.name);
            if self.descriptors.iter().any(|d| d.name == alias) {
                return Err("工具别名冲突".into());
            }
            client
                .register_item(&mut registry, item.kind, &t.name, &alias, false)
                .map_err(|_| "工具别名不可用")?;
            routes.insert(
                alias,
                Route {
                    label: format!("{} · {}", server.name, t.name),
                    automatic: t.automatic,
                    read_only: matches!(item.kind, McpKind::Resource | McpKind::Prompt),
                    client: client.clone(),
                },
            );
        }
        self.descriptors.extend(registry.descriptors());
        for name in registry.names() {
            if let Some(tool) = registry.unregister(&name) {
                self.extras.mcp.registry.register_arc(tool);
            }
        }
        self.extras.mcp.routes.extend(routes);
        Ok(())
    }

    /// Bind enabled servers, skipping unavailable ones only in tolerant mode.
    pub async fn bind_mcp(
        &mut self,
        market: &Market,
        c: &Connections,
        interactive: bool,
        tolerant: bool,
    ) -> Result<Vec<String>> {
        c.validate_mcp()?;
        let servers = c.mcp_servers();
        let enabled = servers
            .iter()
            .filter(|s| s.enabled && (interactive || s.tools.iter().any(|t| t.automatic)));
        let available = futures::future::join_all(
            enabled.map(|s| async move { (s, market.open_mcp(s).await) }),
        )
        .await;
        let mut log = vec![];
        for (s, result) in available {
            if let Err(e) = result.and_then(|client| self.attach(client, s, interactive)) {
                let message = format!("{} · 已跳过，{e}", s.name);
                if !tolerant {
                    return Err(message);
                }
                log.push(message);
            }
        }
        Ok(log)
    }
}
