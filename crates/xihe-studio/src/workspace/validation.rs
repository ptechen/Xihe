use super::*;
use crate::tests::{read_request, send_and_wait};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, task::JoinHandle};

pub(super) async fn fixture(
    replies: Vec<&'static str>,
) -> (tempfile::TempDir, JoinHandle<Vec<Value>>) {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(dir.path().join("library.json"), json!({
        "models":[{"id":"m","name":"demo","base":format!("http://{}/v1",listener.local_addr().unwrap())}],
        "agents":[{"id":"main","name":"主助手","model":"m","prompt":"整合建议"},
                  {"id":"peer","name":"复核员","model":"m","prompt":"核对假设"}]
    }).to_string()).unwrap();
    let server = tokio::spawn(async move {
        let mut requests = vec![];
        for content in replies {
            let (mut conn, _) = tokio::time::timeout(Duration::from_secs(8), listener.accept())
                .await
                .unwrap()
                .unwrap();
            requests.push(read_request(&mut conn).await);
            let body=json!({"model":"demo","choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}]}).to_string();
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (dir, server)
}
fn open(dir: &tempfile::TempDir) -> Arc<Workspace> {
    Arc::new(Workspace::open(dir.path().into()).unwrap())
}
fn desk(action: DeskAction) -> Request {
    Request::Desk {
        agent: "main".into(),
        model: "m".into(),
        action,
    }
}
fn review(room: String, review: Review) -> Request {
    Request::Review {
        room,
        index: 0,
        review,
    }
}

#[tokio::test]
async fn drafts_require_approval_survive_restart_and_rollback() {
    let (dir,server) = fixture(vec![
        "答复",
        r#"{"note":{"title":"环境","body":"蓝色预发布"},"skill":{"title":"检查","body":"核对版本"}}"#,
        "已核对",
        r#"{"skill":{"title":"检查","body":"先核对环境再核对版本"}}"#,
        "其他助手",
        "暂停学习",
    ]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Learn { enabled: true }))
        .await
        .unwrap();
    let room = send_and_wait(&host, "main", "发布前要做什么").await;
    host.dispatch(review(room, Review::Helpful)).await.unwrap();
    let state: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let entries = &state.data.desks[0].entries;
    assert_eq!(entries.len(), 2, "{state:?}");
    assert!(entries.iter().all(|e| !e.active && e.body.is_empty()));
    assert!(
        state.data.desks[0]
            .recall("/检查 环境", &mut Turn::default())
            .is_empty()
    );
    for item in entries {
        host.dispatch(desk(DeskAction::Update {
            id: item.id.clone(),
            action: Change::Publish,
        }))
        .await
        .unwrap();
    }
    drop(host);
    let host = open(&dir);
    let room = send_and_wait(&host, "main", "/检查 环境").await;
    let result = host
        .dispatch(review(room, Review::Unhelpful))
        .await
        .unwrap();
    let skill = entries.iter().find(|e| e.skill).unwrap();
    let find = |s: Value| {
        s["data"]["desks"][0]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["skill"] == true)
            .unwrap()
            .clone()
    };
    let item = find(result);
    assert_eq!(item["misses"], 1);
    assert_eq!(item["body"], "核对版本");
    assert_eq!(item["pending"], "先核对环境再核对版本");
    let update = |action| {
        desk(DeskAction::Update {
            id: skill.id.clone(),
            action,
        })
    };
    assert_eq!(
        find(host.dispatch(update(Change::Publish)).await.unwrap())["body"],
        item["pending"]
    );
    assert_eq!(
        find(host.dispatch(update(Change::Rollback)).await.unwrap())["body"],
        "核对版本"
    );
    send_and_wait(&host, "peer", "/检查 环境").await;
    host.dispatch(Request::Learning {
        agent: "main".into(),
        action: LearningAction::Pause,
    })
    .await
    .unwrap();
    let paused = host
        .dispatch(Request::Send {
            mode: Default::default(),
            agent: "main".into(),
            room: String::new(),
            text: "/检查 环境".into(),
        })
        .await
        .unwrap_err();
    assert!(paused.contains("未启用"));
    send_and_wait(&host, "main", "检查 环境").await;
    let calls = server.await.unwrap();
    assert!(calls[2].to_string().contains("蓝色预发布"));
    assert!(calls[2].to_string().contains("核对版本"));
    assert!(calls[3].to_string().contains("核对版本"));
    for req in &calls[4..] {
        assert!(!req.to_string().contains("蓝色预发布") && !req.to_string().contains("核对版本"));
    }
}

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
    let (dir, server) = fixture(vec![r#"["检查交付物"]"#, "缺少验收证据", "补齐验收证据"]).await;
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

#[test]
fn negative_feedback_only_retires_the_recalled_revision() {
    let mut desk = Desk::default();
    desk.apply(DeskAction::Write {
        id: String::new(),
        title: "验收".into(),
        body: "保留证据".into(),
        allowed: vec![],
        skill: true,
        pinned: false,
    })
    .unwrap();
    let mut old = Turn::default();
    desk.recall("/验收", &mut old);
    desk.record(&old, Review::Unhelpful);
    assert!(desk.entries[0].active);
    desk.record(&old, Review::VerifyResult);
    assert!(!desk.entries[0].active);
    desk.apply(DeskAction::Write {
        id: desk.entries[0].id.clone(),
        title: "验收".into(),
        body: "核查并保留证据".into(),
        allowed: vec![],
        skill: true,
        pinned: false,
    })
    .unwrap();
    desk.record(&old, Review::Unhelpful);
    assert!(desk.entries[0].active);
    assert_eq!(desk.entries[0].misses, 0);
}

#[test]
fn exclusive_workspace_ownership_survives_library_replacement() {
    const PROBE: &str = "XIHE_TEST_OWNERSHIP_DIR";
    if let Some(path) = std::env::var_os(PROBE) {
        let result = Workspace::open(path.into());
        assert!(matches!(result, Err(ref e) if e.contains("占用")));
        println!("lock observed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let host = open(&dir);
    host.store(&host.lock().unwrap().saved).unwrap();
    host.store(&host.lock().unwrap().saved).unwrap();
    let probe = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workspace::validation::exclusive_workspace_ownership_survives_library_replacement",
            "--nocapture",
        ])
        .env(PROBE, dir.path())
        .output()
        .unwrap();
    assert!(probe.status.success(), "{probe:?}");
    assert!(String::from_utf8_lossy(&probe.stdout).contains("lock observed"));
    let other = tempfile::tempdir().unwrap();
    let _independent = open(&other);
    // A concurrent tool process may still have the descriptor between fork and exec.
    #[cfg(unix)]
    let _inherited = host._ownership.0.try_clone().unwrap();
    drop(host);
    let _reopened = open(&dir);
}

#[tokio::test]
async fn incomplete_replies_do_not_run_tools_or_enter_history() {
    let endings = [
        ("length", "截断"),
        ("content_filter", "过滤"),
        ("aborted", "中止"),
    ];
    for stream in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        fs::write(
            dir.path().join("library.json"),
            json!({
                "agents":[{"id":"main","name":"主助手","model":"m","prompt":"测试"}],
                "models":[{"id":"m","name":"demo","base":base,"stream":stream}],
                "desks":[{"agent":"main","model":"m","connections":{"desktop":!stream}}]
            })
            .to_string(),
        )
        .unwrap();
        let host = open(&dir);
        let server = tokio::spawn(async move {
            for (reason, _) in endings {
                let (mut conn, _) = listener.accept().await.unwrap();
                let req = read_request(&mut conn).await;
                assert_eq!(req["messages"].as_array().unwrap().len(), 2);
                let (mime, body) = if stream {
                    assert_eq!(req["stream"], true);
                    let partial = json!({"choices":[{"index":0,"delta":{"content":"partial"}}]});
                    let end = json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
                    (
                        "text/event-stream",
                        format!("data: {partial}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
                    )
                } else {
                    assert!(req["tools"].to_string().contains("desktop_open"));
                    // The name is registered but this argument cannot open a real app even on regression.
                    let call = json!({"id":"one","type":"function","function":{"name":"desktop_open","arguments":"{\"app\":\"invalid\"}"}});
                    let reply = json!({"role":"assistant","content":"partial","tool_calls":[call]});
                    ("application/json",json!({"model":"demo","choices":[{"index":0,"message":reply,"finish_reason":reason}]}).to_string())
                };
                conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        let mut room = String::new();
        for (i, (_, expected)) in endings.iter().enumerate() {
            let id = host
                .dispatch(Request::Send {
                    mode: Default::default(),
                    agent: "main".into(),
                    room,
                    text: "test".into(),
                })
                .await
                .unwrap();
            room = id.as_str().unwrap().to_owned();
            tokio::time::timeout(Duration::from_secs(5), async {
                while host.lock().unwrap().running.contains_key(&room) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let state = host.lock().unwrap();
            let turn = &state.saved.data.rooms[0].turns[i];
            assert!(turn.error.contains(expected), "{turn:?}");
            assert_eq!(turn.answer, "partial");
            assert!(turn.tools.is_empty());
            assert!(!state.saved.learning["main"].summary().entries[0].finished);
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn paired_evaluation_excludes_labels_and_does_not_train() {
    let (dir, server) = fixture(vec!["错", "正确"]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Write {
        id: String::new(),
        title: "颜色".into(),
        body: "代号指引".into(),
        pinned: true,
        allowed: vec![],
        skill: false,
    }))
    .await
    .unwrap();
    let before = host.snapshot().unwrap();
    let result = host
        .dispatch(Request::Evaluate {
            agent: "main".into(),
            model: "m".into(),
            items: vec![Case {
                rule: "exact".into(),
                question: "代号".into(),
                answer: "正确".into(),
            }],
        })
        .await
        .unwrap();
    assert_eq!(result[0]["baseline"], false);
    assert_eq!(result[0]["guided"], true);
    let requests = server.await.unwrap();
    assert!(!requests[0].to_string().contains("代号指引"));
    assert!(requests[1].to_string().contains("代号指引"));
    assert!(!json!(requests).to_string().contains("正确"));
    assert_eq!(host.snapshot().unwrap(), before);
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
    assert_eq!(tools.len(), 10);
    for name in ["list_agents", "delegate_tasks"] {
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

#[tokio::test]
async fn agent_files_follow_the_agent_across_models_and_keep_legacy_notes_local() {
    let (dir, server) = fixture(vec!["答复", "再次答复", "同事", "暂停"]).await;
    let host = open(&dir);
    let root = dir.path().join("agents/main");
    assert!(fs::read(root.join("BOOTSTRAP.md")).unwrap().is_empty());
    let journal = host.read_document("main", "today").unwrap().file;
    for (file, body) in [
        ("SOUL.md", "先给结论"),
        ("AGENTS.md", "整合建议\n\n验证证据"),
        ("USER.md", "昵称紫薯"),
        ("MEMORY.md", "项目名星河"),
        ("BOOTSTRAP.md", "欢迎词"),
        (journal.as_str(), "考察月面基地"),
    ] {
        host.dispatch(Request::SaveAgentFile {
            agent: "main".into(),
            file: file.into(),
            previous: host.read_document("main", file).unwrap().body,
            body: body.into(),
        })
        .await
        .unwrap();
    }
    host.dispatch(desk(DeskAction::Write {
        id: String::new(),
        title: "仅本模型".into(),
        body: "旧部署".into(),
        pinned: true,
        skill: false,
        allowed: vec![],
    }))
    .await
    .unwrap();
    send_and_wait(&host, "main", "考察月面基地").await;
    assert!(fs::read(root.join("BOOTSTRAP.md")).unwrap().is_empty());
    let mut agent = host.lock().unwrap().saved.data.agents[0].clone();
    let mut model = host.lock().unwrap().saved.data.models[0].clone();
    model.id.clear();
    model.name = "other".into();
    let next = host
        .dispatch(Request::SaveModel {
            model,
            key: String::new(),
        })
        .await
        .unwrap();
    agent.model = next["data"]["models"][1]["id"].as_str().unwrap().into();
    host.dispatch(Request::SaveAgent { agent }).await.unwrap();
    drop(host);
    let host = open(&dir);
    fs::write(root.join("SOUL.md"), "换成短句").unwrap();
    send_and_wait(&host, "main", "考察月面基地").await;
    send_and_wait(&host, "peer", "考察月面基地").await;
    host.dispatch(Request::Learning {
        agent: "main".into(),
        action: LearningAction::Pause,
    })
    .await
    .unwrap();
    send_and_wait(&host, "main", "考察月面基地").await;
    let calls = server.await.unwrap();
    let prompts: Vec<_> = calls
        .iter()
        .map(|v| v["messages"][0]["content"].as_str().unwrap())
        .collect();
    assert_eq!(calls[1]["model"], "other");
    for text in [
        "整合建议",
        "主助手",
        "验证证据",
        "昵称紫薯",
        "项目名星河",
        "考察月面基地",
    ] {
        assert!(prompts[0].contains(text), "{text}");
        assert!(prompts[1].contains(text), "{text}");
        assert!(!prompts[2].contains(text), "{text}");
    }
    for text in ["先给结论", "旧部署", "欢迎词"] {
        assert!(prompts[0].contains(text));
        assert!(!prompts[1].contains(text));
    }
    assert!(prompts[1].contains("换成短句"));
    assert!(prompts[3].contains("昵称紫薯"));
    assert!(!prompts[3].contains("项目名星河"));
    assert!(!prompts[3].contains("考察月面基地"));
    let library = host.persisted().to_string();
    for text in ["换成短句", "昵称紫薯", "项目名星河", "验证证据"] {
        assert!(!library.contains(text));
        assert!(!host.snapshot().unwrap().to_string().contains(text));
    }
}

#[tokio::test]
async fn new_agents_get_an_editable_workspace_without_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(&dir);
    let snapshot = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "小助手".into(),
                english_name: "Little Helper".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let id = snapshot["data"]["agents"][1]["id"].as_str().unwrap();
    let read = |agent: &str, file: &str| Request::ReadAgentFile {
        agent: agent.into(),
        file: file.into(),
    };
    for (agent, folder) in [("main", "main"), (id, "little-helper")] {
        let doc = host.dispatch(read(agent, "BOOTSTRAP.md")).await.unwrap();
        assert!(!doc["body"].as_str().unwrap().is_empty());
        assert!(
            dir.path()
                .join("agents")
                .join(folder)
                .join("memory")
                .is_dir()
        );
    }
    assert!(host.dispatch(read("other", "USER.md")).await.is_err());
    assert!(host.dispatch(read(id, "../main/USER.md")).await.is_err());
    let save = || Request::SaveAgentFile {
        agent: id.into(),
        file: "SOUL.md".into(),
        previous: String::new(),
        body: "草稿".into(),
    };
    host.dispatch(save()).await.unwrap();
    assert!(host.dispatch(save()).await.is_err());
    assert_eq!(
        host.dispatch(read("main", "SOUL.md")).await.unwrap()["body"],
        ""
    );
    assert_eq!(
        host.dispatch(read(id, "SOUL.md")).await.unwrap()["body"],
        "草稿"
    );
}

#[tokio::test]
async fn bootstrap_retries_after_failure_and_skips_commands_and_concurrent_chat() {
    let (dir, server) = fixture(vec!["", "技能", "完成", "并发", "以后"]).await;
    let host = open(&dir);
    host.save_document("main", "BOOTSTRAP.md", "", "初始化提示")
        .unwrap();
    send_and_wait(&host, "main", "首次失败").await;
    send_and_wait(&host, "main", "/command").await;
    let send = |text: &str| Request::Send {
        mode: Default::default(),
        agent: "main".into(),
        room: String::new(),
        text: text.into(),
    };
    host.dispatch(send("第三次")).await.unwrap();
    host.dispatch(send("并发对话")).await.unwrap();
    for _ in 0..200 {
        if host.lock().unwrap().running.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    send_and_wait(&host, "main", "后续").await;
    let calls = server.await.unwrap();
    for req in &calls {
        let text = req["messages"][1]["content"].as_str().unwrap();
        assert_eq!(
            req["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("初始化提示"),
            matches!(text, "首次失败" | "第三次")
        );
    }
    assert!(
        host.read_document("main", "BOOTSTRAP.md")
            .unwrap()
            .body
            .is_empty()
    );
}

#[tokio::test]
async fn incoming_and_peer_roles_exclude_private_documents() {
    let (dir, server) = fixture(vec!["消息", r#"["核对"]"#, "协作", "总结"]).await;
    let host = open(&dir);
    for agent in ["main", "peer"] {
        for (file, text) in [
            ("SOUL.md", "公开风格"),
            ("USER.md", "私人画像"),
            ("MEMORY.md", "私人记忆"),
            ("BOOTSTRAP.md", "私人引导"),
        ] {
            host.save_document(agent, file, "", text).unwrap();
        }
    }
    host.start(
        "main".into(),
        String::new(),
        Plan {
            text: "普通消息".into(),
            ..Default::default()
        },
        Origin::Incoming("m".into(), "mock".into(), String::new()),
    )
    .unwrap();
    for _ in 0..200 {
        if host.lock().unwrap().running.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    host.dispatch(Request::RunTask {
        agent: "main".into(),
        model: "m".into(),
        plan: Plan {
            text: "任务".into(),
            peers: vec!["peer:m".into()],
            ..Default::default()
        },
    })
    .await
    .unwrap();
    let calls = server.await.unwrap();
    for req in [&calls[0], &calls[2]] {
        assert!(req.to_string().contains("公开风格"));
        assert!(!req.to_string().contains("私人"));
    }
    assert!(calls[3].to_string().contains("私人记忆"));
    assert!(!calls[3].to_string().contains("私人引导"));
}

#[test]
fn journal_recall_is_bounded_and_a_new_bootstrap_survives_an_inflight_reply() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(&dir);
    let files = host
        .files(&host.lock().unwrap().saved.data.agents[0])
        .unwrap();
    let mut prompt = String::new();
    let today = chrono::Local::now().date_naive();
    for age in [0, 13, 14, 365] {
        let date = today - chrono::Days::new(age);
        host.save_document(
            "main",
            &format!("memory/{date}.md"),
            "",
            &format!("age-{age}"),
        )
        .unwrap();
    }
    let mut desk = Desk::default();
    files.attach_personal(&mut prompt, &mut desk, true).unwrap();
    assert_eq!(
        desk.entries
            .iter()
            .map(|e| e.body.as_str())
            .collect::<Vec<_>>(),
        ["age-0", "age-13"]
    );
    let first = files.first_turn(&mut prompt).unwrap().unwrap();
    let pending = host.read_document("main", "BOOTSTRAP.md").unwrap();
    host.save_document("main", &pending.file, &pending.body, "replacement")
        .unwrap();
    first.finish();
    assert_eq!(
        host.read_document("main", "BOOTSTRAP.md").unwrap().body,
        "replacement"
    );
}

#[test]
fn legacy_rules_are_imported_once_without_overwriting_existing_markdown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    let root = dir.path().join("agents/main");
    fs::create_dir_all(&root).unwrap();
    let original = "审核证据\n独立复核";
    let rules = "## 交付\n记录版本号\n";
    let legacy = json!({"agents":[
        {"id":"main","name":"编辑","prompt":original},
        {"id":"peer","name":"协作","prompt":""}
    ]})
    .to_string();
    fs::write(&path, &legacy).unwrap();
    fs::write(root.join("AGENTS.md"), rules).unwrap();
    fs::write(root.join("SOUL.md"), "说话简短").unwrap();
    fs::write(
        root.join("IDENTITY.md"),
        "# 身份\n名称：{{name}}\n负责交付\n简介：{{name}}先核对版本\n正文细节",
    )
    .unwrap();
    let merged = format!("{original}\n\n{rules}");
    for expected in ["编辑先核对版本", "校对员先核对版本"] {
        // Once installed, SQLite wins over a stale manifest, including later renames.
        fs::write(&path, &legacy).unwrap();
        let host = open(&dir);
        let snapshot = host.snapshot().unwrap();
        assert_eq!(snapshot["identities"]["main"], expected);
        assert!(!snapshot.to_string().contains("正文细节"));
        let saved: Value = host.persisted();
        for agent in saved["agents"].as_array().unwrap() {
            assert!(agent.get("prompt").is_none());
        }
        assert_eq!(
            host.read_document("main", "AGENTS.md").unwrap().body,
            merged
        );
        assert_eq!(
            host.read_document("main", "SOUL.md").unwrap().body,
            "说话简短"
        );
        let mut agent = host.lock().unwrap().saved.data.agents[0].clone();
        let system = host.role(&agent).unwrap();
        assert_eq!(system.matches(original).count(), 1);
        assert!(system.contains("正文细节"));
        agent.name = "校对员".into();
        host.change(Request::SaveAgent { agent }).unwrap();
        assert_eq!(
            host.snapshot().unwrap()["identities"]["main"],
            "校对员先核对版本"
        );
    }
    let host = open(&dir);
    host.save_document("main", "AGENTS.md", &merged, "新规则")
        .unwrap();
    drop(host);
    let host = open(&dir);
    assert_eq!(
        host.read_document("main", "AGENTS.md").unwrap().body,
        "新规则"
    );
    let agent = host.lock().unwrap().saved.data.agents[0].clone();
    assert!(!host.role(&agent).unwrap().contains(original));
}

#[test]
fn migration_accepts_the_full_old_budgets_and_keeps_the_library_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    let rules = dir.path().join("agents/main/AGENTS.md");
    fs::create_dir_all(rules.parent().unwrap()).unwrap();
    let prompt = "x".repeat(32768);
    let original = json!({"agents":[{"id":"main","name":"助手","prompt":prompt}]}).to_string();
    fs::write(&path, &original).unwrap();
    fs::write(&rules, [0xff]).unwrap();
    assert!(Workspace::open(dir.path().into()).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read(&rules).unwrap(), [0xff]);
    let old = "y".repeat(16384);
    fs::write(&rules, &old).unwrap();
    let host = open(&dir);
    assert_eq!(
        host.read_document("main", "AGENTS.md").unwrap().body,
        format!("{prompt}\n\n{old}")
    );
    assert_eq!(host.snapshot().unwrap()["identities"], json!({}));
}

async fn wait_for_room(host: &Arc<Workspace>, room: &str) -> Turn {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let status = host
                .dispatch(Request::Status { room: room.into() })
                .await
                .unwrap();
            if status.is_null() {
                let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
                return snapshot
                    .data
                    .rooms
                    .iter()
                    .find(|r| r.id == room)
                    .unwrap()
                    .turns
                    .last()
                    .unwrap()
                    .clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn failed_team_reuses_completed_text_branch_once_after_restart() {
    let (dir, server) = fixture(vec![
        r#"["核对来源","核对结果"]"#,
        "完成甲",
        "",
        "补齐乙",
        "汇总完成",
    ])
    .await;
    let host = open(&dir);
    let saved = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "乙".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let key = format!("{}:m", saved["data"]["agents"][2]["id"].as_str().unwrap());
    let room = host
        .dispatch(Request::RunTask {
            agent: "main".into(),
            model: "m".into(),
            plan: Plan {
                text: "核对交付".into(),
                peers: vec!["peer:m".into(), key],
                ..Default::default()
            },
        })
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let first = wait_for_room(&host, &room).await;
    assert!(first.retry_team && !first.error.is_empty() && first.answer.is_empty());
    assert_eq!(
        first
            .consulted
            .iter()
            .filter(|c| c.status == BranchStatus::Completed)
            .count(),
        1
    );
    let missing = first
        .consulted
        .iter()
        .find(|c| c.status == BranchStatus::Failed)
        .unwrap();
    drop(host);
    let host = open(&dir);
    let retry = Request::RetryTeam {
        room: room.clone(),
        index: 0,
    };
    host.dispatch(retry.clone()).await.unwrap();
    let last = wait_for_room(&host, &room).await;
    assert_eq!(last.resumed_from, Some(0));
    assert!(last.experience.is_none());
    assert_eq!(last.answer, "汇总完成");
    assert_eq!(
        last.trace
            .iter()
            .filter(|e| matches!(e, RunEvent::Branch { reused: true, .. }))
            .count(),
        1
    );
    assert!(host.dispatch(retry).await.is_err());
    let requests = server.await.unwrap();
    assert!(requests[3].to_string().contains(&missing.assignment));
    assert!(
        requests[4].to_string().contains("完成甲") && requests[4].to_string().contains("补齐乙")
    );
}

#[tokio::test]
async fn isolated_scene_excludes_history_memory_skills_and_learning() {
    let (dir, server) = fixture(vec!["第一轮答复", "独立答复", "继续"]).await;
    let host = open(&dir);
    let room = send_and_wait(&host, "main", "保密前文").await;
    let mut agent = host.lock().unwrap().saved.data.agents[0].clone();
    agent.scene = Scene::Isolated;
    host.dispatch(Request::SaveAgent { agent }).await.unwrap();
    host.dispatch(desk(DeskAction::Write {
        id: String::new(),
        title: "机密".into(),
        body: "隐藏资料".into(),
        skill: false,
        pinned: true,
        allowed: vec![],
    }))
    .await
    .unwrap();
    host.dispatch(Request::Send {
        mode: Default::default(),
        agent: "main".into(),
        room: room.clone(),
        text: "当前问题".into(),
    })
    .await
    .unwrap();
    let turn = wait_for_room(&host, &room).await;
    assert_eq!(turn.answer, "独立答复");
    assert_eq!(turn.experience, None);
    assert!(turn.recalled.is_empty());
    assert!(
        host.dispatch(Request::RunTask {
            agent: "main".into(),
            model: "m".into(),
            plan: Plan {
                peers: vec!["peer:m".into()],
                text: "咨询".into(),
                ..Default::default()
            }
        })
        .await
        .is_err()
    );
    let mut agent = host.lock().unwrap().saved.data.agents[0].clone();
    agent.scene = Scene::Knowledge;
    host.dispatch(Request::SaveAgent { agent }).await.unwrap();
    host.dispatch(Request::Send {
        mode: Default::default(),
        agent: "main".into(),
        room: room.clone(),
        text: "继续".into(),
    })
    .await
    .unwrap();
    let resumed = wait_for_room(&host, &room).await;
    assert_eq!(resumed.answer, "继续");
    let requests = server.await.unwrap();
    assert_eq!(requests[1]["messages"].as_array().unwrap().len(), 2);
    let input = requests[1].to_string();
    assert!(
        input.contains("当前问题") && !input.contains("隐藏资料") && !input.contains("保密前文")
    );
    assert!(requests[1].get("tools").is_none());
    let resumed = requests[2].to_string();
    assert!(resumed.contains("保密前文") && resumed.contains("隐藏资料"));
    assert!(!resumed.contains("当前问题") && !resumed.contains("独立答复"));
    assert!(requests[2].get("tools").is_none());
}

#[tokio::test]
async fn fallback_is_bounded_and_sends_only_the_current_question() {
    let (dir, server) = fixture(vec!["fallback answer"]).await;
    let host = open(&dir);
    let primary = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    {
        let mut state = host.lock().unwrap();
        let data = &mut state.saved.data;
        let mut backup = data.models[0].clone();
        backup.id = "backup".into();
        data.models[0].base = format!("http://{}/v1", primary.local_addr().unwrap());
        data.models[0].fallback = backup.id.clone();
        data.models.push(backup);
    }
    let failures = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = primary.accept().await.unwrap();
            let _ = read_request(&mut socket).await;
            socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
        }
    });
    send_and_wait(&host, "main", "only this").await;
    failures.await.unwrap();
    let request = server.await.unwrap().remove(0);
    assert_eq!(request["messages"].as_array().unwrap().len(), 1);
    assert_eq!(request["messages"][0]["content"], "only this");
    let s = host.lock().unwrap();
    let turn = &s.saved.data.rooms[0].turns[0];
    assert_eq!(turn.model, "backup");
    assert_eq!(turn.answer, "fallback answer");
    assert!(turn.experience.is_none());
}

#[tokio::test]
async fn image_chat_isolated_and_retained() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let (dir, server) = fixture(vec!["seen"]).await;
    let host = open(&dir);
    let image = format!(
        "data:image/png;base64,{}",
        STANDARD.encode(include_bytes!("../../assets/probe.png"))
    );
    let request = |image| Request::Vision {
        mode: Default::default(),
        agent: "main".into(),
        room: String::new(),
        text: "describe".into(),
        image,
    };
    assert!(
        host.dispatch(request("https://example.invalid".into()))
            .await
            .is_err()
    );
    host.dispatch(request(image.clone())).await.unwrap();
    let payload = server.await.unwrap().remove(0);
    assert_eq!(
        payload["messages"][1]["content"][1]["image_url"]["url"],
        image
    );
    assert!(payload["tools"].is_null());
    for _ in 0..100 {
        if host.lock().unwrap().running.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let s = host.lock().unwrap();
    let turn = &s.saved.data.rooms[0].turns[0];
    assert_eq!(turn.media[0].mime, "image/png");
    assert_eq!(turn.answer, "seen");
    assert!(turn.experience.is_none());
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
async fn only_passed_reviews_leave_a_delivery_to_send_or_recover() {
    let (dir, server) = fixture(vec![
        r#"["收集"]"#,
        "资料",
        "证据不足",
        r#"["收集"]"#,
        "资料",
        "PASS\n已核实",
        "汇总完成",
    ])
    .await;
    let host = open(&dir);
    let channel = Channel::new(
        "main".into(),
        "m".into(),
        "webhook".into(),
        "https://receiver.invalid/results".into(),
        String::new(),
    )
    .unwrap();
    host.lock()
        .unwrap()
        .channels
        .insert(channel.id.clone(), channel);
    let saved = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "复核乙".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let reviewer = format!("{}:m", saved["data"]["agents"][2]["id"].as_str().unwrap());
    for passed in [false, true] {
        let room = host
            .dispatch(Request::RunTask {
                agent: "main".into(),
                model: "m".into(),
                plan: Plan {
                    text: "核对后投递".into(),
                    peers: vec!["peer:m".into(), reviewer.clone()],
                    review_last: true,
                    deliver: true,
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        let room = room.as_str().unwrap();
        let turn = wait_for_room(&host, room).await;
        assert_eq!(turn.error.is_empty(), passed);
        let deliveries = host.mail_snapshot().unwrap().1;
        if passed {
            assert_eq!(deliveries.len(), 1);
            assert_eq!(deliveries[0].task, room);
            assert_eq!(deliveries[0].status, "queued");
        } else {
            assert_eq!(turn.consulted.last().unwrap().status, BranchStatus::Failed);
            assert!(deliveries.is_empty());
        }
    }
    assert_eq!(server.await.unwrap().len(), 7);
    drop(host);
    let deliveries = open(&dir).mail_snapshot().unwrap().1;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status, "queued");
}

#[tokio::test]
async fn required_review_receives_evidence_and_blocks_until_passed() {
    let (dir, server) = fixture(vec![
        r#"["搜集全部材料"]"#,
        "branch-one-data",
        "证据不足",
        "PASS\n依据完整",
        "汇总完成",
    ])
    .await;
    let host = open(&dir);
    let saved = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "复核乙".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let key = format!("{}:m", saved["data"]["agents"][2]["id"].as_str().unwrap());
    let room = host
        .dispatch(Request::RunTask {
            agent: "main".into(),
            model: "m".into(),
            plan: Plan {
                text: "核对交付".into(),
                peers: vec!["peer:m".into(), key],
                review_last: true,
                ..Default::default()
            },
        })
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let first = wait_for_room(&host, &room).await;
    assert!(first.review_last && first.retry_team && first.answer.is_empty());
    assert_eq!(first.consulted[1].status, BranchStatus::Failed);
    drop(host);
    let host = open(&dir);
    host.dispatch(Request::RetryTeam {
        room: room.clone(),
        index: 0,
    })
    .await
    .unwrap();
    let last = wait_for_room(&host, &room).await;
    assert_eq!(last.answer, "汇总完成");
    let requests = server.await.unwrap();
    let planning: Value =
        serde_json::from_str(requests[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(planning["agents"], json!(["复核员"]));
    assert!(requests[1].to_string().contains("搜集全部材料"));
    assert!(requests[2].to_string().contains("branch-one-data"));
    assert!(requests[3].to_string().contains("branch-one-data"));
    assert!(requests[4].to_string().contains("依据完整"));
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

#[test]
fn english_folders_preserve_legacy_documents_and_recover_interrupted_moves() {
    let dir = tempfile::tempdir().unwrap();
    let folders = dir.path().join("agents");
    let id = Uuid::new_v4().to_string();
    let legacy = folders.join(&id);
    fs::create_dir_all(legacy.join("memory")).unwrap();
    fs::write(legacy.join("memory/2025-03-01.md"), "旧日志").unwrap();
    fs::create_dir_all(folders.join("content-editor")).unwrap();
    fs::write(folders.join("content-editor/AGENTS.md"), "保留原目录").unwrap();
    let path = dir.path().join("library.json");
    let old = json!({"agents":[{"id":"main","name":"羲和助手"},{"id":id,"name":"Content Editor"}],
        "rooms":[{"agent":id,"id":"old-room","title":"会话","turns":[]}]})
    .to_string();
    // Repeat with a stale manifest as if the app stopped right after rename.
    for _ in 0..2 {
        fs::write(&path, &old).unwrap();
        let host = open(&dir);
        let doc = host.read_document(&id, "memory/2025-03-01.md").unwrap();
        assert!(doc.directory.ends_with("content-editor-2"));
        assert_eq!(doc.body, "旧日志");
        assert!(!legacy.exists());
        assert_eq!(host.lock().unwrap().saved.data.rooms[0].agent, id);
        assert_eq!(
            fs::read_to_string(folders.join("content-editor/AGENTS.md")).unwrap(),
            "保留原目录"
        );
    }
    let host = open(&dir);
    let mut agent = host.lock().unwrap().saved.data.agents[1].clone();
    agent.name = "内容编辑".into();
    agent.english_name.clear(); // A client that only edits the display name.
    host.change(Request::SaveAgent {
        agent: agent.clone(),
    })
    .unwrap();
    assert!(folders.join("content-editor-2").is_dir());
    for bad in ["main", "../outside", "a/b", "LPT1", "content-editor"] {
        agent.english_name = bad.into();
        assert!(
            host.change(Request::SaveAgent {
                agent: agent.clone()
            })
            .is_err()
        );
    }
    agent.english_name = "News Editor".into();
    host.change(Request::SaveAgent { agent }).unwrap();
    assert!(!folders.join("content-editor-2").exists());
    drop(host);
    let host = open(&dir);
    let doc = host.read_document(&id, "memory/2025-03-01.md").unwrap();
    assert!(doc.directory.ends_with("news-editor"));
    assert_eq!(doc.body, "旧日志");
    assert_eq!(doc.name, "内容编辑");
    assert_eq!(host.lock().unwrap().saved.data.rooms[0].agent, id);
}

#[test]
fn duplicate_english_names_and_swapped_directories_never_share_files() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(&dir);
    let add = |name: &str, english: &str| {
        host.change(Request::SaveAgent {
            agent: Agent {
                name: name.into(),
                english_name: english.into(),
                ..Default::default()
            },
        })
    };
    add("校稿", "Proofreader").unwrap();
    assert!(add("校对", "proofreader").is_err());
    add("Proofreader", "").unwrap();
    let agents = host.lock().unwrap().saved.data.agents.clone();
    assert_eq!(agents[2].english_name, "proofreader-2");
    host.save_document(&agents[1].id, "MEMORY.md", "", "专属记忆")
        .unwrap();
    let folders = dir.path().join("agents");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::metadata(folders.join("proofreader"))
            .unwrap()
            .permissions();
        assert_eq!(permissions.mode() & 0o077, 0);
    }
    fs::rename(folders.join("proofreader-2"), folders.join("backup")).unwrap();
    fs::rename(folders.join("proofreader"), folders.join("proofreader-2")).unwrap();
    assert!(host.read_document(&agents[2].id, "MEMORY.md").is_err());
    assert!(
        host.save_document(&agents[1].id, "MEMORY.md", "", "误写")
            .is_err()
    );
    assert!(!folders.join("proofreader").exists());
    drop(host);
    assert!(Workspace::open(dir.path().into()).is_err());
}
