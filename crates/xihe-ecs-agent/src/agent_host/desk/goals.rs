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
            .prepare(
                "SELECT id,question,profile,period,remaining,due,paused,last,version
            FROM goals WHERE remaining>0 ORDER BY due,rowid",
            )?
            .query_map([], |r| {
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
            .collect::<rusqlite::Result<_>>()?)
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
            if tx.query_row("SELECT COUNT(*) FROM goals WHERE remaining>0", [], |r| {
                r.get::<_, u64>(0)
            })? >= 64
            {
                return Err("agenda full".into());
            }
            let key = Uuid::new_v4().simple().to_string();
            tx.execute(
                "INSERT INTO goals VALUES(?,?,?,?,?,?,?,0,NULL,0)",
                params![
                    key,
                    req.question,
                    req.source,
                    profile.name,
                    period,
                    count,
                    now()?
                ],
            )?;
            key
        } else {
            let sql = match req.action.as_str() {
                "remove" => "UPDATE goals SET remaining=0,source='',paused=1,version=version+1",
                "pause" => "UPDATE goals SET paused=1,version=version+1",
                "continue" => {
                    "UPDATE goals SET paused=0,version=version+1,
                    last=CASE WHEN paused=1 AND EXISTS(
                        SELECT 1 FROM tasks WHERE tasks.id=goals.last AND state='interrupted'
                    ) THEN NULL ELSE last END"
                }
                _ => return Err("unknown agenda action".into()),
            };
            if tx.execute(
                &format!("{sql} WHERE id=? AND version=? AND remaining>0"),
                params![req.key, req.revision],
            )? != 1
            {
                return Err("stale goal".into());
            }
            req.key
        };
        tx.execute(
            "INSERT INTO events VALUES('agenda',?,?)",
            params![req.event, key],
        )?;
        tx.commit()?;
        Ok(json!({"goal":key}))
    }
    fn pause_goal(&self, key: &str) -> Result<()> {
        self.db.execute(
            "UPDATE goals SET paused=1,version=version+1 WHERE id=?",
            [key],
        )?;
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
            let source =
                host.db
                    .query_row("SELECT source FROM goals WHERE id=?", [&goal.id], |r| {
                        r.get(0)
                    })?;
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
            host.db.execute(
                "UPDATE goals SET remaining=remaining-1,last=?,due=?,version=version+1 WHERE id=?",
                params![row.id, due, goal.id],
            )?;
        }
        Ok(())
    }
    fn recover(&self) -> Result<()> {
        tokio::runtime::Handle::try_current()?;
        let mut host = self.lock()?;
        for key in host.keys("SELECT id FROM tasks WHERE state='suspended' ORDER BY rowid")? {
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
