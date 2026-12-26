//! Commit inputs before advancing the transport cursor. Never replay an ambiguous send.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::atomic::Ordering, time::Duration};

impl Workspace {
    pub(super) fn open_mail(root: &Path) -> Result<Connection> {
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
        let db = Connection::open(path).map_err(|e| e.to_string())?;
        db.execute_batch("PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS history(digest TEXT PRIMARY KEY, data BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS vault(id TEXT PRIMARY KEY,slot TEXT UNIQUE,model TEXT,agent TEXT,preferred INTEGER);
            CREATE TABLE IF NOT EXISTS grants(route TEXT PRIMARY KEY, token TEXT UNIQUE, agent TEXT, model TEXT);
            CREATE TABLE IF NOT EXISTS permissions(token TEXT PRIMARY KEY,kind TEXT,profile TEXT);
            CREATE TABLE IF NOT EXISTS inbound(route TEXT, event TEXT, body TEXT, state TEXT, room TEXT, PRIMARY KEY(route,event));
            CREATE TABLE IF NOT EXISTS context(route TEXT,event TEXT,topic TEXT,authority TEXT,PRIMARY KEY(route,event));
            CREATE TABLE IF NOT EXISTS replies(id TEXT PRIMARY KEY,reply TEXT,receipt TEXT DEFAULT '');
            CREATE TABLE IF NOT EXISTS followups(route TEXT,topic TEXT,question TEXT,answer TEXT,PRIMARY KEY(route,topic));
            CREATE TABLE IF NOT EXISTS origins(task TEXT PRIMARY KEY,route TEXT,event TEXT,topic TEXT);
            CREATE INDEX IF NOT EXISTS origin_topic ON origins(route,topic);
            CREATE INDEX IF NOT EXISTS incoming ON inbound(route,state);
            CREATE TABLE IF NOT EXISTS outbox(id TEXT PRIMARY KEY, route TEXT, task TEXT, service TEXT, body TEXT, status TEXT, created INTEGER, attempts INTEGER DEFAULT 0);
            CREATE INDEX IF NOT EXISTS outgoing ON outbox(route,status);
            CREATE TABLE IF NOT EXISTS cursors(route TEXT PRIMARY KEY, since INTEGER);
            DELETE FROM grants WHERE route LIKE 'hook:%';
            DELETE FROM permissions WHERE token NOT IN (SELECT token FROM grants);
            UPDATE outbox SET status='recover' WHERE status='preparing';
            UPDATE outbox SET status='unknown' WHERE status='sending';
            UPDATE inbound SET state='interrupted' WHERE state='started';
        ").map_err(|e|e.to_string())?;
        Ok(db)
    }
    pub(super) fn query<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let db = self.db.lock().map_err(|_| "消息库暂不可用")?;
        f(&db).map_err(|e| format!("消息库操作失败，{e}"))
    }
    pub(super) fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }
    pub(super) fn version(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub(super) fn mail_snapshot(&self) -> Result<(Vec<RemoteGrant>, Vec<Delivery>)> {
        self.query(|db| {
            let grants = db
                .prepare("SELECT route,agent,model,coalesce(kind,'default') FROM grants LEFT JOIN permissions USING(token)")?
                .query_map([], |r| {
                    Ok(RemoteGrant {
                        profile:r.get(3)?,
                        route: r.get(0)?,
                        agent: r.get(1)?,
                        model: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let deliveries = db
                .prepare(
                    "SELECT id,route,task,service,status,created,attempts,coalesce(receipt,'')
                 FROM outbox o LEFT JOIN replies USING(id)
                 ORDER BY status IN ('failed','unknown') DESC,o.rowid DESC LIMIT 100",
                )?
                .query_map([], |r| {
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
                .collect::<rusqlite::Result<_>>()?;
            Ok((grants, deliveries))
        })
    }
    pub(super) fn channel_history(
        &self,
        route: &str,
        event: &str,
        model: &Model,
        data: &Library,
    ) -> Result<History> {
        let rooms: Vec<String> = self.query(|db| {
            db.prepare(
                "SELECT i.room FROM inbound i JOIN context c USING(route,event) WHERE
                i.route=?1 AND i.state='done' AND i.room!='' AND c.topic=coalesce((SELECT
                topic FROM context WHERE route=?1 AND event=?2),'') ORDER BY i.rowid DESC
                LIMIT 12",
            )?
            .query_map([route, event], |r| r.get(0))?
            .collect()
        })?;
        // A desktop follow-up in the same room is private. Only the first incoming turn can be replayed.
        let mut turns: Vec<_> = rooms
            .iter()
            .rev()
            .filter_map(|id| {
                data.rooms
                    .iter()
                    .find(|r| r.id == *id)?
                    .turns
                    .first()
                    .cloned()
            })
            .collect();
        let reference = self.query(|db| {
            db.query_row(
                "SELECT question,answer FROM followups JOIN context USING(route,topic)
             WHERE route=? AND event=?",
                params![route, event],
                |row| {
                    Ok(Turn {
                        question: row.get(0)?,
                        answer: row.get(1)?,
                        model: model.id.clone(),
                        ..Default::default()
                    })
                },
            )
            .optional()
        })?;
        if let Some(reference) = reference {
            turns.insert(0, reference)
        }
        Ok(History::select(model, &turns))
    }
    pub(super) fn since(&self, c: &Channel) -> Result<u64> {
        self.query(|db| {
            db.execute(
                "INSERT OR IGNORE INTO cursors VALUES(?,?)",
                params![c.id, jobs::now()],
            )?;
            db.query_row("SELECT since FROM cursors WHERE route=?", [&c.id], |r| {
                r.get(0)
            })
        })
    }
    pub(super) fn receive(&self, c: &Channel, event: &str, text: &str, topic: &str) -> Result<()> {
        self.receive_bound(c, event, text, topic, None)
    }
    pub(super) fn receive_bound(
        &self,
        c: &Channel,
        event: &str,
        text: &str,
        topic: &str,
        grant: Option<&str>,
    ) -> Result<()> {
        if *c.cancel.borrow() {
            return Err("连接已断开".into());
        }
        let added = self.query(|db| {
            let tx = db.unchecked_transaction()?;
            let text = if let Some(expected) = grant
                && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM grants WHERE route=? AND token=?)",
                    params![c.id, expected],
                    |r| r.get::<_, bool>(0),
                )? {
                "/file"
            } else {
                text
            };
            let n = tx.execute(
                "INSERT OR IGNORE INTO inbound VALUES(?,?,?,'new','')",
                params![c.id, event, text],
            )?;
            if n == 1 {
                tx.execute(
                    "INSERT INTO context VALUES(?1,?2,?3,(SELECT token FROM grants WHERE
                route=?1))",
                    params![c.id, event, topic],
                )?;
            }
            tx.commit()?;
            Ok(n)
        })?;
        if added != 0 {
            self.changed()
        }
        Ok(())
    }
    pub(super) fn prepare_delivery(&self, c: &Channel, room: &str) -> Result<()> {
        self.query(|db| {
            db.execute(
                "INSERT INTO outbox(id,route,task,service,body,status,created)
                VALUES(?,?,?,?,'','preparing',?)",
                params![room, c.id, room, c.info.service, jobs::now()],
            )
        })?;
        Ok(())
    }
    pub(super) fn queue_answer(
        &self,
        c: &Channel,
        room: &str,
        event: Option<&str>,
        text: &str,
    ) -> Result<()> {
        if *c.cancel.borrow() {
            return Err("原渠道已断开".into());
        }
        let id = event
            .map(|e| format!("{}:{e}", c.id))
            .unwrap_or_else(|| room.into());
        self.query(|db| {
            let tx = db.unchecked_transaction()?;
            if let Some(event) = event {
                tx.execute(
                    "INSERT OR IGNORE INTO replies(id,reply) SELECT ?1,event FROM context WHERE
                route=?2 AND event=?3 AND topic!=''",
                    params![id, c.id, event],
                )?;
                tx.execute(
                    "UPDATE inbound SET state='done',body='',room=? WHERE route=? AND event=?",
                    params![room, c.id, event],
                )?;
            }
            tx.execute(
                "INSERT INTO outbox(id,route,task,service,body,status,created)
                VALUES(?,?,?,?,?,'queued',?) ON CONFLICT(id) DO UPDATE SET
                body=excluded.body,status='queued' WHERE outbox.status IN
                ('preparing','recover') AND outbox.route=excluded.route",
                params![id, c.id, room, c.info.service, text, jobs::now()],
            )?;
            tx.commit()
        })?;
        self.changed();
        Ok(())
    }
    pub(super) fn retry_delivery(&self, id: &str) -> Result<()> {
        let s = self.lock()?;
        let route: String = self
            .query(|db| db.query_row("SELECT route FROM outbox WHERE id=?", [id], |r| r.get(0)))?;
        if !s.channels.contains_key(&route) {
            return Err("请先恢复原渠道".into());
        }
        let n = self.query(|db| {
            db.execute(
                "UPDATE outbox SET status='queued' WHERE id=? AND status IN
                ('failed','unknown')",
                [id],
            )
        })?;
        if n != 1 {
            return Err("投递状态已改变".into());
        }
        self.changed();
        Ok(())
    }
    pub(super) fn clear_channel(&self, route: &str) -> Result<()> {
        self.revoke_route(route)?;
        self.query(|db| {
            let tx = db.unchecked_transaction()?;
            tx.execute("DELETE FROM context WHERE route=?", [route])?;
            tx.execute("DELETE FROM inbound WHERE route=?", [route])?;
            tx.execute("DELETE FROM cursors WHERE route=?", [route])?;
            tx.execute(
                "DELETE FROM outbox WHERE route=? AND status!='sent'",
                [route],
            )?;
            tx.commit()
        })
    }
    fn recover_replies(&self, c: &Channel) -> Result<()> {
        // The first saved answer is immutable for delivery. Never include a desktop follow-up.
        let pending: Vec<(Option<String>, String)> = self.query(|db| {
            db.prepare(
                "SELECT event,room FROM inbound WHERE route=?1 AND state='interrupted'
                 UNION ALL SELECT NULL,task FROM outbox WHERE route=?1 AND status='recover'",
            )?
            .query_map([&c.id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
        })?;
        for (event, room) in pending {
            let answer = self
                .lock()?
                .saved
                .data
                .rooms
                .iter()
                .find(|r| r.id == room)
                .and_then(|r| r.turns.first())
                .filter(|turn| turn.error.is_empty())
                .map(|turn| turn.answer.clone())
                .unwrap_or_else(|| "上次运行中断，未自动重试。请核对后重新提交。".into());
            self.queue_answer(c, &room, event.as_deref(), &answer)?;
        }
        Ok(())
    }
    fn process_inbox(self: &Arc<Self>, c: &Channel) -> Result<()> {
        self.recover_replies(c)?;
        let next: Option<(String, String)> = self.query(|db| {
            db.query_row(
                "SELECT event,body FROM inbound WHERE route=?1 AND state='new' AND (body
                LIKE '/approve %' OR body LIKE '/deny %' OR body LIKE '/accept %' OR body
                LIKE '/reject %' OR NOT EXISTS (SELECT 1 FROM inbound WHERE route=?1 AND
                state='started')) ORDER BY body LIKE '/task %',rowid LIMIT 1",
                [&c.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })?;
        let Some((event, text)) = next else {
            return Ok(());
        };
        if super::remote::command(&text) {
            match self.remote_command(&c.id, &event, &text) {
                Ok(reply) => return self.queue_answer(c, "", Some(&event), &reply),
                Err(e) if e == "等待模型连接" => return Err(e),
                Err(e) => return self.queue_answer(c, "", Some(&event), &e),
            }
        }
        let claimed = self.query(|db| {
            db.execute(
                "UPDATE inbound SET state='started' WHERE route=?1 AND event=?2 AND NOT
                EXISTS(SELECT 1 FROM inbound WHERE route=?1 AND state='started')",
                params![c.id, event],
            )
        })?;
        if claimed == 0 {
            return Ok(());
        }
        if self
            .start(
                c.info.agent.clone(),
                String::new(),
                Plan {
                    text,
                    deliver: true,
                    ..Default::default()
                },
                Origin::Incoming(c.info.model.clone(), c.id.clone(), event.clone()),
            )
            .is_err()
        {
            self.query(|db| {
                db.execute(
                    "UPDATE inbound SET state='new' WHERE route=? AND event=?",
                    params![c.id, event],
                )
            })?;
            return Err("入站任务等待模型连接".into());
        }
        Ok(())
    }
    fn drain(self: &Arc<Self>, c: Channel) -> Result<()> {
        let next: Option<(String, String)> = self.query(|db| {
            let row: Option<(String, String)> = db
                .query_row(
                    "SELECT id,body FROM outbox WHERE route=?1 AND status='queued' AND NOT
                EXISTS(SELECT 1 FROM outbox WHERE route=?1 AND status='sending') ORDER BY
                rowid LIMIT 1",
                    [&c.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((id, _)) = &row {
                db.execute(
                    "UPDATE outbox SET status='sending',attempts=attempts+1 WHERE id=?",
                    [id],
                )?;
            }
            Ok(row)
        })?;
        if let Some((id, body)) = next {
            let ws = self.clone();
            tokio::spawn(async move {
                let reply = ws.query(|db| {
                    db.query_row("SELECT reply FROM replies WHERE id=?", [&id], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()
                });
                let (status, receipt) = match reply {
                    Ok(reply) => c.deliver(&body, &id, reply.as_deref()).await,
                    Err(_) => ("failed", String::new()),
                };
                let stored = ws.query(|db| {
                    let tx = db.unchecked_transaction()?;
                    tx.execute(
                        "UPDATE outbox SET status=?1,
                         body=CASE WHEN ?1='sent' THEN '' ELSE body END WHERE id=?2",
                        params![status, id],
                    )?;
                    tx.execute(
                        "INSERT INTO replies VALUES(?,'',?)
                         ON CONFLICT(id) DO UPDATE SET receipt=excluded.receipt",
                        params![id, receipt],
                    )?;
                    tx.commit()
                });
                if let Err(e) = stored {
                    eprintln!("{e}")
                }
                ws.changed();
                ws.channel_status(
                    &c,
                    if status == "sent" {
                        "最近一次已送达"
                    } else {
                        "未确认送达，请检查渠道"
                    },
                );
            });
        }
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

#[tokio::test]
async fn isolated_topics_recovery_and_explicit_resend() {
    let (dir, server) = validation::fixture(vec!["alpha-only", "beta-only", "done"]).await;
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let c = Channel::new(
        "main".into(),
        "m".into(),
        "feishu_app".into(),
        "cli_mock:mock-credentials".into(),
        "oc_a:ou_b".into(),
    )
    .unwrap();
    ws.lock().unwrap().channels.insert(c.id.clone(), c.clone());
    for (id, topic) in [("m1", "a"), ("m2", "b"), ("m3", "a")] {
        ws.receive(&c, id, id, topic).unwrap();
        ws.receive(&c, id, "duplicate", topic).unwrap();
        ws.process_inbox(&c).unwrap();
        for _ in 0..200 {
            if ws
                .query(|db| {
                    db.query_row(
                        "SELECT state='done' FROM inbound WHERE event=?",
                        [id],
                        |r| r.get::<_, bool>(0),
                    )
                })
                .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let requests = server.await.unwrap();
    assert!(!requests[1].to_string().contains("alpha-only"));
    assert!(requests[2].to_string().contains("alpha-only"));
    assert!(!requests[2].to_string().contains("beta-only"));
    assert_eq!(ws.mail_snapshot().unwrap().1.len(), 3);
    ws.query(|db| {
        db.execute_batch(
            "UPDATE outbox SET status='sending'; DELETE FROM outbox WHERE id LIKE
                '%:m3'; UPDATE inbound SET state='started' WHERE event='m3'",
        )
    })
    .unwrap();
    let id = ws.lock().unwrap().saved.data.rooms[0].id.clone();
    ws.prepare_delivery(&c, &id).unwrap();
    drop(ws);
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    ws.lock().unwrap().channels.insert(c.id.clone(), c.clone());
    ws.process_inbox(&c).unwrap();
    let status = ws.mail_snapshot().unwrap().1;
    assert_eq!(status.len(), 4);
    assert_eq!(
        ws.query(
            |db| db.query_row("SELECT body FROM outbox WHERE id=?", [&id], |r| r
                .get::<_, String>(0))
        )
        .unwrap(),
        "done"
    );
    assert_eq!(status.iter().filter(|d| d.status == "unknown").count(), 2);
    let key = format!("{}:m1", c.id);
    ws.retry_delivery(&key).unwrap();
    assert!(ws.retry_delivery(&key).is_err());
    assert_eq!(ws.lock().unwrap().saved.data.rooms.len(), 3);
    let value: String = ws
        .query(|db| {
            db.query_row("SELECT body FROM outbox WHERE id LIKE '%:m3'", [], |r| {
                r.get(0)
            })
        })
        .unwrap();
    assert_eq!(value, "done");
    assert!(ws.lock().unwrap().running.is_empty());
}

#[tokio::test]
async fn delayed_commands_do_not_inherit_a_new_grant() {
    let (dir, _) = validation::fixture(vec![]).await;
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let c = Channel::new(
        "main".into(),
        "m".into(),
        "telegram".into(),
        "1234:xxxxxxxxxxxxxxxxxxxx".into(),
        "9".into(),
    )
    .unwrap();
    ws.lock().unwrap().channels.insert(c.id.clone(), c.clone());
    ws.receive(&c, "a", "/task queued", "").unwrap();
    ws.allow_route(
        RemoteGrant {
            profile: String::new(),
            route: c.id.clone(),
            agent: "main".into(),
            model: "m".into(),
        },
        true,
        false,
    )
    .unwrap();
    ws.process_inbox(&c).unwrap();
    let value: String = ws
        .query(|db| db.query_row("SELECT body FROM outbox", [], |r| r.get(0)))
        .unwrap();
    assert!(value.contains("授权"));
    assert!(ws.lock().unwrap().boards.is_empty());
}

#[tokio::test]
#[ignore = "requires XIHE_TEST_WORKER"]
async fn chat_board_flow() {
    let (dir, server) = validation::fixture(vec!["report sample", "follow-up"]).await;
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let model = Uuid::new_v4().to_string();
    {
        let mut s = ws.lock().unwrap();
        s.saved.data.models[0].id = model.clone();
        s.saved.data.agents[0].model = model.clone();
    }
    let channel = Channel::new(
        "main".into(),
        model.clone(),
        "feishu_app".into(),
        "cli_mock:mock-credentials".into(),
        "oc_a:ou_b".into(),
    )
    .unwrap();
    ws.lock()
        .unwrap()
        .channels
        .insert(channel.id.clone(), channel.clone());
    ws.allow_route(
        RemoteGrant {
            profile: String::new(),
            route: channel.id.clone(),
            agent: "main".into(),
            model: model.clone(),
        },
        true,
        false,
    )
    .unwrap();
    let send = |id: &str, text: &str, topic: &str| {
        ws.receive(&channel, id, text, topic).unwrap();
        ws.process_inbox(&channel).unwrap();
    };
    send("om_submit", "/task summarize\nfixture", "thread");
    send("om_submit", "/task summarize\nfixture", "thread");
    let current = || {
        let rows = ws.board(&model, BoardAction::List).unwrap();
        assert_eq!(rows["tasks"].as_array().unwrap().len(), 1);
        rows["tasks"][0].clone()
    };
    for _ in 0..300 {
        if current()["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let row = current();
    assert_eq!(row["state"], "review", "{row}");
    ws.channel_notices(&channel).unwrap();
    let id = row["id"].as_str().unwrap();
    let decision = format!("/accept {id} {}", row["revision"]);
    send("om_unrelated", &decision, "other");
    assert_eq!(current()["state"], "review");
    send("om_accept", &decision, "thread");
    for _ in 0..300 {
        if current()["state"] == "accepted" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(current()["state"], "accepted");
    ws.channel_notices(&channel).unwrap();
    let count: usize = ws
        .query(|db| {
            db.query_row(
                "SELECT count(*) FROM outbox JOIN replies USING(id) WHERE task=? AND
                reply='om_submit'",
                [id],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(count, 2);
    send("om_question", "explain the report", "thread");
    let requests = server.await.unwrap();
    assert!(requests[1].to_string().contains("report sample"));
}
