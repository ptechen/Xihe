use super::*;

#[tokio::test]
async fn failed_history_lookup_pauses_a_schedule_without_claiming_it() {
    let (dir, _) = fixture(vec![]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Schedule {
        watch: None,
        plan: Plan {
            text: "查阅历史".into(),
            ..Default::default()
        },
        delay: 1,
        calendar: None,
        minutes: 0,
    }))
    .await
    .unwrap();
    {
        let mut s = host.lock().unwrap();
        let data = &mut s.saved.data;
        data.desks[0].history_search = true;
        data.desks[0].schedules[0].next = 0;
        data.rooms.push(Room {
            id: "prior".into(),
            agent: "main".into(),
            turns: vec![Turn {
                model: "m".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        host.store(&s.saved).unwrap();
    }
    let db = xihe_sqlite::Store::open(dir.path().join("library.sqlite")).unwrap();
    assert_eq!(db.corrupt_turn_detail([&"prior"]).unwrap(), 1);
    let error = host
        .library()
        .unwrap()
        .history("main", "m", "")
        .unwrap_err();
    host.tick().unwrap();
    let s = host.lock().unwrap();
    let task = &s.saved.data.desks[0].schedules[0];
    assert_eq!(task.status, format!("已暂停 · {error}"));
    assert!(!task.enabled && task.last_room.is_empty());
    assert_eq!(task.next, 0);
    assert_eq!(s.saved.data.rooms.len(), 1);
    assert!(s.running.is_empty());
}

#[tokio::test]
async fn scheduled_team_claims_once_and_keeps_notes_on_the_leader() {
    let (dir, server) = fixture(vec![
        r#"["检查交付物"]"#,
        r#"{"gap":"缺少验收证据"}"#,
        "补齐验收证据",
    ])
    .await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Write {
        id: String::new(),
        title: "内部".into(),
        body: "主助手专有".into(),
        allowed: vec![],
        skill: false,
        pinned: true,
    }))
    .await
    .unwrap();
    let plan = Plan {
        text: "检查项目".into(),
        peers: vec!["peer:m".into()],
        review_last: false,
        execute_peers: false,
        output_schema: Some(json!({"type":"object","required":["gap"]})),
        deliver: false,
    };
    host.dispatch(desk(DeskAction::Schedule {
        watch: None,
        plan,
        delay: 1,
        calendar: None,
        minutes: 0,
    }))
    .await
    .unwrap();
    {
        let mut s = host.lock().unwrap();
        s.saved.data.desks[0].schedules[0].next = 0;
        let mut other = s.saved.data.models[0].clone();
        other.id = "other".into();
        other.name = "wrong".into();
        s.saved.data.models.push(other);
        s.saved.data.agents[0].model = "other".into();
        s.saved.data.agents[1].model = "other".into();
        host.store(&s.saved).unwrap();
    }
    drop(host);
    let host = open(&dir);
    host.tick().unwrap();
    host.tick().unwrap();
    let calls = server.await.unwrap();
    for _ in 0..100 {
        if host.lock().unwrap().running.is_empty() && Arc::strong_count(&host) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(host);
    let host = open(&dir);
    host.tick().unwrap();
    let snap: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let task = &snap.data.desks[0].schedules[0];
    assert!(!task.enabled);
    assert_eq!(task.status, "已完成");
    assert_eq!(snap.data.rooms.len(), 1);
    let run = snap.data.rooms[0].task.as_ref().unwrap();
    assert!(run.scheduled);
    assert_eq!(run.model, "m");
    assert_eq!(calls[0]["model"], "demo");
    assert!(run.started > 0);
    let turn = &snap.data.rooms[0].turns[0];
    assert_eq!(turn.consulted[0].assignment, "检查交付物");
    assert_eq!(turn.consulted[0].output_schema, task.plan.output_schema);
    assert_eq!(
        turn.consulted[0].result(),
        Some(json!({"gap":"缺少验收证据"}))
    );
    assert_eq!(turn.answer, "补齐验收证据");
    assert!(!calls[1].to_string().contains("主助手专有"));
    assert!(calls[1].to_string().contains("检查交付物"));
    assert!(calls[2].to_string().contains("缺少验收证据"));
    assert!(calls[2].to_string().contains("主助手专有"));
    host.dispatch(Request::Delete {
        kind: "room".into(),
        id: task.last_room.clone(),
    })
    .await
    .unwrap();
    assert!(
        host.lock().unwrap().saved.data.desks[0].schedules[0]
            .last_room
            .is_empty()
    );
}

#[test]
fn catch_up_distinguishes_paused_repeats_from_claimed_one_shots() {
    let mut d = Desk::default();
    d.apply(DeskAction::Schedule {
        plan: Plan::default(),
        watch: None,
        calendar: None,
        delay: 1,
        minutes: 10,
    })
    .unwrap();
    let id = d.schedules[0].id.clone();
    let manage = |run_now| DeskAction::Manage {
        id: id.clone(),
        delete: false,
        run_now,
        confirmed_destination: None,
    };
    d.schedules[0].status = "已完成".into();
    d.apply(manage(false)).unwrap();
    assert!(d.schedules[0].can_run_now());
    d.schedules[0].status = "已完成".into(); // Older paused repeat.
    d.apply(manage(true)).unwrap();
    assert!(d.schedules[0].enabled && d.schedules[0].next <= jobs::now());
    assert!(d.apply(manage(true)).is_err());
    d.schedules[0].minutes = 0;
    d.schedules[0].claim("room", jobs::now()).unwrap();
    assert!(d.apply(manage(true)).is_err());
    d.schedules[0].status = "已完成".into();
    assert!(d.apply(manage(true)).is_err());
    d.schedules[0].status = "执行失败".into();
    assert!(d.schedules[0].can_run_now());
}

#[tokio::test]
async fn watched_file_matches_once_survives_restart_and_pauses_on_failure() {
    let (dir, server) = fixture(vec!["已处理"]).await;
    let path = dir.path().join("source.txt");
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Schedule {
        watch: Some(Watch {
            source: path.to_string_lossy().into(),
            contains: "READY".into(),
            ready: true,
            ..Default::default()
        }),
        plan: Plan {
            text: "提醒我".into(),
            ..Default::default()
        },
        calendar: None,
        delay: 1,
        minutes: 1,
    }))
    .await
    .unwrap();
    let due = |host: &Workspace| host.lock().unwrap().saved.data.desks[0].schedules[0].next = 0;
    for value in ["READY", "READY", "not yet"] {
        fs::write(&path, value).unwrap();
        due(&host);
        host.tick().unwrap();
        host.observe_due().await.unwrap();
        host.tick().unwrap();
        assert!(host.lock().unwrap().saved.data.rooms.is_empty());
    }
    fs::write(&path, "READY private-marker").unwrap();
    due(&host);
    host.observe_due().await.unwrap();
    host.lock().unwrap().saved.data.models[0].needs_key = true;
    host.tick().unwrap();
    let id = {
        let s = host.lock().unwrap();
        let task = &s.saved.data.desks[0].schedules[0];
        assert!(!task.enabled && task.watch.as_ref().unwrap().ready);
        task.id.clone()
    };
    drop(host);
    let host = open(&dir);
    host.lock()
        .unwrap()
        .keys
        .insert("m".into(), "fixture".into());
    host.dispatch(desk(DeskAction::Manage {
        id,
        delete: false,
        run_now: false,
        confirmed_destination: None,
    }))
    .await
    .unwrap();
    host.observe_due().await.unwrap();
    host.tick().unwrap();
    host.tick().unwrap();
    let room = host.lock().unwrap().saved.data.desks[0].schedules[0]
        .last_room
        .clone();
    assert_eq!(wait_for_room(&host, &room).await.answer, "已处理");
    assert!(
        !server.await.unwrap()[0]
            .to_string()
            .contains("private-marker")
    );
    due(&host);
    host.observe_due().await.unwrap();
    host.tick().unwrap();
    assert_eq!(host.lock().unwrap().saved.data.rooms.len(), 1);
    fs::remove_file(&path).unwrap();
    for _ in 0..3 {
        due(&host);
        host.observe_due().await.unwrap()
    }
    let s = host.lock().unwrap();
    let task = &s.saved.data.desks[0].schedules[0];
    assert!(!task.enabled && task.status.starts_with("已暂停"));
}

