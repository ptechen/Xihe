//! DTOs shared by the WebAssembly UI and the desktop host.
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub model: String,
    pub addons: Vec<String>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub base: String,
    pub anthropic: bool,
    pub bearer: bool,
    pub stream: bool,
    pub needs_key: bool,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Turn {
    pub question: String,
    pub answer: String,
    pub model: String,
    pub tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub consulted: Vec<Consultation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recalled: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub procedures: Vec<String>,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub experience: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evolution: Option<EvolvedTurn>,
}
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Room {
    pub id: String,
    pub agent: String,
    pub title: String,
    pub turns: Vec<Turn>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Listing {
    pub source: String,
    pub name: String,
    pub summary: String,
    pub version: String,
    pub plugin: bool,
    pub publisher: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gateway_only: bool,
}

impl Listing {
    pub fn valid_icon_hash(hash: &str) -> bool {
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CatalogPage {
    pub items: Vec<Listing>,
    pub next_cursor: Option<String>,
    pub limited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Addon {
    pub id: String,
    pub info: Listing,
    pub skills: Vec<String>,
    pub tools: Vec<String>,
    pub missing: Vec<String>,
}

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
    #[serde(skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub evolution: std::collections::HashMap<String, EvolutionConfig>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Helpful,
    Unhelpful,
    CheckArguments,
    VerifyResult,
    RespectDenial,
    Concise,
    ExplainSteps,
    DefaultStyle,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LearningAction {
    Pause,
    Resume,
    Clear,
    Rollback,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LearningEntry {
    pub sequence: u64,
    pub finished: bool,
    pub tool_errors: usize,
    pub denied: usize,
    pub tools: Vec<String>,
    pub reused: bool,
    pub review: Option<Review>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LearningSummary {
    pub paused: bool,
    pub entries: Vec<LearningEntry>,
    pub accepted: usize,
    pub reused: usize,
    pub rollbacks: u64,
    pub preference: Option<Review>,
    pub active: Vec<String>,
    pub candidate: Vec<String>,
    pub validations: usize,
    pub thresholds: [usize; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Evaluate {
        agent: String,
        model: String,
        items: Vec<Case>,
    },
    Background {
        enabled: bool,
    },
    Board {
        model: String,
        action: BoardAction,
    },
    Desk {
        agent: String,
        model: String,
        action: DeskAction,
    },
    ProbeMcp {
        entry: String,
    },
    RunTask {
        agent: String,
        model: String,
        plan: Plan,
    },
    Channel {
        agent: String,
        model: String,
        service: String,
        secret: String,
        chat: String,
    },

    Load,
    InspectEvolution {
        model: String,
    },
    Evolution {
        model: String,
        action: EvolutionAction,
    },
    Review {
        room: String,
        index: usize,
        review: Review,
    },
    Learning {
        agent: String,
        action: LearningAction,
    },
    SaveAgent {
        agent: Agent,
    },
    SaveModel {
        model: Model,
        key: String,
    },
    Delete {
        kind: String,
        id: String,
    },
    Search {
        plugin: bool,
        query: String,
        cursor: Option<String>,
    },
    Local,
    ExtensionIcon {
        source: String,
        plugin: bool,
    },
    Install {
        source: String,
        plugin: bool,
        trusted: bool,
        icon: Option<String>,
    },
    Toggle {
        agent: String,
        id: String,
        enable: bool,
    },
    Configure {
        id: String,
        config: String,
    },
    Send {
        agent: String,
        room: String,
        text: String,
    },
    Status {
        room: String,
    },
    Stop {
        room: String,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EvolutionConfig {
    pub enabled: bool,
    pub target: String,
    #[serde(default)]
    pub glimmer: bool,
    pub mps: bool,
    pub epoch: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct EvolutionHint {
    pub glimmer: bool,
    pub inference_export: bool,
    pub directory: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EvolvedTurn {
    pub epoch: String,
    pub id: String,
    pub release: Option<String>,
    #[serde(default)]
    pub submitted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EvolutionStatus {
    pub program: String,
    pub train: usize,
    pub fresh: usize,
    pub holdout: usize,
    pub running: bool,
    pub route: String,
    pub current: Option<String>,
    pub reviewed: usize,
    pub accepted: usize,
    pub versions: usize,
    pub latest: String,
    pub passed: usize,
    pub evaluated: usize,
    pub regressions: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EvolutionAction {
    Enable { target: String, mps: bool },
    Disable,
    Refresh,
    Capture { room: String, index: usize },
    Import { jsonl: String },
    Train,
    TrainWithAgent,
    Rollback,
    Reset,
}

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
    pub fn desk(&self, agent: &str, model: &str) -> Option<&Desk> {
        self.desks
            .iter()
            .find(|d| d.agent == agent && d.model == model)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Knowledge {
    pub id: String,
    pub title: String,
    pub body: String,
    pub skill: bool,
    pub pinned: bool,
    pub active: bool,
    pub pending: String,
    pub history: Vec<String>,
    pub revision: u64,
    pub hits: u32,
    pub misses: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Connections {
    pub nodes: Vec<String>,
    pub entry: String,
    pub tools: Vec<RemoteTool>,
    pub page: String,
    pub steps: String,
    pub desktop: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Plan {
    pub execute_peers: bool,
    pub text: String,
    pub peers: Vec<String>,
    pub deliver: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Consultation {
    #[serde(default)]
    pub tools: Vec<String>,
    pub name: String,
    pub assignment: String,
    pub reply: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Schedule {
    #[serde(default)]
    pub destination: String,
    pub id: String,
    pub plan: Plan,
    pub minutes: u32,
    pub next: u64,
    pub enabled: bool,
    pub last_room: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChannelInfo {
    pub agent: String,
    pub model: String,
    pub service: String,
    pub status: String,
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
        plan: Plan,
        delay: u32,
        minutes: u32,
    },
    Manage {
        id: String,
        delete: bool,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BoardAction {
    List,
    Create {
        agent: String,
        question: String,
        source: String,
        profile: String,
        after: String,
    },
    Decide {
        id: String,
        revision: u64,
        decision: String,
    },
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BoardSnapshot {
    pub tasks: Vec<BoardRow>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BoardRow {
    pub id: String,
    pub revision: u64,
    pub question: String,
    pub state: String,
    pub profile: String,
    pub detail: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    pub question: String,
    pub answer: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evaluation {
    pub baseline: bool,
    pub guided: bool,
    pub before: String,
    pub after: String,
    pub question: String,
    pub recalled: Vec<String>,
}
