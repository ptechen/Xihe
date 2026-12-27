//! Agent identity, model settings and Markdown documents.
use super::*;

/// Workspace identity, model selection and permissions for one agent.
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Avatar>,
    pub scene: Scene,
    pub id: String,
    pub name: String,
    /// Single directory component. The stable ID still owns history and grants.
    pub english_name: String,
    // Only read from older libraries. Cleared after migration to AGENTS.md.
    #[serde(rename = "prompt", skip_serializing_if = "Option::is_none")]
    pub legacy_prompt: Option<String>,
    pub model: String,
    // Derived from the agent's directories, also read once from legacy manifests.
    #[serde(skip)]
    pub skill_folders: Vec<SkillFolder>,
    pub addons: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<String, AddonBinding>,
}

/// Only folder metadata crosses IPC. A local package never becomes a global installation.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SkillFolder {
    pub folder: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub enabled: bool,
    pub issue: String,
    pub can_toggle: bool,
    pub reference: Option<String>,
    #[serde(skip)]
    pub local: Option<Addon>,
}

/// Presets can narrow an agent's grants, never grant additional tools.
#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scene {
    #[default]
    Standard,
    Knowledge,
    Isolated,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Avatar {
    Bot,
    Code,
    Research,
    Writing,
}

/// Provider settings without API credentials.
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub base: String,
    pub anthropic: bool,
    pub bearer: bool,
    pub fallback: String,
    pub stream: bool,
    pub needs_key: bool,
    pub context_tokens: u32,
    pub output_tokens: u32,
}

impl Model {
    /// Context capacity in tokens, using the legacy default when unset.
    pub fn window(&self) -> u32 {
        if self.context_tokens == 0 {
            32768
        } else {
            self.context_tokens
        }
    }
    /// Token allowance reserved for the response.
    pub fn reserve(&self) -> u32 {
        if self.output_tokens == 0 {
            (self.window() / 4).min(4096)
        } else {
            self.output_tokens
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
// Private Markdown is fetched on demand and never copied into the library snapshot.
/// A Markdown document visible in the agent workspace.
pub struct AgentDocument {
    pub agent: String,
    pub name: String,
    pub directory: String,
    pub file: String,
    pub body: String,
    pub limit: usize,
    pub today: String,
}
