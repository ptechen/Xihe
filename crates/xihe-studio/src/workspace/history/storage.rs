//! Encode only changed turns and load selected transcripts in bounded batches.
use super::*;
use std::collections::HashSet;
use xihe_sqlite::library::{RoomChange, RoomHeader};
impl LibraryFile {
    pub(super) fn configuration(&self, separate: bool) -> Result<Value> {
        let mut manifest = Self {
            data: self.data.configuration(),
            learning: self.learning.clone(),
            extension_grants: self.extension_grants.clone(),
            pinned_schedules: self.pinned_schedules,
            previous_addons: self.previous_addons.clone(),
            room_refs: vec![],
        };
        if separate {
            manifest.separate_grants();
        }
        serde_json::to_value(manifest).map_err(message)
    }

    pub(super) fn write(
        &self,
        db: &mut LibraryStore,
        previous: Option<&Library>,
        edit: Option<(&str, usize)>,
        delivery: Option<&Delivery<'_>>,
        importing: bool,
    ) -> Result<()> {
        let counts = db.counts();
        let mut retained = HashSet::new();
        let old: HashMap<_, _> = previous
            .into_iter()
            .flat_map(|data| &data.rooms)
            .map(|r| (r.id.as_str(), r))
            .collect();
        let mut changes = Vec::new();
        for room in &self.data.rooms {
            let id = room.id.as_str();
            if !retained.insert(id) || id.is_empty() {
                return Err("会话 ID 冲突".into());
            }
            let count = counts.get(id).copied();
            let header = if count.is_none() {
                Some(RoomHeader {
                    agent: &room.agent,
                    title: &room.title,
                    task: room.task.as_ref().map(|t| json!(t)),
                })
            } else {
                None
            };
            let mut turns = Vec::new();
            let start = count.unwrap_or(0);
            // An unloaded room has no in-memory turns. Only explicit deletion
            // can remove a persisted transcript.
            if !room.turns.is_empty() {
                if room.turns.len() < start {
                    return Err("会话版本不匹配".into());
                }
                if let Some(before) = old.get(id) {
                    for (i, (a, b)) in before.turns.iter().zip(&room.turns).take(start).enumerate()
                    {
                        if a != b {
                            turns.push((i, serde_json::to_value(b).map_err(message)?));
                        }
                    }
                } else if let Some((key, i)) = edit
                    && key == id
                    && i < start
                {
                    turns.push((i, serde_json::to_value(&room.turns[i]).map_err(message)?));
                }
                for (i, t) in room.turns.iter().enumerate().skip(start) {
                    turns.push((i, serde_json::to_value(t).map_err(message)?));
                }
            }
            if header.is_some() || !turns.is_empty() {
                changes.push(RoomChange { id, header, turns });
            }
        }
        let removed = counts
            .keys()
            .map(String::as_str)
            .filter(|id| !retained.contains(id))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        db.save(
            self.configuration(!importing)?,
            &changes,
            &removed.iter().map(String::as_str).collect::<Vec<_>>(),
            delivery,
        )
        .map_err(message)
    }

    pub(super) fn read(db: &LibraryStore, full: bool) -> Result<Self> {
        let mut saved: Self =
            serde_json::from_value(db.configuration().map_err(message)?).map_err(message)?;
        saved.data.rooms = db
            .summaries()
            .map_err(message)?
            .into_iter()
            .map(|v| serde_json::from_value(v).map_err(message))
            .collect::<Result<_>>()?;
        db.hydrate(&mut saved.data.rooms, |i, r| {
            full || initially_visible(i, r)
        })?;
        Ok(saved)
    }
}

pub(super) trait TranscriptStore {
    fn hydrate(&self, rooms: &mut [Room], include: impl Fn(usize, &Room) -> bool) -> Result<()>;
}
impl TranscriptStore for LibraryStore {
    fn hydrate(&self, rooms: &mut [Room], include: impl Fn(usize, &Room) -> bool) -> Result<()> {
        let indices = rooms
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                r.turns.is_empty()
                    && include(*i, r)
                    && self.counts().get(&r.id).is_some_and(|n| *n > 0)
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        for batch in indices.chunks(PAGE_SIZE) {
            let ids = batch
                .iter()
                .map(|i| rooms[*i].id.as_str())
                .collect::<Vec<_>>();
            let mut turns = self.transcripts(&ids).map_err(message)?;
            for &i in batch.iter() {
                let row = &mut rooms[i];
                row.turns = turns
                    .remove(&row.id)
                    .ok_or("会话正文缺失")?
                    .into_iter()
                    .map(|v| serde_json::from_value(v).map_err(message))
                    .collect::<Result<_>>()?;
                row.last_sent_at = None;
                row.last_mode = None;
            }
        }
        Ok(())
    }
}
