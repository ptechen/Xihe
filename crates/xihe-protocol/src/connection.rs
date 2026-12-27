//! Tool permissions, MCP configuration and channel delivery.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentWriteScope {
    Off,
    #[default]
    Own,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationScope {
    Off,
    #[default]
    #[serde(alias = "ask")]
    Automatic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatFileScope {
    #[default]
    Ask,
    Own,
    All,
}

fn chat_file_scope<'de, D: serde::Deserializer<'de>>(de: D) -> Result<ChatFileScope, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Scope(ChatFileScope),
        Legacy(bool),
    }
    Ok(match Saved::deserialize(de)? {
        Saved::Scope(scope) => scope,
        Saved::Legacy(true) => ChatFileScope::All,
        Saved::Legacy(false) => ChatFileScope::Ask,
    })
}

/// An agent’s tool bindings and permission settings.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Connections {
    #[serde(
        alias = "manage_agents",
        alias = "all_workspaces",
        deserialize_with = "chat_file_scope"
    )]
    pub chat_files: ChatFileScope,
    pub agent_writes: AgentWriteScope,
    pub delegation: DelegationScope,
    /// Allow this agent/model's own external tools on dynamically delegated tasks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub delegated_tools: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub file_roots: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<McpServer>,
    pub nodes: Vec<String>,
    pub entry: String,
    pub tools: Vec<RemoteTool>,
    pub search: String,
    pub page: String,
    pub steps: String,
    pub desktop: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RemoteTool {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub automatic: bool,
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct McpServer {
    pub name: String,
    pub entry: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub credential: String,
    pub client_id: String,
    pub scope: String,
    pub port: u16,
    pub modern: bool,
    pub trusted: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    pub tools: Vec<RemoteTool>,
}

impl Connections {
    /// Include the legacy single-server configuration before named servers.
    pub fn mcp_servers(&self) -> Vec<McpServer> {
        let mut servers = self.servers.clone();
        if !self.entry.is_empty() || !self.tools.is_empty() {
            let mut tools = self.tools.clone();
            for tool in &mut tools {
                tool.automatic = true;
            }
            servers.insert(
                0,
                McpServer {
                    name: "local".into(),
                    entry: self.entry.clone(),
                    tools,
                    enabled: true,
                    ..Default::default()
                },
            );
        }
        servers
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct McpReport {
    pub version: String,
    pub items: Vec<RemoteTool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChannelInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub primary: bool,
    pub agent: String,
    pub model: String,
    pub service: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RemoteGrant {
    #[serde(default)]
    pub profile: String,
    pub route: String,
    pub agent: String,
    pub model: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Delivery {
    pub id: String,
    pub route: String,
    pub status: String,
    pub task: String,
    pub service: String,
    pub created: u64,
    pub attempts: u32,
    #[serde(default)]
    pub receipt: String,
}
