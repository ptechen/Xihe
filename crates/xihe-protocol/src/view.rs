//! Projections for the interactive workbench. Not persisted in a saved library.
use super::*;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RoomDigest {
    pub attempt: Option<Attempt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<LearningSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shareable: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LearningSource {
    pub sequence: u64,
    pub title: String,
    pub events: Vec<RunEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Attempt {
    pub retryable: bool,
    pub failed: bool,
    pub peers: usize,
}

impl Room {
    /// Follow retries only. Later user messages are not task attempts.
    pub fn attempt(&self) -> Option<Attempt> {
        let (index, turn) = self
            .turns
            .iter()
            .enumerate()
            .take_while(|(i, t)| *i == 0 || t.resumed_from == i.checked_sub(1))
            .last()?;
        Some(Attempt {
            retryable: turn.retry_team && self.turns.len() == index + 1,
            failed: !turn.error.is_empty(),
            peers: turn.consulted.len(),
        })
    }
}

/// A reconnect starts with a complete frame. Text deltas apply only to the
/// immediately preceding cursor, so missed frames and new runs self-correct.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Progress {
    Full { cursor: String, turn: Box<Turn> },
    Append { cursor: String, text: String },
    Idle,
    Done,
}
