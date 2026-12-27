//! Incremental, revision-checked workspace storage.
mod config;
mod turns;
use crate::{Error, Result, Store, params};
use config::Config;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const SCHEMA: &str = include_str!("../../migrations/library/001.sql");

fn parse(raw: String) -> Result<Value> {
    serde_json::from_str(&raw).map_err(|_| Error::Corrupt)
}

/// A new room or a patch to an existing transcript. Room metadata is immutable.
pub struct RoomChange<'a> {
    /// Stable room identifier.
    pub id: &'a str,
    /// Required for newly created rooms.
    pub header: Option<RoomHeader<'a>>,
    /// Only new or edited turns, in increasing index order.
    pub turns: Vec<(usize, Value)>,
}

/// Metadata kept separate from the transcript.
pub struct RoomHeader<'a> {
    /// Owning agent.
    pub agent: &'a str,
    /// Original display title.
    pub title: &'a str,
    /// Optional task origin.
    pub task: Option<Value>,
}

/// Intent saved with a reply until the dispatch ledger accepts it.
pub struct Delivery<'a> {
    /// Stable deduplication key.
    pub id: &'a str,
    /// Original channel.
    pub route: &'a str,
    /// Saved room.
    pub room: &'a str,
    /// Channel type.
    pub service: &'a str,
    /// Original external event for an incoming message.
    pub event: Option<&'a str>,
    /// Response to enqueue.
    pub body: &'a str,
    /// Original timestamp.
    pub created: u64,
}

/// A library handle owns the last committed revision and a lightweight index.
pub struct LibraryStore {
    db: Store,
    revision: i64,
    config: Config,
    counts: HashMap<String, usize>,
}

/// Coordinate saved replies with room deletion and channel disconnection.
pub trait PendingDeliveries {
    /// Hand off this room's replies before removing its transcript.
    fn transfer_room_deliveries(&self, dispatch: &Store, room: &str) -> Result<()>;
    /// Cancel replies for a disconnected route without affecting other routes.
    fn discard_route_deliveries(&self, route: &str) -> Result<()>;
}

impl PendingDeliveries for LibraryStore {
    fn transfer_room_deliveries(&self, dispatch: &Store, room: &str) -> Result<()> {
        self.transfer_pending(dispatch, Some(room), None)
            .map(|_| ())
    }

    fn discard_route_deliveries(&self, route: &str) -> Result<()> {
        self.db.write(
            "DELETE FROM pending_deliveries WHERE route=?",
            &params![route],
        )?;
        Ok(())
    }
}

impl LibraryStore {
    /// Initialize a temporary, empty database before atomic installation.
    pub fn create(path: &Path) -> Result<Self> {
        let db = Store::open(path)?;
        db.migrate(
            "library",
            "PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;",
            SCHEMA,
            "",
        )?;
        Ok(Self {
            db,
            revision: 0,
            config: Config::default(),
            counts: HashMap::new(),
        })
    }

