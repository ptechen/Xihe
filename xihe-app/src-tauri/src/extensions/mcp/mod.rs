//! Per-job MCP sessions. Credentials stay in the service process.
mod config;
mod oauth;
#[cfg(test)]
mod tests;
use super::*;
use crate::shared::{Connections, McpReport, McpServer, RemoteTool};
pub(super) use config::Credentials;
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

pub(crate) struct Route {
    pub label: String,
    pub automatic: bool,
    pub read_only: bool,
    pub client: Arc<McpClient>,
}

impl RemoteTool {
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
    pub(crate) fn alias(&self, server: &str) -> String {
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

impl Connections {
    pub(crate) fn validate_mcp(&self) -> Result<()> {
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
    pub(crate) async fn inspect_mcp(&self, s: &McpServer) -> Result<McpReport> {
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
    pub(crate) fn route(&self, alias: &str) -> Option<&Route> {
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

    pub(crate) async fn bind_mcp(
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