#[tokio::test]
async fn event_trigger_is_scoped_and_deduplicated() {
    let (dir, server) = fixture(vec!["完成"]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Schedule {
        watch: Some(Watch {
            source: "event:build".into(),
            ..Default::default()
        }),
        plan: Plan {
            text: "检查状态".into(),
            ..Default::default()
        },
        calendar: None,
        delay: 1,
        minutes: 1,
    }))
    .await
    .unwrap();
    host.tick().unwrap();
    assert!(host.lock().unwrap().saved.data.rooms.is_empty());
    host.hook("main".into(), "m".into(), true).await.unwrap();
    let route: String = host.mail().unwrap().hook_route([], |r| r.get(0)).unwrap();
    assert!(host.trigger(&route, "one", "wrong").is_err());
    host.trigger(&route, "one", "build").unwrap();
    assert!(host.trigger(&route, "two", "build").is_err());
    let task = || host.lock().unwrap().saved.data.desks[0].schedules[0].clone();
    let toggle = desk(DeskAction::Manage {
        id: task().id,
        delete: false,
        run_now: false,
        confirmed_destination: None,
    });
    host.dispatch(toggle.clone()).await.unwrap();
    host.dispatch(toggle.clone()).await.unwrap();
    assert!(task().due(jobs::now()));
    host.tick().unwrap();
    assert!(
        host.trigger(&route, "one", "build")
            .unwrap()
            .contains("重复")
    );
    let deadline = task().next;
    assert!(!task().watch.unwrap().ready);
    host.trigger(&route, "two", "build").unwrap();
    host.dispatch(toggle.clone()).await.unwrap();
    host.dispatch(toggle).await.unwrap();
    let pending = task();
    assert_eq!(pending.next, deadline);
    assert!(!pending.due(deadline - 1) && pending.due(deadline));
    host.hook("main".into(), "m".into(), false).await.unwrap();
    assert!(host.trigger(&route, "three", "build").is_err());
    let room = host.lock().unwrap().saved.data.desks[0].schedules[0]
        .last_room
        .clone();
    assert_eq!(wait_for_room(&host, &room).await.answer, "完成");
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn missing_pinned_key_only_pauses_its_schedule() {
    let (dir, server) = fixture(vec!["乙完成", "甲补跑"]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Schedule {
        watch: None,
        plan: Plan {
            text: "甲".into(),
            ..Default::default()
        },
        calendar: None,
        delay: 1,
        minutes: 0,
    }))
    .await
    .unwrap();
    let id = {
        let mut s = host.lock().unwrap();
        let data = &mut s.saved.data;
        let mut b = data.models[0].clone();
        b.id = "other".into();
        b.name = "second".into();
        data.models.push(b);
        data.models[0].needs_key = true;
        data.agents[0].model = "other".into();
        let mut t = data.desks[0].schedules[0].clone();
        t.id = Uuid::new_v4().to_string();
        t.plan.text = "乙".into();
        t.next = 0;
        data.desk_mut("main", "other").schedules.push(t);
        data.desks[0].schedules[0].next = 0;
        data.desks[0].schedules[0].id.clone()
    };
    host.tick().unwrap();
    let room = {
        let s = host.lock().unwrap();
        let schedules = &s.saved.data.desks;
        assert!(!schedules[0].schedules[0].enabled);
        assert!(schedules[0].schedules[0].status.starts_with("已暂停"));
        schedules[1].schedules[0].last_room.clone()
    };
    assert_eq!(wait_for_room(&host, &room).await.answer, "乙完成");
    host.lock()
        .unwrap()
        .keys
        .insert("m".into(), "fixture".into());
    host.dispatch(desk(DeskAction::Manage {
        id,
        delete: false,
        run_now: true,
        confirmed_destination: None,
    }))
    .await
    .unwrap();
    host.tick().unwrap();
    let room = host.lock().unwrap().saved.data.desks[0].schedules[0]
        .last_room
        .clone();
    assert_eq!(wait_for_room(&host, &room).await.answer, "甲补跑");
    let calls = server.await.unwrap();
    assert_eq!(calls[0]["model"], "second");
    assert_eq!(calls[1]["model"], "demo");
}
