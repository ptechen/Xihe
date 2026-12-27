//! Workspace configuration, visible snapshots and knowledge revisions.
use super::*;

/// Workspace data shared by configuration import and snapshots.
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Library {
    pub background: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub desks: Vec<Desk>,
    pub agents: Vec<Agent>,
    pub models: Vec<Model>,
    pub rooms: Vec<Room>,
    pub addons: Vec<Addon>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub versions: BTreeMap<String, Vec<Addon>>,
    #[serde(skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub evolution: std::collections::HashMap<String, EvolutionConfig>,
}

/// Client-facing library and current runtime status. Credentials stay in the host.
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    /// Identifies a server lifetime. Revisions restart after a service restart.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runtime: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub digests: BTreeMap<String, RoomDigest>,
    #[serde(default)]
    pub grants: Vec<RemoteGrant>,
    #[serde(default)]
    pub pending_mail: u64,
    #[serde(default)]
    pub deliveries: Vec<Delivery>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub remembered: Vec<String>,
    #[serde(default)]
    pub archived: Vec<String>,
    #[serde(default)]
    pub desktop: bool,
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub board_commands: Vec<String>,
    #[serde(default)]
    pub identities: BTreeMap<String, String>,
    #[serde(default)]
    pub skill_menu: std::collections::HashMap<String, Vec<SkillCommand>>,
    #[serde(default)]
    pub skill_folders: BTreeMap<String, Vec<SkillFolder>>,
    #[serde(default)]
    pub skill_stats: Vec<SkillStats>,
    #[serde(default)]
    pub channels: Vec<ChannelInfo>,
    pub data: Library,
    pub unlocked: Vec<String>,
    pub cli: bool,
    pub node: bool,
    pub busy: Vec<String>,
    #[serde(default)]
    pub learning: std::collections::HashMap<String, LearningSummary>,
    #[serde(default)]
    pub evolution: std::collections::HashMap<String, EvolutionStatus>,
}

/// Settings and state scoped to an agent and model pair.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Desk {
    pub embedding: String,
    pub history_search: bool,
    pub tool_lora: bool,
    pub agent: String,
    pub model: String,
    pub learn: bool,
    pub entries: Vec<Knowledge>,
    pub connections: Connections,
    pub schedules: Vec<Schedule>,
    pub review_status: String,
}

impl Library {
    /// Iterate the active package followed by retained versions.
    pub fn versions_of<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Addon> {
        self.addons
            .iter()
            .filter(move |a| a.id == id)
            .chain(self.versions.get(id).into_iter().flatten())
    }
    /// Find a pinned package, falling back to the active one for an empty pin.
    pub fn version(&self, id: &str, version: &str) -> Option<&Addon> {
        let current = self.addons.iter().find(|a| a.id == id)?;
        if version.is_empty() || current.version_id() == version {
            return Some(current);
        }
        self.versions
            .get(id)?
            .iter()
            .find(|a| a.id == id && a.version_id() == version)
    }
    /// Look up an agent and model pair without creating a desk.
    pub fn desk(&self, agent: &str, model: &str) -> Option<&Desk> {
        self.desks
            .iter()
            .find(|d| d.agent == agent && d.model == model)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum KnowledgeRevision {
    Legacy(String),
    Saved {
        title: String,
        body: String,
        allowed: Vec<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Knowledge {
    pub id: String,
    pub title: String,
    pub body: String,
    pub skill: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
    pub pinned: bool,
    pub active: bool,
    pub pending: String,
    pub history: Vec<KnowledgeRevision>,
    pub revision: u64,
    pub hits: u32,
    pub misses: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeskAction {
    Intelligence {
        embedding: String,
        history: bool,
        tool_lora: bool,
    },
    Learn {
        enabled: bool,
    },
    Write {
        id: String,
        title: String,
        body: String,
        skill: bool,
        #[serde(default)]
        allowed: Vec<String>,
        pinned: bool,
    },
    Update {
        id: String,
        action: Change,
    },
    Connect {
        connections: Connections,
    },
    Schedule {
        #[serde(default)]
        watch: Option<Watch>,
        #[serde(default)]
        calendar: Option<Calendar>,
        plan: Plan,
        delay: u32,
        minutes: u32,
    },
    Manage {
        id: String,
        delete: bool,
        #[serde(default)]
        run_now: bool,
        #[serde(default)]
        confirmed_destination: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Publish,
    Discard,
    Toggle,
    Rollback,
    Forget,
}
