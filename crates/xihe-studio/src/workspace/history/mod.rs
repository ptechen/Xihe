//! Keep recent transcripts in memory and hydrate archived conversations on demand.
mod migration;
mod storage;
#[cfg(test)]
mod tests;

use super::*;
pub(super) use migration::{backup_legacy, export, install, read_existing};
use std::path::Path;
use storage::TranscriptStore;
use xihe_sqlite::library::{Delivery, LibraryStore};
pub(super) const PAGE_SIZE: usize = 50;
fn initially_visible(index: usize, room: &Room) -> bool {
    index < PAGE_SIZE || room.task.is_some()
}

const DATABASE: &str = "library.sqlite";
const MARKER: &str = ".library-sqlite-v1";

fn message(e: impl std::fmt::Display) -> String {
    format!("资料库操作失败，{e}")
}

pub(super) trait LibraryConfig {
    fn digests(
        &self,
        learning: &HashMap<String, LearningSummary>,
    ) -> std::collections::BTreeMap<String, RoomDigest>;
    fn configuration(&self) -> Self;
}

impl LibraryConfig for Library {
    fn digests(
        &self,
        learning: &HashMap<String, LearningSummary>,
    ) -> std::collections::BTreeMap<String, RoomDigest> {
        let mut result = std::collections::BTreeMap::new();
        for (i, room) in self.rooms.iter().enumerate() {
            if !initially_visible(i, room) || room.turns.is_empty() {
                continue;
            }
            let mut digest = RoomDigest {
                attempt: room.attempt(),
                ..Default::default()
            };
            let entries = learning.get(&room.agent).map(|summary| &summary.entries);
            for turn in &room.turns {
                if turn.error.is_empty() && !digest.shareable.contains(&turn.model) {
                    digest.shareable.push(turn.model.clone());
                }
                if let Some(sequence) = turn.experience
                    && entries
                        .is_some_and(|rows| rows.iter().any(|entry| entry.sequence == sequence))
                {
                    digest.sources.push(LearningSource {
                        sequence,
                        title: turn.question.chars().take(80).collect(),
                        events: turn
                            .trace
                            .iter()
                            .filter(|event| {
                                matches!(
                                    event,
                                    RunEvent::Strategy { .. } | RunEvent::Guidance { .. }
                                )
                            })
                            .cloned()
                            .collect(),
                    });
                }
            }
            result.insert(room.id.clone(), digest);
        }
        result
    }
    // Configuration writes and snapshots must not copy hidden transcripts.
    fn configuration(&self) -> Self {
        Self {
            background: self.background,
            agents: self.agents.clone(),
            models: self.models.clone(),
            desks: self.desks.clone(),
            addons: self.addons.clone(),
            versions: self.versions.clone(),
            evolution: self.evolution.clone(),
            rooms: vec![],
        }
    }
}

pub(super) trait ConversationEdit {
    fn draft(&self, request: &Request) -> Self;
    fn reuse_transcripts(&mut self, previous: &mut Self);
}

impl ConversationEdit for Library {
    // Prepare only the transcripts an edit can change. Keep the remaining
    // rooms as headers until the transaction commits.
    fn draft(&self, request: &Request) -> Self {
        let mut data = self.configuration();
        for room in &self.rooms {
            let edited = match request {
                Request::RateSkill { room: id, .. } | Request::Review { room: id, .. } => {
                    room.id == *id
                }
                Request::Learning {
                    agent,
                    action: LearningAction::Clear | LearningAction::Rollback,
                } => room.agent == *agent,
                _ => false,
            };
            data.rooms
                .push(if edited { room.clone() } else { summary(room) });
        }
        data
    }

    fn reuse_transcripts(&mut self, previous: &mut Self) {
        // The only possible change to the list here is deletion. Retained
        // rooms keep their relative order.
        let mut previous = previous.rooms.iter_mut();
        for room in &mut self.rooms {
            if let Some(old) = previous.find(|r| r.id == room.id)
                && room.turns.is_empty()
            {
                room.turns = std::mem::take(&mut old.turns);
                room.last_sent_at = old.last_sent_at;
                room.last_mode = old.last_mode;
            }
        }
    }
}

fn summary(room: &Room) -> Room {
    Room {
        id: room.id.clone(),
        agent: room.agent.clone(),
        title: room.title.clone(),
        last_sent_at: room.last_sent_at(),
        last_mode: room.last_mode(),
        task: room.task.clone(),
        turns: vec![],
    }
}

impl Workspace {
    pub(super) fn library(&self) -> Result<MutexGuard<'_, LibraryStore>> {
        self.library.lock().map_err(|_| "资料库不可用".into())
    }

    pub(super) fn store(&self, saved: &LibraryFile) -> Result<()> {
        self.persist(saved, None, None, None)
    }

    pub(super) fn persist(
        &self,
        saved: &LibraryFile,
        old: Option<&Library>,
        edit: Option<(&str, usize)>,
        delivery: Option<&Delivery<'_>>,
    ) -> Result<()> {
        if !self.root.join(DATABASE).is_file() {
            return Err("资料库已移除".into());
        }
        let mut db = self.library()?;
        saved.write(&mut db, old, edit, delivery, false)?;
        self.changed();
        Ok(())
    }

    pub(super) fn hydrate(&self, state: &mut State, id: &str) -> Result<()> {
        let db = self.library()?;
        db.hydrate(&mut state.saved.data.rooms, |_, r| r.id == id)
    }

    pub(super) fn hydrate_agent(&self, state: &mut State, agent: &str) -> Result<()> {
        let db = self.library()?;
        db.hydrate(&mut state.saved.data.rooms, |_, r| r.agent == agent)
    }

    pub(super) fn page(&self, rooms: &[Room], ids: &[String]) -> Result<Vec<Room>> {
        let mut page = rooms
            .iter()
            .filter(|r| ids.contains(&r.id))
            .cloned()
            .collect::<Vec<_>>();
        let db = self.library()?;
        db.hydrate(&mut page, |_, _| true)?;
        Ok(page)
    }

    pub(super) fn visible(
        &self,
        saved: &Library,
        focus: Option<&str>,
    ) -> Result<(Library, Vec<String>)> {
        let db = self.library()?;
        let include = |i: usize, room: &Room| {
            focus.map_or_else(|| initially_visible(i, room), |id| id == room.id)
        };
        let mut data = saved.configuration();
        let mut archived = Vec::new();
        for (i, room) in saved.rooms.iter().enumerate() {
            if include(i, room) {
                data.rooms.push(room.clone());
            } else {
                if !room.turns.is_empty() || db.counts().get(&room.id).is_some_and(|n| *n > 0) {
                    archived.push(room.id.clone());
                }
                data.rooms.push(summary(room));
            }
        }
        db.hydrate(&mut data.rooms, include)?;
        Ok((data, archived))
    }

    pub(super) fn first_turn(&self, id: &str) -> Result<Option<Turn>> {
        self.library()?
            .first_turn(id)
            .map_err(message)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(message)
    }
}

#[cfg(test)]
impl Workspace {
    pub(crate) fn persisted(&self) -> Value {
        serde_json::to_value(export(&self.root).unwrap()).unwrap()
    }
    // Simulate upgrading an installation that only has a v1 manifest.
    pub(crate) fn stage_legacy(root: &Path) {
        for name in [DATABASE, MARKER] {
            fs::rename(root.join(name), root.join(format!("fixture-{name}"))).unwrap();
        }
    }
}
