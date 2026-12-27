use super::*;

#[derive(Serialize)]
pub(super) struct Goal {
    id: String,
    question: String,
    profile: String,
    period: u64,
    remaining: u64,
    due: u64,
    paused: bool,
    last: Option<String>,
    revision: u64,
}

impl Host {
    pub(super) fn goals(&self) -> Result<Vec<Goal>> {
        Ok(self
            .db
            .goals([], |r| {
                Ok(Goal {
                    id: r.get(0)?,
                    question: r.get(1)?,
                    profile: r.get(2)?,
                    period: r.get(3)?,
                    remaining: r.get(4)?,
                    due: r.get(5)?,
                    paused: r.get(6)?,
                    last: r.get(7)?,
                    revision: r.get(8)?,
                })
            })?
            .collect::<xihe_sqlite::Result<_>>()?)
    }

    pub(super) fn goal(&mut self, req: Request) -> Result<Value> {
        if let Some(key) = self.duplicate("agenda", &req.event)? {
            return Ok(json!({"goal":key}));
        }
        let tx = self.db.transaction()?;
        let key = if req.action == "schedule" {
            req.validate_input()?;
            let profile = self.profiles.resolve(&req.profile, &req.question)?;
            let period = req
                .period
                .filter(|p| (60..=2592000).contains(p))
                .ok_or("invalid period")?;
            let count = req
                .count
                .filter(|c| (1..=10000).contains(c))
                .ok_or("invalid count")?;
            if tx.active_goals([])? >= 64 {
                return Err("agenda full".into());
            }
            let key = Uuid::new_v4().simple().to_string();
            tx.add_goal(params![
                key,
                req.question,
                req.source,
                profile.name,
                period,
                count,
                now()?
            ])?;
            key
        } else {
            let args = params![req.key, req.revision];
            let changed = match req.action.as_str() {
                "remove" => tx.remove_goal(args),
                "pause" => tx.pause_goal(args),
                "continue" => tx.resume_goal(args),
                _ => return Err("unknown agenda action".into()),
            }?;
            if changed != 1 {
                return Err("stale goal".into());
            }
            req.key
        };
        tx.record_agenda(params![req.event, key])?;
        tx.commit()?;
        Ok(json!({"goal":key}))
    }
    fn pause_goal(&self, key: &str) -> Result<()> {
        self.db.block_goal(xihe_sqlite::params![key])?;
        Ok(())
    }
}

impl ScheduleTasks for Desk {
    fn tick(&self, time: u64) -> Result<()> {
        tokio::runtime::Handle::try_current()?;
        let mut host = self.lock()?;
        for goal in host.goals()? {
            if host.workers.len() >= LIMIT {
                break;
            }
            if goal.paused || goal.due > time {
                continue;
            }
            if let Some(last) = goal.last {
                match host.row(&last)?.state.as_str() {
                    "approval" | "review" | "running" | "suspended" => continue,
                    "interrupted" => {
                        host.pause_goal(&goal.id)?;
                        continue;
                    }
                    _ => {}
                }
            }
            let due = time
                .checked_add(goal.period)
                .filter(|n| i64::try_from(*n).is_ok())
                .ok_or("invalid schedule time")?;
            let source = host.db.goal_source(xihe_sqlite::params![&goal.id])?;
            // 如果任务已落盘而剩余次数尚未更新，重启后同一事件只读取原记录。
            let req = Request {
                event: format!("{}-{}", goal.id, goal.remaining),
                action: "submit".into(),
                question: goal.question,
                source,
                profile: goal.profile,
                ..Default::default()
            };
            let Ok(row) = host.task("schedule", req) else {
                host.pause_goal(&goal.id)?;
                continue;
            };
            host.db.advance_goal(params![row.id, due, goal.id])?;
        }
        Ok(())
    }
    fn recover(&self) -> Result<()> {
        tokio::runtime::Handle::try_current()?;
        let mut host = self.lock()?;
        for key in host.db.suspended_tasks()? {
            if host.workers.len() >= LIMIT {
                break;
            }
            let revision = host.row(&key)?.revision;
            let req = Request {
                event: format!("{key}-{revision}"),
                key,
                revision: Some(revision),
                action: "resume".into(),
                ..Default::default()
            };
            if host.task("recovery", req).is_err() {
                tracing::warn!("cannot resume saved task");
            }
        }
        Ok(())
    }
}
