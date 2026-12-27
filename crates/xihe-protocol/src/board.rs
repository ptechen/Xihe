//! Board commands, approvals and evaluation results.
use super::*;

/// Command to apply to a task board.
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
/// State returned when refreshing the task board.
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

/// Human-readable approval data shared by board clients.
pub trait ApprovalSummary {
    /// Return the network target and requested browser actions, when present.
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
