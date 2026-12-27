//! Local model evolution settings and status.
use super::*;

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