    /// Open a converted workspace. Never replace or recreate missing data.
    pub fn open(path: &Path) -> Result<Self> {
        let db = Store::existing(path)?;
        db.script("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
        Self::load(db)
    }

    /// Read a consistent snapshot for offline maintenance without running migrations.
    pub fn read_only(path: &Path) -> Result<Self> {
        Self::load(Store::read_only(path)?)
    }

    fn load(db: Store) -> Result<Self> {
        db.verify_schema("library", SCHEMA)?;
        let (revision, config) = Config::read(&db)?;
        let counts = db
            .read("SELECT id,turn_count FROM rooms", &[])?
            .iter()
            .map(|r| Ok((r.get(0)?, r.get(1)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            db,
            revision,
            config,
            counts,
        })
    }

    /// Check the physical file, references and persisted transcript lengths.
    pub fn verify(&self) -> Result<()> {
        let check: String = self.db.one("PRAGMA integrity_check", &[], |r| r.get(0))?;
        let invalid_counts = "SELECT 1 FROM rooms r
            WHERE turn_count != (SELECT count(*) FROM turns WHERE room_id=r.id) LIMIT 1";
        if check != "ok"
            || !self.db.read("PRAGMA foreign_key_check", &[])?.is_empty()
            || !self.db.read(invalid_counts, &[])?.is_empty()
        {
            return Err(Error::Corrupt);
        }
        Ok(())
    }

    /// Configuration for the current revision, excluding conversations.
    pub fn configuration(&self) -> Result<Value> {
        self.config.join()
    }

    /// Number of persisted turns per room. An absent key means a new room.
    pub fn counts(&self) -> &HashMap<String, usize> {
        &self.counts
    }

    /// Apply a configuration and conversation delta as one new revision.
    /// New rooms are supplied in UI order, newest first.
    pub fn save(
        &mut self,
        config: Value,
        changes: &[RoomChange<'_>],
        deleted: &[&str],
        delivery: Option<&Delivery<'_>>,
    ) -> Result<()> {
        let next = Config::split(config)?;
        let tx = self.db.immediate()?;
        next.write(&tx, &self.config, self.revision)?;
        let mut touched = HashSet::new();
        let mut updated = Vec::new();
        // Never let the v1 foreign-key cascade discard an unacknowledged reply.
        let delete_room = "DELETE FROM rooms WHERE id=?1 AND NOT EXISTS
                           (SELECT 1 FROM pending_deliveries WHERE room=?1)";
        for id in deleted {
            if !touched.insert(*id) || tx.write(delete_room, &params![id])? != 1 {
                return Err(Error::Conflict);
            }
        }
        for change in changes.iter().rev() {
            if !touched.insert(change.id) {
                return Err(Error::Conflict);
            }
            let count = self.save_room(change)?;
            updated.push((change.id, count));
        }
        if let Some(d) = delivery {
            tx.write(
                "INSERT INTO pending_deliveries VALUES(?,?,?,?,?,?,?)",
                &params![d.id, d.route, d.room, d.service, d.event, d.body, d.created],
            )?;
        }
        tx.commit()?;
        self.config = next;
        self.revision += 1;
        for id in deleted {
            self.counts.remove(*id);
        }
        for (id, count) in updated {
            self.counts.insert(id.to_owned(), count);
        }
        Ok(())
    }

    /// Transfer unfinished internal handoffs. The dispatch key is idempotent,
    /// including a crash between committing dispatch and deleting the intent.
    pub fn transfer_deliveries(&self, dispatch: &Store) -> Result<()> {
        self.transfer_pending(dispatch, None, None).map(|_| ())
    }

    /// Retry only this channel's internal handoffs. Return the number transferred
    /// so an idle poll does not invalidate the workspace snapshot.
    pub fn transfer_route_deliveries(&self, dispatch: &Store, route: &str) -> Result<usize> {
        self.transfer_pending(dispatch, None, Some(route))
    }

    fn transfer_pending(
        &self,
        dispatch: &Store,
        room: Option<&str>,
        route: Option<&str>,
    ) -> Result<usize> {
        let pending = self.db.read(
            "SELECT id,route,room,service,event,body,created FROM pending_deliveries
             WHERE (?1 IS NULL OR room=?1) AND (?2 IS NULL OR route=?2) ORDER BY rowid",
            &params![room, route],
        )?;
        let count = pending.len();
        for r in pending {
            let id: String = r.get(0)?;
            let event: Option<String> = r.get(4)?;
            dispatch.accept_delivery(&Delivery {
                id: &id,
                route: &r.get::<String>(1)?,
                room: &r.get::<String>(2)?,
                service: &r.get::<String>(3)?,
                event: event.as_deref(),
                body: &r.get::<String>(5)?,
                created: r.get(6)?,
            })?;
            self.db
                .write("DELETE FROM pending_deliveries WHERE id=?", &params![id])?;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
