//! Tagged IPC requests and application update metadata.
use super::*;

/// Desktop update metadata returned by the native updater.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppUpdate {
    pub version: String,
    pub notes: String,
    pub installable: bool,
}

/// IPC requests tagged by the snake-case `op` field. Payloads can contain secrets.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Open a short-lived, read-only stream for a local chat attachment.
    OpenArtifact {
        room: String,
        id: String,
    },
    Video {
        action: video::Action,
    },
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

    /// Project snapshot responses onto the focused room, keeping other rooms as headers.
    View {
        room: String,
        #[serde(default)]
        runtime: String,
        request: Box<Request>,
    },
    /// Bounded long poll. Returns promptly on a changed frame or completion.
    Observe {
        room: String,
        since: Option<String>,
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
