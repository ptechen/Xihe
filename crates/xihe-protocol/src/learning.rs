//! User reviews and per-agent learning history.
use super::*;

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
