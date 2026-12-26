//! Route-scoped access to the existing board. The host authenticates the route.
use super::*;

/// A separate, revocable grant for each paired device or channel identity.
pub trait RemoteTasks {
    /// Submit a sandboxed copy or decide one of this route's own tasks.
    fn remote(&self, grant: Uuid, request: Request) -> Result<Value>;
    /// Changes awaiting a durable handoff to the host's delivery queue.
    fn notices(&self, grant: Uuid) -> Result<Vec<Value>>;
    /// Acknowledge only the version already persisted by the host.
    fn queued(&self, grant: Uuid, task: &str, revision: u64) -> Result<()>;
}

impl RemoteTasks for Desk {
    fn remote(&self, grant: Uuid, mut request: Request) -> Result<Value> {
        let channel = format!("remote/{grant}");
        if request.event.is_empty()
            || request.event.len() > 200
            || !matches!(
                request.action.as_str(),
                "submit"
                    | "status"
                    | "approve"
                    | "deny"
                    | "accept"
                    | "reject"
                    | "cancel"
                    | "resume"
            )
        {
            return Err("invalid remote command".into());
        }
        let mut h = self.lock()?;
        if request.action == "submit" {
            request.profile = "default".into();
        } else if h.row(&request.key)?.channel != channel {
            return Err("unknown remote task".into());
        }
        if matches!(request.action.as_str(), "approve" | "accept") {
            let until: u64 = h.db.query_row(
                "SELECT expires FROM decision_window WHERE task=?",
                [&request.key],
                |r| r.get(0),
            )?;
            if now()? > until {
                return Err("remote approval expired".into());
            }
        }
        let row = h.task(&channel, request)?;
        if row.channel != channel {
            return Err("unknown remote task".into());
        }
        Ok(serde_json::to_value(row)?)
    }
    fn notices(&self, grant: Uuid) -> Result<Vec<Value>> {
        let h = self.lock()?;
        let mut q=h.db.prepare("SELECT t.id FROM tasks t LEFT JOIN remote_notice n ON n.task=t.id
            WHERE t.channel=? AND t.state!='running' AND coalesce(n.revision,-1)<t.revision ORDER BY t.rowid LIMIT 32")?;
        q.query_map([format!("remote/{grant}")], |r| r.get::<_, String>(0))?
            .map(|key| Ok(serde_json::to_value(h.row(&key?)?)?))
            .collect()
    }
    fn queued(&self, grant: Uuid, task: &str, revision: u64) -> Result<()> {
        self.lock()?.db.execute("INSERT INTO remote_notice SELECT id,?1 FROM tasks WHERE id=?2 AND channel=?3 AND revision>=?1
            ON CONFLICT(task) DO UPDATE SET revision=max(revision,excluded.revision)",params![revision,task,format!("remote/{grant}")])?;
        Ok(())
    }
}
