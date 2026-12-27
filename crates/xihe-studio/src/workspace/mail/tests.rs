use super::*;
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
    ws.forward_deliveries("channel")?;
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
    ws.forward_deliveries("old")?;
    let (grants, deliveries) = ws.mail_snapshot()?;
    assert!(grants.is_empty());
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].route, "other");
    assert_eq!(deliveries[0].status, "queued");
    assert!(ws.mail()?.take_delivery("old")?.is_none());
    Ok(())
}

#[tokio::test]
async fn polling_recovers_a_failed_handoff_before_starting_the_next_event() -> Result<()> {
    let (dir, server) = validation::fixture(vec!["second answer"]).await;
    let ws = Arc::new(Workspace::open(dir.path().into())?);
    let c = Channel::new(
        "main".into(),
        "m".into(),
        "feishu_app".into(),
        "cli_mock:mock-credentials".into(),
        "oc_a:ou_b".into(),
    )?;
    ws.lock()?.channels.insert(c.id.clone(), c.clone());
    save_pending_reply(&ws, &c.id, "first")?;
    save_pending_reply(&ws, "other", "unrelated")?;
    ws.receive(&c, "next", "second question", "topic")?;
    ws.mail()?.block_delivery_handoff()?;
    assert!(ws.forward_deliveries(&c.id).is_err());
    assert!(ws.process_inbox(&c).is_err());
    assert!(
        ws.mail()?
            .unread_events(params![c.id])
            .optional()?
            .is_none()
    );
    assert!(ws.mail_snapshot()?.1.is_empty());

    ws.mail()?.resume_delivery_handoff()?;
    ws.process_inbox(&c)?;
    let requests = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert!(requests[0].to_string().contains("second question"));
    for _ in 0..200 {
        if ws
            .mail()?
            .event_done(params!["next"], |row| row.get::<bool>(0))?
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let deliveries = ws.mail_snapshot()?.1;
    assert_eq!(deliveries.len(), 2);
    assert!(deliveries.iter().all(|d| d.route == c.id));
    let first = ws.mail()?.take_delivery(&c.id)?;
    assert_eq!(
        first,
        Some((format!("{}:incoming", c.id), "saved answer".into()))
    );
    let revision = ws.version();
    ws.process_inbox(&c)?;
    assert_eq!(ws.version(), revision);
    assert!(ws.mail()?.take_delivery(&c.id)?.is_none());
    ws.forward_deliveries("other")?;
    assert!(ws.mail()?.take_delivery("other")?.is_some());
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
