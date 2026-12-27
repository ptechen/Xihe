//! Conversation history, execution events and approval prompts.
use super::*;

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

/// One question and the corresponding response and execution metadata.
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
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
/// A conversation with its available transcript or archived header.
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
    /// Read the last message time from the transcript or the saved header.
    pub fn last_sent_at(&self) -> Option<u64> {
        self.turns.last().map_or(self.last_sent_at, |t| t.sent_at)
    }

    /// Read the last conversation mode, including for archived rooms.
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

/// Metadata only. A model cannot grant access by inventing a URI or file path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub uri: String,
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
    /// Index of the delegating branch in this turn. Direct collaborators have no parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    #[serde(default)]
    pub status: BranchStatus,
    /// Only live progress can advertise a registered cancellation channel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stoppable: bool,
    #[serde(default)]
    pub tools: Vec<String>,
    pub name: String,
    pub assignment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<Artifact>,
    pub reply: String,
}

impl Consultation {
    /// A successful structured reply is stored once as complete, compact JSON.
    pub fn result(&self) -> Option<serde_json::Value> {
        self.output_schema.as_ref()?;
        if self.status != BranchStatus::Completed {
            return None;
        }
        serde_json::from_str(&self.reply).ok()
    }

    /// Address for StopBranch. Different parents may invite the same agent concurrently.
    pub fn stop_key(&self) -> String {
        match self.parent {
            Some(parent) => format!("{parent}/{}", self.peer),
            None => self.peer.clone(),
        }
    }
}
