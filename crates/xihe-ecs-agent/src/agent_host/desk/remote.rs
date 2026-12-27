//! Route-scoped access to the existing board. The host authenticates the route.

use super::*;

/// A separate, revocable grant for each paired device or channel identity.
pub trait RemoteTasks {
    /// Submit a sandboxed copy or decide one of this route's own tasks.
    fn remote(&self, grant: Uuid, request: Request) -> Result<Value>;
    /// The authenticated host supplies the approved profile, never the remote message.
    fn remote_profile(&self, grant: Uuid, request: Request, profile: &str) -> Result<Value>;
    /// Recent task identifiers and states for one authorized route.
    fn recent_remote(&self, grant: Uuid) -> Result<Vec<(String, String, u64)>>;
    /// Resolve a topic's task identifiers without widening access beyond the grant.
    fn remote_states(&self, grant: Uuid, tasks: &[String]) -> Result<Vec<(String, String, u64)>>;
    /// Changes awaiting a durable handoff to the host's delivery queue.
    fn notices(&self, grant: Uuid) -> Result<Vec<Value>>;
    /// Acknowledge only the version already persisted by the host.
    fn queued(&self, grant: Uuid, task: &str, revision: u64) -> Result<()>;
}

impl RemoteTasks for Desk {
    fn remote(&self, grant: Uuid, request: Request) -> Result<Value> {
        self.remote_profile(grant, request, "default")
    }
    fn remote_profile(&self, grant: Uuid, mut request: Request, profile: &str) -> Result<Value> {
        if profile.is_empty() || profile == "auto" {
            return Err("missing remote profile".into());
        }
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
            request.profile = profile.into();
        } else if h.row(&request.key)?.channel != channel {
            return Err("unknown remote task".into());
        }
        if matches!(request.action.as_str(), "approve" | "accept") {
            let until: u64 = h.db.remote_expiry(xihe_sqlite::params![&request.key])?;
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
    fn recent_remote(&self, grant: Uuid) -> Result<Vec<(String, String, u64)>> {
        let h = self.lock()?;

        Ok(h.db
            .recent_remote(xihe_sqlite::params![format!("remote/{grant}")])?
            .collect::<xihe_sqlite::Result<_>>()?)
    }
    fn remote_states(&self, grant: Uuid, tasks: &[String]) -> Result<Vec<(String, String, u64)>> {
        let h = self.lock()?;

        Ok(h.db
            .remote_states(params![
                format!("remote/{grant}"),
                serde_json::to_string(tasks)?
            ])?
            .collect::<xihe_sqlite::Result<_>>()?)
    }
    fn notices(&self, grant: Uuid) -> Result<Vec<Value>> {
        let h = self.lock()?;

        h.db.pending_notices(xihe_sqlite::params![format!("remote/{grant}")])?
            .map(|key| Ok(serde_json::to_value(h.row(&key?)?)?))
            .collect()
    }
    fn queued(&self, grant: Uuid, task: &str, revision: u64) -> Result<()> {
        self.lock()?
            .db
            .mark_notified(params![revision, task, format!("remote/{grant}")])?;
        Ok(())
    }
}
