use super::*;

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
        STANDARD.encode(include_bytes!("../../../assets/probe.png"))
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
