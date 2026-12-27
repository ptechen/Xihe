//! DTOs shared by the WebAssembly UI and the desktop host.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use xihe_p2p::device;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppUpdate {
    pub version: String,
    pub notes: String,
    pub installable: bool,
}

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

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct AddonBinding {
    pub version: String,
    pub settings: BindingSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    // Actual plugin tools discovered for this agent after interactive trust.
    pub registered: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct BindingSettings {
    pub skills: BTreeMap<String, SkillAccess>,
    pub blocked_tools: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SkillAccess {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    pub manual: bool,
    pub block_files: bool,
    pub blocked_tools: Vec<String>,
    pub instructions: String,
    pub options: BTreeMap<String, String>,
}

/// A stable key even if a binding, title or global default changes later.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillVersion {
    Package { id: String, digest: String },
    Desk { id: String, revision: u64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillUse {
    pub name: String,
    pub version: SkillVersion,
    pub confidence: Option<u8>,
    pub matched: Option<bool>,
    pub succeeded: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SkillCounts {
    pub runs: usize,
    pub automatic: usize,
    pub matched: usize,
    pub mismatched: usize,
    pub succeeded: usize,
    pub completed: usize,
    pub helpful: usize,
    pub corrections: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillStats {
    pub agent: String,
    pub model: String,
    pub name: String,
    pub version: SkillVersion,
    pub counts: SkillCounts,
}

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
    pub fn window(&self) -> u32 {
        if self.context_tokens == 0 {
            32768
        } else {
            self.context_tokens
        }
    }
    pub fn reserve(&self) -> u32 {
        if self.output_tokens == 0 {
            (self.window() / 4).min(4096)
        } else {
            self.output_tokens
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    Waiting,
    Running,
    Completed,
    Interrupted,
    Skipped,
    Failed,
    Refused,
    Unavailable,
    Disconnected,
    Expired,
    Cancelled,
    Unknown,
}

/// A closed set of diagnostics. Raw file errors may include private paths or data.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileIssue {
    NameOccupied,
    Registered,
    InvalidName,
    DirectoryRequired,
    InvalidArguments,
    AlreadyExists,
    NotFound,
    PermissionDenied,
    InvalidPath,
}

/// Only metadata goes into the timeline. Never copy arguments, prompts, or results.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunEvent {
    Started {
        model: String,
        scene: Scene,
    },
    Context {
        step: usize,
        skill: Option<usize>,
        #[serde(default)]
        recall_start: usize,
        recalled: usize,
        tools: usize,
    },
    Request {
        estimated: usize,
        budget: usize,
        removed: usize,
        compacted: usize,
    },
    Overflow,
    Response {
        input: u64,
        output: u64,
    },
    Guidance {
        version: u64,
    },
    Approval {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<usize>,
        name: String,
        allowed: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remember: bool,
    },
    Tool {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<usize>,
        name: String,
        state: ToolState,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reused_approval: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        issue: Option<FileIssue>,
    },
    Workflow {
        count: usize,
    },
    Branch {
        index: usize,
        reused: bool,
    },
    Finished {
        elapsed_ms: u64,
    },
    Review {
        value: Review,
    },
    Strategy {
        change: StrategyChange,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<u64>,
        version: Option<u64>,
        tools: Vec<String>,
        validations: usize,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StrategyChange {
    Candidate,
    Validated,
    Discarded,
    Activated,
    RolledBack,
    ManualRollback,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Manual,
    #[serde(alias = "acceptEdits")]
    AcceptEdits,
    Plan,
    Auto,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Turn {
    /// Unix seconds. Older transcripts do not carry a message timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<u64>,
    pub mode: PermissionMode,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<RunEvent>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retry_team: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub review_last: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<usize>,
    pub question: String,
    pub answer: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mcp_log: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_log: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_uses: Vec<SkillUse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_review: Option<Review>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<ToolApproval>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub progress: String,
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
    // Only task-created rooms carry this marker. A later chat turn is not a new run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskRun>,
    pub id: String,
    pub agent: String,
    pub title: String,
    /// Last message time on header-only rooms. Full rooms use their transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sent_at: Option<u64>,
    /// Available before the archived transcript has been fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mode: Option<PermissionMode>,
    pub turns: Vec<Turn>,
}

impl Room {
    pub fn last_sent_at(&self) -> Option<u64> {
        self.turns.last().map_or(self.last_sent_at, |t| t.sent_at)
    }

    pub fn last_mode(&self) -> Option<PermissionMode> {
        self.turns.last().map(|t| t.mode).or(self.last_mode)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaskRun {
    pub model: String,
    pub scheduled: bool,
    pub started: u64,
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
#[serde(default)]
pub struct Addon {
    #[serde(skip)]
    pub workspace_dir: Option<std::path::PathBuf>,
    // id identifies the library entry. An update may point at a different installation.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub package: String,
    #[serde(skip)]
    pub restricted: bool,
    pub digest: String,
    pub executable: bool,
    pub index: Vec<SkillInfo>,
    pub previous: bool,
    pub id: String,
    pub info: Listing,
    pub skills: Vec<String>,
    pub tools: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SkillOption {
    pub key: String,
    pub label: String,
    pub default: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ScriptRequirements {
    pub python: Vec<String>,
    pub node: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SkillInfo {
    pub options: Vec<SkillOption>,
    pub dispatch_only: bool,
    pub hidden: bool,
    pub dispatch: Option<String>,
    pub tags: Vec<String>,
    pub requires_toolsets: Vec<String>,
    pub fallback_for_toolsets: Vec<String>,
    pub name: String,
    pub description: String,
    pub folder: String,
    pub manual: bool,
    pub missing: Vec<String>,
    pub allowed: Vec<String>,
    pub scripts: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub script_files: BTreeMap<String, String>,
    pub requirements: ScriptRequirements,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_issue: Option<String>,
    #[serde(skip)]
    pub block_files: bool,
    #[serde(skip)]
    pub instructions: String,
}

pub const MAX_SKILL_STEPS: usize = 4;

/// Only the package identifier determines which names belong to Xihe.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillOrigin {
    Private,
    ProposalReview,
    MeetingMinutes,
    WorldClock,
    #[default]
    #[serde(other)]
    Package,
}

impl From<&Listing> for SkillOrigin {
    fn from(listing: &Listing) -> Self {
        match listing.source.as_str() {
            "xihe:review" => Self::ProposalReview,
            "xihe:minutes" => Self::MeetingMinutes,
            "xihe:clock" => Self::WorldClock,
            _ => Self::Package,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkillCommand {
    #[serde(default)]
    pub dispatch: bool,
    pub name: String,
    pub source: String,
    #[serde(default)]
    pub origin: SkillOrigin,
    pub issue: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UpdatePreview {
    pub token: String,
    pub next: Addon,
    pub changes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillSource {
    Package {
        id: String,
        name: String,
    },
    Desk {
        agent: String,
        model: String,
        id: String,
    },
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
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub versions: BTreeMap<String, Vec<Addon>>,
    #[serde(skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub evolution: std::collections::HashMap<String, EvolutionConfig>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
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

// Private Markdown is fetched on demand and never copied into the library snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentDocument {
    pub agent: String,
    pub name: String,
    pub directory: String,
    pub file: String,
    pub body: String,
    pub limit: usize,
    pub today: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    TestPush {
        peer: String,
    },
    WechatBind {
        code: String,
        pin: String,
    },
    ExtractDocument {
        name: String,
        data: String,
    },
    Devices {
        action: device::Action,
    },
    ToggleWorkspaceSkill {
        agent: String,
        folder: String,
        enable: bool,
    },
    ReadAgentFile {
        agent: String,
        file: String,
    },
    SaveAgentFile {
        agent: String,
        file: String,
        previous: String,
        body: String,
    },
    RateSkill {
        room: String,
        index: usize,
        matched: bool,
    },
    Evaluate {
        agent: String,
        model: String,
        items: Vec<Case>,
    },
    Background {
        enabled: bool,
    },
    Growth {
        model: String,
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
    ImportMcp {
        config: String,
    },
    InspectMcp {
        server: McpServer,
    },
    AuthorizeMcp {
        server: McpServer,
    },
    ForgetMcp {
        credential: String,
    },
    DecideMcp {
        room: String,
        id: String,
        allow: bool,
        #[serde(default)]
        remember: bool,
    },
    ProbeMcp {
        entry: String,
    },
    RetryTeam {
        room: String,
        index: usize,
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
    Changes {
        revision: u64,
    },
    PreviewSchedule {
        calendar: Calendar,
    },
    Hook {
        agent: String,
        model: String,
        enabled: bool,
    },
    Diagnose,
    Grant {
        target: RemoteGrant,
        enabled: bool,
    },
    RoomPage {
        ids: Vec<String>,
    },
    SearchRooms {
        query: String,
    },
    CheckModel {
        id: String,
    },
    Remember {
        id: String,
        enabled: bool,
    },
    RetryDelivery {
        id: String,
    },
    PrimaryChannel {
        id: String,
    },
    DisconnectChannel {
        id: String,
    },
    CheckUpdate {
        id: String,
        rollback: bool,
    },
    ApplyUpdate {
        id: String,
        token: String,
    },
    RefreshAddon {
        id: String,
    },
    PublishSkill {
        agent: String,
        model: String,
        id: String,
        revision: u64,
    },
    ExportSkill {
        source: SkillSource,
        destination: String,
    },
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
    SetBinding {
        agent: String,
        id: String,
        version: String,
        settings: BindingSettings,
    },
    Unbind {
        agent: String,
        id: String,
    },
    EnableVersion {
        agent: String,
        id: String,
        version: String,
    },
    Configure {
        agent: String,
        id: String,
        version: String,
        config: String,
    },
    Vision {
        #[serde(default)]
        mode: PermissionMode,
        agent: String,
        room: String,
        text: String,
        image: String,
    },
    Send {
        #[serde(default)]
        mode: PermissionMode,
        agent: String,
        room: String,
        text: String,
    },
    Status {
        room: String,
    },
    StopBranch {
        room: String,
        peer: String,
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

impl Addon {
    pub fn version_id(&self) -> &str {
        if self.package.is_empty() {
            &self.id
        } else {
            &self.package
        }
    }
}

impl Library {
    pub fn versions_of<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Addon> {
        self.addons
            .iter()
            .filter(move |a| a.id == id)
            .chain(self.versions.get(id).into_iter().flatten())
    }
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    AgentCreation,
    FileRoot,
    FilePath,
    Tool,
    Script,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolApproval {
    #[serde(default)]
    pub remember_scope: Option<ApprovalScope>,
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Media {
    pub mime: String,
    pub data: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Plan {
    pub review_last: bool,
    pub execute_peers: bool,
    pub text: String,
    pub peers: Vec<String>,
    pub deliver: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BranchStatus {
    Running,
    #[default]
    Completed,
    Failed,
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Consultation {
    #[serde(default)]
    pub peer: String,
    #[serde(default)]
    pub status: BranchStatus,
    /// Only live progress can advertise a registered cancellation channel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stoppable: bool,
    #[serde(default)]
    pub tools: Vec<String>,
    pub name: String,
    pub assignment: String,
    pub reply: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Calendar {
    pub hour: u8,
    pub minute: u8,
    pub weekdays: bool,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub cron: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Watch {
    pub source: String,
    pub contains: String,
    pub digest: String,
    pub seen: Vec<String>,
    pub failures: u8,
    pub ready: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Schedule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Watch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<Calendar>,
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

impl Schedule {
    pub fn repeats(&self) -> bool {
        self.calendar.is_some() || self.minutes > 0
    }
}

pub trait ScheduleRecovery {
    fn can_run_now(&self) -> bool;
}

impl ScheduleRecovery for Schedule {
    fn can_run_now(&self) -> bool {
        !self.enabled
            && self.watch.is_none()
            && self.status != "执行中"
            && (self.repeats() || self.status != "已完成")
    }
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BoardAction {
    List,
    Inbox,
    Create {
        agent: String,
        question: String,
        source: String,
        profile: String,
        after: String,
        #[serde(default)]
        rule: String,
        #[serde(default)]
        expected: String,
    },
    Decide {
        id: String,
        revision: u64,
        decision: String,
    },
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BoardSnapshot {
    #[serde(default)]
    pub unavailable: Vec<String>,
    pub tasks: Vec<BoardRow>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BoardRow {
    #[serde(default)]
    pub origin_model: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub channel: String,
    pub id: String,
    pub revision: u64,
    pub question: String,
    pub state: String,
    pub profile: String,
    pub detail: serde_json::Value,
}

pub trait ApprovalSummary {
    fn network_summary(&self) -> Option<String>;
}

impl ApprovalSummary for BoardRow {
    fn network_summary(&self) -> Option<String> {
        let target = &self.detail["network"];
        let url = target["url"].as_str()?;
        let mut lines = vec![format!("URL · {url}")];
        if let Some(steps) = target["actions"].as_array() {
            for (index, step) in steps.iter().enumerate() {
                let op = step["op"].as_str()?;
                lines.push(format!("{}. {op} {}", index + 1, step["selector"]));
            }
        }
        Some(lines.join("\n"))
    }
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    #[serde(default)]
    pub rule: String,
    pub question: String,
    pub answer: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evaluation {
    #[serde(default)]
    pub tokens: [u64; 2],
    #[serde(default)]
    pub millis: [u64; 2],
    pub baseline: bool,
    pub guided: bool,
    pub before: String,
    pub after: String,
    pub question: String,
    pub recalled: Vec<String>,
}
