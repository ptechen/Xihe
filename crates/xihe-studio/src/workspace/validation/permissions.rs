use super::*;

#[tokio::test]
async fn legacy_pins_do_not_reactivate_switched_peers_or_device_grants() {
    let (dir, _) = fixture(vec![]).await;
    let host = open(&dir);
    for peers in [vec!["peer:m".into()], vec![]] {
        host.dispatch(desk(DeskAction::Schedule {
            plan: Plan {
                text: "核对".into(),
                peers,
                ..Default::default()
            },
            watch: None,
            calendar: None,
            delay: 1,
            minutes: 10,
        }))
        .await
        .unwrap();
    }
    {
        let mut s = host.lock().unwrap();
        s.saved.pinned_schedules = false;
        let data = &mut s.saved.data;
        let mut other = data.models[0].clone();
        other.id = "other".into();
        data.models.push(other);
        data.agents[1].model = "other".into();
        let mut orphan = data.desks[0].schedules[1].clone();
        orphan.id = Uuid::new_v4().to_string();
        data.desk_mut("peer", "m").schedules.push(orphan);
        host.store(&s.saved).unwrap();
    }
    host.mail().unwrap().seed_legacy_grants().unwrap();
    drop(host);

    let host = open(&dir);
    assert_eq!(host.mail_snapshot().unwrap().0.len(), 1);
    assert_eq!(host.mail_snapshot().unwrap().0[0].route, "device:keep");
    assert_eq!(
        host.mail()
            .unwrap()
            .permission_count([], |r| r.get::<i64>(0))
            .unwrap(),
        0
    );
    {
        let mut s = host.lock().unwrap();
        assert!(s.saved.pinned_schedules);
        let data = &mut s.saved.data;
        let plans = &data.desk("main", "m").unwrap().schedules;
        assert!(!plans[0].enabled && plans[0].status.starts_with("已暂停"));
        assert!(plans[1].enabled);
        assert!(!data.desk("peer", "m").unwrap().schedules[0].enabled);
        data.agents[0].model = "other".into();
        host.store(&s.saved).unwrap();
    }
    drop(host);

    // Switching chat models after migration leaves intentional pins intact.
    let host = open(&dir);
    assert!(
        host.lock()
            .unwrap()
            .saved
            .data
            .desk("main", "m")
            .unwrap()
            .schedules[1]
            .enabled
    );
    assert_eq!(host.mail_snapshot().unwrap().0[0].route, "device:keep");
}

#[tokio::test]
async fn channel_secrets_are_ephemeral_and_new_recipient_requires_approval() {
    let (dir, _) = fixture(vec![]).await;
    let host = open(&dir);
    let secret = "https://open.feishu.cn/open-apis/bot/v2/hook/example-token-000000";
    let connect = |secret: &str| Request::Channel {
        agent: "main".into(),
        model: "m".into(),
        service: "feishu".into(),
        secret: secret.into(),
        chat: String::new(),
    };
    let info = host.dispatch(connect(secret)).await.unwrap();
    assert!(!info.to_string().contains("example-token"));
    host.dispatch(desk(DeskAction::Schedule {
        watch: None,
        plan: Plan {
            text: "消息测试".into(),
            deliver: true,
            ..Default::default()
        },
        delay: 1,
        calendar: None,
        minutes: 0,
    }))
    .await
    .unwrap();
    host.dispatch(connect(&format!("{secret}2"))).await.unwrap();
    let (id, original, replacement) = {
        let mut s = host.lock().unwrap();
        let saved = &s.saved.data;
        let task = &saved.desks[0].schedules[0];
        let origin = Origin::Scheduled("m".into(), task.id.clone());
        assert!(s.destination(&saved.agents[0], &origin).is_err());
        let ids = (
            task.id.clone(),
            task.destination.clone(),
            s.channels.keys().next().unwrap().clone(),
        );
        let mut other = saved.models[0].clone();
        other.id = "other".into();
        s.saved.data.models.push(other);
        s.saved.data.agents[0].model = "other".into();
        ids
    };
    host.dispatch(Request::Channel {
        agent: "main".into(),
        model: "other".into(),
        service: "feishu".into(),
        secret: format!("{secret}3"),
        chat: String::new(),
    })
    .await
    .unwrap();
    let other = host
        .lock()
        .unwrap()
        .channels
        .values()
        .find(|c| c.info.model == "other")
        .unwrap()
        .id
        .clone();
    let manage = |confirmed_destination, run_now| {
        desk(DeskAction::Manage {
            id: id.clone(),
            delete: false,
            run_now,
            confirmed_destination,
        })
    };
    for run_now in [false, true] {
        host.dispatch(manage(None, false)).await.unwrap();
        for target in [None, Some(original.clone()), Some(other.clone())] {
            assert!(host.dispatch(manage(target, run_now)).await.is_err());
            assert!(!host.lock().unwrap().saved.data.desks[0].schedules[0].enabled);
        }
        host.dispatch(manage(Some(replacement.clone()), run_now))
            .await
            .unwrap();
        let s = host.lock().unwrap();
        let task = &s.saved.data.desks[0].schedules[0];
        assert!(task.enabled);
        assert_eq!(task.destination, replacement);
    }
    assert!(!host.persisted().to_string().contains("example-token"));
    drop(host);
    assert!(open(&dir).lock().unwrap().channels.is_empty());
}

#[tokio::test]
async fn mcp_unavailable_service_does_not_stop_chat_or_leak_headers() {
    let (dir, requests) = fixture(vec!["正常聊天"]).await;
    let host = open(&dir);
    let config=json!({"mcpServers":{"notes":{"url":"http://127.0.0.1:0/mcp","headers":{"Authorization":"Bearer test-credential"}}}}).to_string();
    let imported = host.dispatch(Request::ImportMcp { config }).await.unwrap();
    assert!(!imported.to_string().contains("test-credential"));
    let mut servers: Vec<McpServer> = serde_json::from_value(imported).unwrap();
    let server = &mut servers[0];
    assert!(!server.enabled);
    server.enabled = true;
    server.tools.push(RemoteTool {
        name: "read".into(),
        kind: "tool".into(),
        fingerprint: "pin".into(),
        description: "read".into(),
        schema: json!({"type":"object"}),
        automatic: false,
    });
    let connections = Connections {
        servers,
        ..Default::default()
    };
    host.dispatch(desk(DeskAction::Connect { connections }))
        .await
        .unwrap();
    let room = send_and_wait(&host, "main", "你好").await;
    let requests = requests.await.unwrap();
    assert!(!requests[0].to_string().contains("test-credential"));
    let tools = requests[0]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 11);
    for name in ["list_agents", "delegate_tasks", "artifact"] {
        assert!(tools.iter().any(|t| t["function"]["name"] == name));
    }
    assert!(
        !tools
            .iter()
            .any(|t| t["function"]["name"].as_str().unwrap().starts_with("mcp_"))
    );
    let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let turn = &snapshot
        .data
        .rooms
        .iter()
        .find(|r| r.id == room)
        .unwrap()
        .turns[0];
    assert_eq!(turn.answer, "正常聊天");
    assert!(turn.error.is_empty());
    assert!(turn.mcp_log[0].contains("已跳过"));
    let saved = host.persisted().to_string();
    assert!(!saved.contains("test-credential"));
    let config = snapshot.data.desks[0].connections.servers[0].clone();
    drop(host);
    let host = open(&dir);
    let e = host
        .dispatch(Request::InspectMcp { server: config })
        .await
        .unwrap_err();
    assert!(e.contains("凭据已失效"));
}
