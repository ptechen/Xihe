use super::*;
use crate::tests::{read_request, send_and_wait};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, task::JoinHandle};

async fn fixture(replies: Vec<&'static str>) -> (tempfile::TempDir, JoinHandle<Vec<Value>>) {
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
    send_and_wait(&host, "main", "/检查 环境").await;
    let calls = server.await.unwrap();
    assert!(calls[2].to_string().contains("蓝色预发布"));
    assert!(calls[2].to_string().contains("核对版本"));
    assert!(calls[3].to_string().contains("核对版本"));
    for req in &calls[4..] {
        assert!(!req.to_string().contains("蓝色预发布") && !req.to_string().contains("核对版本"));
    }
}

#[tokio::test]
async fn scheduled_team_claims_once_and_keeps_notes_on_the_leader() {
    let (dir, server) = fixture(vec![r#"["检查交付物"]"#, "缺少验收证据", "补齐验收证据"]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Write {
        id: String::new(),
        title: "内部".into(),
        body: "主助手专有".into(),
        skill: false,
        pinned: true,
    }))
    .await
    .unwrap();
    let plan = Plan {
        text: "检查项目".into(),
        peers: vec!["peer:m".into()],
        execute_peers: false,
        deliver: false,
    };
    host.dispatch(desk(DeskAction::Schedule {
        plan,
        delay: 1,
        minutes: 0,
    }))
    .await
    .unwrap();
    {
        let mut s = host.lock().unwrap();
        s.saved.data.desks[0].schedules[0].next = 0;
        host.store(&s.saved).unwrap();
    }
    drop(host);
    let host = open(&dir);
    host.tick().unwrap();
    host.tick().unwrap();
    let calls = server.await.unwrap();
    for _ in 0..100 {
        if host.lock().unwrap().running.is_empty() {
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
        plan: Plan {
            text: "消息测试".into(),
            deliver: true,
            ..Default::default()
        },
        delay: 1,
        minutes: 0,
    }))
    .await
    .unwrap();
    host.dispatch(connect(&format!("{secret}2"))).await.unwrap();
    {
        let s = host.lock().unwrap();
        let saved = &s.saved.data;
        let task = &saved.desks[0].schedules[0];
        let origin = Origin::Scheduled("m".into(), task.id.clone());
        assert!(s.destination(&saved.agents[0], &origin).is_err());
    }
    assert!(
        !fs::read_to_string(dir.path().join("library.json"))
            .unwrap()
            .contains("example-token")
    );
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
