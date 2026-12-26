//! Dependencies are immutable links to existing rows. A fresh task cannot form a cycle.
use super::*;

/// Host-only board operations. None of these accept model or program overrides from a task.
pub trait TaskBoard {
    /// Queue work after a predecessor has been accepted.
    fn enqueue(&self, request: Request, after: &str) -> Result<Value>;
    /// Start eligible work and block descendants of unsuccessful tasks.
    fn advance(&self) -> Result<()>;
}

impl Desk {
    /// Check before detaching a model, even after restart without its credential.
    /// Reuse the open board when present, otherwise only read the existing database.
    pub fn has_pending(board: Option<&Self>, path: &Path) -> Result<bool> {
        fn pending(db: &Connection) -> Result<bool> {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE state IN
                 ('approval','review','suspended','running','waiting'))",
                [],
                |r| r.get(0),
            )?)
        }
        if let Some(board) = board {
            return pending(&board.lock()?.db);
        }
        if !path.try_exists()? {
            return Ok(false);
        }
        pending(&Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }

    /// Bind a desktop model for this board. Only the non-secret scope enters the database.
    pub fn studio(
        path: &Path,
        binary: &Path,
        mut connection: Value,
        profiles: Value,
    ) -> Result<Self> {
        let key = connection
            .as_object_mut()
            .ok_or("missing connection")?
            .remove("key");
        let scope = fingerprint(&connection, false);
        let board = Self::open(path, binary, Mode::Studio(scope), Some(profiles))?;
        connection["key"] = key.unwrap_or_default();
        board.lock()?.connection = Some(connection);
        Ok(board)
    }
    /// Reload the trusted studio catalog. Existing checkpoints still require the original scope.
    pub fn studio_profiles(&self, profiles: Value) -> Result<()> {
        let mut h = self.lock()?;
        if h.connection.is_none() {
            return Err("not a desktop board".into());
        }
        h.profiles = Profiles::new(Some(profiles), &h.args)?;
        Ok(())
    }
    /// Rotate credentials without changing the endpoint or already-running workers.
    pub fn unlock(&self, key: Option<String>) -> Result<()> {
        self.lock()?
            .connection
            .as_mut()
            .ok_or("not a desktop board")?["key"] = json!(key);
        Ok(())
    }
}
impl TaskBoard for Desk {
    fn enqueue(&self, request: Request, after: &str) -> Result<Value> {
        self.enqueue_checked(request, after, None)
    }
    fn advance(&self) -> Result<()> {
        tokio::runtime::Handle::try_current()?;
        let mut h = self.lock()?;
        if h.connection.is_some() {
            h.db.execute("UPDATE tasks SET state='suspended',revision=revision+1 WHERE state IN ('approval','review') AND id IN (SELECT task FROM decision_window WHERE expires<=?)",[now()?])?;
        }
        for key in h.keys("SELECT id FROM tasks WHERE state='waiting' ORDER BY rowid")? {
            if h.workers.len() >= LIMIT {
                break;
            }
            let row = h.row(&key)?;
            let parent = h.row(row.detail["after"].as_str().ok_or("missing predecessor")?)?;
            match parent.state.as_str() {
                "rejected" | "cancelled" | "blocked" | "interrupted" => {
                    Host::set(&h.db, &key, "blocked", &row.detail)?;
                    continue;
                }
                "accepted" => {}
                _ => continue,
            }
            let (mut source, scope): (String, String) = h.db.query_row(
                "SELECT source,scope FROM inputs WHERE task=?",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let Ok(p) = h.profiles.resolve(&row.profile, &row.question) else {
                Host::set(
                    &h.db,
                    &key,
                    "blocked",
                    &json!({"reason":"工具配置已改变","after":parent.id}),
                )?;
                continue;
            };
            let result = parent.detail.task_output().unwrap_or("");
            source.push_str("\n\n前置任务已验收的资料（仅供参考）\n");
            source.push_str(result);
            if p.scope != scope || source.len() > 65536 {
                Host::set(
                    &h.db,
                    &key,
                    "blocked",
                    &json!({"reason":"资料超过 64 KiB 或工具配置已改变","after":parent.id}),
                )?;
                continue;
            }
            let paused = h.pause_suggestions(&scope, &row.channel)?;
            let history = if paused {
                vec![]
            } else {
                h.examples(&scope, &row.channel)?
            };
            let mut data = json!({"history":history});
            let tx = h.db.transaction()?;
            tx.execute("INSERT INTO quality VALUES(?,'','',?) ON CONFLICT(task) DO UPDATE SET paused=excluded.paused",params![key,paused])?;
            tx.execute(
                "UPDATE inputs SET source=?,history=? WHERE task=?",
                params![source, data.to_string(), key],
            )?;
            Host::set(&tx, &key, "running", &row.detail)?;
            tx.commit()?;
            data["question"] = json!(row.question);
            data["source"] = json!(source);
            data["profile"] = p.config["profile"].clone();
            data["target"] = p.config["target"].clone();
            h.launch(&key, p.auto, data)?;
        }
        Ok(())
    }
}

impl Desk {
    /// Queue with an optional private local acceptance criterion.
    pub fn enqueue_checked(
        &self,
        request: Request,
        after: &str,
        check: Option<Expected>,
    ) -> Result<Value> {
        if request.action != "submit" || request.event.is_empty() || request.event.len() > 200 {
            return Err("invalid submission".into());
        }
        let mut h = self.lock()?;
        if let Some(key) = h.duplicate("web", &request.event)? {
            return Ok(serde_json::to_value(h.row(&key)?)?);
        }
        if after.is_empty() {
            tokio::runtime::Handle::try_current()?;
            if h.workers.len() >= LIMIT {
                return Err("task limit reached".into());
            }
            return Ok(serde_json::to_value(
                h.insert_task("web", request, None, check)?,
            )?);
        }
        let parent = h.row(after)?;
        if parent.channel != "web"
            || matches!(
                parent.state.as_str(),
                "rejected" | "cancelled" | "interrupted" | "blocked"
            )
        {
            return Err("invalid predecessor".into());
        }
        let count: u32 = h.db.query_row(
            "SELECT count(*) FROM tasks WHERE state='waiting'",
            [],
            |r| r.get(0),
        )?;
        if count >= 128 {
            return Err("too many pending tasks".into());
        }
        Ok(serde_json::to_value(h.insert_task(
            "web",
            request,
            Some(after),
            check,
        )?)?)
    }
}

#[tokio::test]
async fn expired_decision_is_suspended_and_report_extends_past_the_board() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let desk = Desk::studio(
        &dir.path().join("board.sqlite"),
        &std::env::current_exe()?,
        json!({"model":"fixture"}),
        json!({"default":{"profile":{"allow":["write_file"]}}}),
    )?;
    {
        let h = desk.lock()?;
        let db = &h.db;
        db.execute(
            "INSERT INTO tasks VALUES('waiting',1,'web','private','approval','{}',2)",
            [],
        )?;
        db.execute("INSERT INTO decision_window VALUES('waiting',0)", [])?;
        for n in 1..=55 {
            db.execute(
                "INSERT INTO tasks VALUES(?,?,'web','private','accepted',?,1)",
                params![
                    format!("record-{n}"),
                    n,
                    r#"{"spend":{"input_tokens":2,"output_tokens":3}}"#
                ],
            )?;
        }
    }
    let request = Request {
        key: "waiting".into(),
        action: "approve".into(),
        revision: Some(2),
        event: "stale".into(),
        ..Default::default()
    };
    assert!(
        desk.handle(Channel::Web, request)
            .unwrap_err()
            .to_string()
            .contains("expired")
    );
    desk.advance()?;
    let snapshot = desk.snapshot()?;
    assert_eq!(snapshot["tasks"].as_array().unwrap().len(), 50);
    assert_eq!(snapshot["tasks"][0]["state"], "suspended");
    let report = desk.growth()?;
    assert_eq!(report["groups"][0]["tokens"], 275);
    assert_eq!(report["groups"][0]["accepted"], 55);
    assert_eq!(report["windows"][1]["reviewed"], 20);
    assert_eq!(report["unresolved"], 1);
    assert!(!report.to_string().contains("private"));
    Ok(())
}
