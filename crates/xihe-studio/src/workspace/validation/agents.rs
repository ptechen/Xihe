use super::*;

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
