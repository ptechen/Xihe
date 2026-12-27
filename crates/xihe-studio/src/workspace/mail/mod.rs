//! Commit inputs before advancing the transport cursor. Never replay an ambiguous send.

mod inbox;
mod outbox;
#[cfg(test)]
mod tests;

use super::*;
use outbox::DeliverPending;
use std::{path::Path, sync::atomic::Ordering, time::Duration};
use xihe_sqlite::{OptionalExtension, Store, params};

impl Workspace {
    pub(super) fn open_mail(root: &Path) -> Result<Store> {
        let path = root.join("dispatch.sqlite");
        if path.is_symlink() {
            return Err("消息库路径无效".into());
        }
        if !path.exists() {
            let mut opt = fs::OpenOptions::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opt.mode(0o600);
            }
            opt.create_new(true)
                .write(true)
                .open(&path)
                .map_err(|e| e.to_string())?;
        }
        let db = Store::open(path).map_err(|e| e.to_string())?;
        db.init_dispatch().map_err(|e| e.to_string())?;
        Ok(db)
    }
    pub(super) fn mail(&self) -> xihe_sqlite::Result<MutexGuard<'_, Store>> {
        self.db.lock().map_err(|_| xihe_sqlite::Error::Closed)
    }
    pub(super) fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }
    pub(super) fn version(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub(super) fn mail_snapshot(&self) -> Result<(Vec<RemoteGrant>, Vec<Delivery>)> {
        let db = self.mail()?;
        let grants = db
            .channel_grants([], |r| {
                Ok(RemoteGrant {
                    profile: r.get(3)?,
                    route: r.get(0)?,
                    agent: r.get(1)?,
                    model: r.get(2)?,
                })
            })?
            .collect::<xihe_sqlite::Result<_>>()?;
        let deliveries = db
            .recent_deliveries([], |r| {
                Ok(Delivery {
                    id: r.get(0)?,
                    route: r.get(1)?,
                    task: r.get(2)?,
                    service: r.get(3)?,
                    status: r.get(4)?,
                    created: r.get(5)?,
                    attempts: r.get(6)?,
                    receipt: r.get(7)?,
                })
            })?
            .collect::<xihe_sqlite::Result<_>>()?;
        Ok((grants, deliveries))
    }
    pub(super) fn channel_history(
        &self,
        route: &str,
        event: &str,
        model: &Model,
    ) -> Result<History> {
        let rooms: Vec<String> = self
            .mail()?
            .context_rooms(xihe_sqlite::params![route, event])?
            .collect::<xihe_sqlite::Result<_>>()?;
        // A desktop follow-up in the same room is private. Only the first incoming turn can be replayed.
        let mut turns = Vec::new();
        for id in rooms.iter().rev() {
            if let Some(t) = self.first_turn(id)? {
                turns.push(t);
            }
        }
        let reference = self
            .mail()?
            .topic_answers(params![route, event], |row| {
                Ok(Turn {
                    question: row.get(0)?,
                    answer: row.get(1)?,
                    model: model.id.clone(),
                    ..Default::default()
                })
            })
            .optional()?;
        if let Some(reference) = reference {
            turns.insert(0, reference)
        }
        Ok(History::select(model, &turns))
    }
    pub(super) fn clear_channel(&self, route: &str) -> Result<()> {
        // Serialize with forwarding, always locking the library before dispatch.
        let library = self.library()?;
        let dispatch = self.mail()?;
        library.discard_route_deliveries(route)?;
        dispatch.clear_channel(route)?;
        self.changed();
        Ok(())
    }
    pub(super) fn start_mail(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(ws) = weak.upgrade() else { break };
                let channels = match ws.lock() {
                    Ok(s) => s.channels.values().cloned().collect::<Vec<_>>(),
                    Err(_) => break,
                };
                for c in channels {
                    if let Err(e) = ws
                        .process_inbox(&c)
                        .and(ws.channel_notices(&c))
                        .and(ws.drain(c.clone()))
                    {
                        ws.channel_status(&c, &e);
                    }
                }
                drop(ws);
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
}
