//! Commit inputs before advancing the transport cursor. Never replay an ambiguous send.

use super::*;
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
    pub(super) fn since(&self, c: &Channel) -> Result<u64> {
        Ok(self.mail()?.channel_cursor(&c.id, jobs::now())?)
    }
    #[cfg(test)]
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
        let db = self.mail()?;
        if c.is_disconnected() {
            return Err("连接已断开".into());
        }
        let added = db.accept_event(&c.id, event, text, topic, grant, "/file")?;
        if added {
            self.changed()
        }
        Ok(())
    }
    pub(super) fn prepare_delivery(&self, c: &Channel, room: &str) -> Result<()> {
        self.mail()?
            .prepare_delivery(params![room, c.id, room, c.info.service, jobs::now()])?;
        Ok(())
    }
    pub(super) fn queue_answer(
        &self,
        c: &Channel,
        room: &str,
        event: Option<&str>,
        text: &str,
    ) -> Result<()> {
        let db = self.mail()?;
        if c.is_disconnected() {
            return Err("原渠道已断开".into());
        }
        let id = event
            .map(|e| format!("{}:{e}", c.id))
            .unwrap_or_else(|| room.into());
        db.accept_delivery(&xihe_sqlite::library::Delivery {
            id: &id,
            route: &c.id,
            room,
            service: &c.info.service,
            event,
            body: text,
            created: jobs::now(),
        })?;
        self.changed();
        Ok(())
    }
    pub(super) fn forward_deliveries(&self) -> Result<()> {
        let library = self.library()?;
        library.transfer_deliveries(&*self.mail()?)?;
        self.changed();
        Ok(())
    }
    pub(super) fn retry_delivery(&self, id: &str) -> Result<()> {
        let s = self.lock()?;
        let route: String = self.mail()?.delivery_route(xihe_sqlite::params![id])?;
        if !s.channels.contains_key(&route) {
            return Err("请先恢复原渠道".into());
        }
        let n = self.mail()?.retry_delivery(xihe_sqlite::params![id])?;
        if n != 1 {
            return Err("投递状态已改变".into());
        }
        self.changed();
        Ok(())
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
    fn recover_replies(&self, c: &Channel) -> Result<()> {
        // The first saved answer is immutable for delivery. Never include a desktop follow-up.
        let pending: Vec<(Option<String>, String)> = self
            .mail()?
            .interrupted_events(xihe_sqlite::params![&c.id])?
            .collect::<xihe_sqlite::Result<_>>()?;
        for (event, room) in pending {
            let answer = self
                .first_turn(&room)?
                .filter(|turn| turn.error.is_empty())
                .map(|turn| turn.answer.clone())
                .unwrap_or_else(|| "上次运行中断，未自动重试。请核对后重新提交。".into());
            self.queue_answer(c, &room, event.as_deref(), &answer)?;
        }
        Ok(())
    }
    fn process_inbox(self: &Arc<Self>, c: &Channel) -> Result<()> {
        self.recover_replies(c)?;
        let next: Option<(String, String)> = self
            .mail()?
            .unread_events(xihe_sqlite::params![&c.id])
            .optional()?;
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
        let claimed = self.mail()?.claim_event(params![c.id, event])?;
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
            self.mail()?.release_event(params![c.id, event])?;
            return Err("入站任务等待模型连接".into());
        }
        Ok(())
    }
    fn drain(self: &Arc<Self>, c: Channel) -> Result<()> {
        let next: Option<(String, String)> = self.mail()?.take_delivery(&c.id)?;
        if let Some((id, body)) = next {
            let ws = self.clone();
            tokio::spawn(async move {
                let reply = ws
                    .mail()
                    .and_then(|db| db.reply_text(xihe_sqlite::params![&id]).optional());
                let (status, receipt) = match reply {
                    Ok(reply) => c.deliver(&body, &id, reply.as_deref()).await,
                    Err(_) => ("failed", String::new()),
                };
                let stored = ws
                    .mail()
                    .and_then(|db| db.complete_delivery(&id, status, &receipt));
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

#[cfg(test)]
fn save_pending_reply(ws: &Workspace, route: &str, room: &str) -> Result<()> {
    let event = "incoming";
    let id = format!("{route}:{event}");
    let mut state = ws.lock()?;
    {
        let db = ws.mail()?;
        db.accept_event(route, event, "question", "topic", None, "")?;
        assert_eq!(db.claim_event(params![route, event])?, 1);
        db.attach_room(params![room, route, event])?;
    }
    state.saved.data.rooms.push(Room {
        id: room.into(),
        agent: "main".into(),
        turns: vec![Turn {
            answer: "saved answer".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let delivery = xihe_sqlite::library::Delivery {
        id: &id,
        route,
        room,
        service: "feishu_app",
        event: Some(event),
        body: "saved answer",
        created: 1,
    };
    // Pause at the boundary between the library commit and dispatch.
    ws.persist(&state.saved, None, None, Some(&delivery))
}

#[test]
fn deleting_a_room_hands_off_its_reply_and_unblocks_the_next_event() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::open(dir.path().into())?;
    save_pending_reply(&ws, "channel", "first")?;
    ws.mail()?
        .accept_event("channel", "next", "second", "topic", None, "")?;
    assert!(
        ws.mail()?
            .unread_events(params!["channel"])
            .optional()?
            .is_none()
    );
    ws.change(Request::Delete {
        kind: "room".into(),
        id: "first".into(),
    })?;
    assert!(ws.lock()?.saved.data.rooms.is_empty());
    assert_eq!(ws.mail()?.unread_events(params!["channel"])?.0, "next");
    ws.forward_deliveries()?;
    assert_eq!(
        ws.mail()?.take_delivery("channel")?,
        Some(("channel:incoming".into(), "saved answer".into()))
    );
    Ok(())
}

#[test]
fn disconnect_discards_only_the_original_routes_pending_replies() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::open(dir.path().into())?;
    save_pending_reply(&ws, "old", "first")?;
    save_pending_reply(&ws, "other", "second")?;
    ws.mail()?
        .authorize_route("old", "token", "main", "m", "default", "default")?;
    ws.disconnect("old")?;
    drop(ws);

    let ws = Workspace::open(dir.path().into())?;
    ws.forward_deliveries()?;
    let (grants, deliveries) = ws.mail_snapshot()?;
    assert!(grants.is_empty());
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].route, "other");
    assert_eq!(deliveries[0].status, "queued");
    assert!(ws.mail()?.take_delivery("old")?.is_none());
    Ok(())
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
                .mail()
                .unwrap()
                .event_done(xihe_sqlite::params![id], |r| r.get::<bool>(0))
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
    ws.mail().unwrap().interrupt_dispatch().unwrap();
    let id = ws.lock().unwrap().saved.data.rooms[0].id.clone();
    ws.prepare_delivery(&c, &id).unwrap();
    drop(ws);
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    ws.lock().unwrap().channels.insert(c.id.clone(), c.clone());
    ws.process_inbox(&c).unwrap();
    let status = ws.mail_snapshot().unwrap().1;
    assert_eq!(status.len(), 4);
    assert_eq!(
        ws.mail()
            .unwrap()
            .queued_body(xihe_sqlite::params![&id], |r| r.get::<String>(0))
            .unwrap(),
        "done"
    );
    assert_eq!(status.iter().filter(|d| d.status == "unknown").count(), 2);
    let key = format!("{}:m1", c.id);
    ws.retry_delivery(&key).unwrap();
    assert!(ws.retry_delivery(&key).is_err());
    assert_eq!(ws.lock().unwrap().saved.data.rooms.len(), 3);
    let value: String = ws.mail().unwrap().last_body([], |r| r.get(0)).unwrap();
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
    let value: String = ws.mail().unwrap().first_body([], |r| r.get(0)).unwrap();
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
        .mail()
        .unwrap()
        .delivered_count(xihe_sqlite::params![id], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 2);
    send("om_question", "explain the report", "thread");
    let requests = server.await.unwrap();
    assert!(requests[1].to_string().contains("report sample"));
}
