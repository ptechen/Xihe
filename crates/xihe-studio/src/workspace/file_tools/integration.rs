use super::*;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use xihe_ecs_agent::agent_llm::ToolCall;

fn manager(host: &Arc<Workspace>, interactive: bool) -> Option<FileTools> {
    let s = host.lock().unwrap();
    let data = &s.saved.data;
    FileTools::bind(host, data, &data.agents[0], interactive)
}

fn grant(host: &Workspace, agent: &str, manual: bool, scope: AgentWriteScope) {
    let mut s = host.lock().unwrap();
    let c = &mut s.saved.data.desk_mut(agent, "m").connections;
    c.chat_files = if manual {
        ChatFileScope::All
    } else {
        ChatFileScope::Ask
    };
    c.agent_writes = scope;
}

fn invoke(tools: &FileTools, name: &str, args: Value) -> FileResult<Value> {
    tools
        .execute(name, &ToolCall::new("test", name, args), None)
        .map(|out| out.payload)
}

fn write(root: &str, file: &str, text: &str) -> ToolCall {
    ToolCall::new(
        "append",
        "write",
        json!({"root":root,"path":file,"append":true,"content":text}),
    )
}

#[tokio::test]
async fn ordinary_files_drive_the_entire_workspace_lifecycle() {
    let (dir, _) = validation::fixture(vec![]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let create = json!({"path":"agents/proofreader","kind":"directory"});
    let own = manager(&host, true).unwrap();
    let call = ToolCall::new("op", "create", create.clone());
    assert_eq!(own.permission("create", &call), FileDecision::Ask);
    assert!(invoke(&own, "create", create.clone()).is_err());
    grant(&host, "main", true, AgentWriteScope::Off);
    let files = manager(&host, true).unwrap();
    assert_eq!(files.permission("create", &call), FileDecision::Allow);
    let mut tools = Toolbox::default();
    files.register(&mut tools);
    assert_eq!(
        tools
            .descriptors
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        [
            "list", "read", "create", "write", "edit", "delete", "move", "search"
        ]
    );
    let run = |name, args| invoke(&files, name, args);
    run("create", create.clone()).unwrap();
    assert!(run("create", create).is_err());
    let config = "agents/proofreader/agent.json";
    let content = |name: &str| json!({"path": config, "content":json!({"name":name}).to_string()});
    run("write", content("校稿员")).unwrap();
    assert_eq!(
        run("read", json!({"path":config})).unwrap()["content"],
        content("校稿员")["content"]
    );
    for invalid in [
        json!({"addons":["x"]}),
        json!({"model_id":"unknown"}),
        json!({"name":""}),
    ] {
        assert!(
            run(
                "write",
                json!({"path":config,"content":invalid.to_string()})
            )
            .is_err()
        );
    }
    run(
        "edit",
        json!({"path":config,"old_text":"校稿员","content":"文案校对"}),
    )
    .unwrap();
    let list = run("list", json!({"path":"agents/"})).unwrap();
    assert!(
        list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "文案校对"
                && a["path"] == "agents/proofreader"
                && a["model_id"] == "m")
    );
    for (file, body) in [
        ("IDENTITY.md", "简介：核对文案"),
        ("SOUL.md", "简洁"),
        ("AGENTS.md", "保留原意"),
    ] {
        run(
            "write",
            json!({"path":format!("agents/proofreader/{file}"),"content":body}),
        )
        .unwrap();
    }
    run(
        "write",
        json!({"root":"agent:proofreader","path":"AGENTS.md","append":true,"content":"，核实数字"}),
    )
    .unwrap();
    assert!(
        run(
            "move",
            json!({"path":"agents/proofreader","destination":"agents/main"})
        )
        .is_err()
    );
    run(
        "move",
        json!({"path":"agents/proofreader","destination":"agents/editor"}),
    )
    .unwrap();
    let id = host
        .lock()
        .unwrap()
        .saved
        .data
        .agents
        .last()
        .unwrap()
        .id
        .clone();
    assert_eq!(
        host.read_document(&id, "AGENTS.md").unwrap().body,
        "保留原意，核实数字"
    );
    assert_eq!(
        run("read", json!({"path":"agents/editor/SOUL.md"})).unwrap()["content"],
        "简洁"
    );
    assert!(run("delete", json!({"path":"agents/main"})).is_err());
    assert!(run("delete", json!({"path":"agents/editor/agent.json"})).is_err());
    grant(&host, "main", false, AgentWriteScope::Off);
    assert!(run("delete", json!({"path":"agents/editor"})).is_err());
    drop(files);
    drop(own);
    drop(host);

    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    {
        let s = host.lock().unwrap();
        let data = &s.saved.data;
        assert!(data.agents.iter().any(|a| a.id == id
            && a.english_name == "editor"
            && a.name == "文案校对"
            && a.addons.is_empty()));
        assert!(data.desk(&id, "m").is_none());
    }
    grant(&host, "main", true, AgentWriteScope::Own);
    let tools = manager(&host, true).unwrap();
    let removed = invoke(&tools, "delete", json!({"path":"agents/editor"})).unwrap();
    let trash = dir.path().join(removed["trash"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(trash.join("AGENTS.md")).unwrap(),
        "保留原意，核实数字"
    );
    assert!(!dir.path().join("agents/editor").exists());
    host.dispatch(Request::Load).await.unwrap();
    assert!(
        !host
            .lock()
            .unwrap()
            .saved
            .data
            .agents
            .iter()
            .any(|a| a.id == id)
    );
    invoke(
        &tools,
        "create",
        json!({"path":"agents/editor","kind":"directory"}),
    )
    .unwrap();
    assert_ne!(
        host.lock().unwrap().saved.data.agents.last().unwrap().id,
        id
    );
}

#[tokio::test]
async fn discovery_preserves_inactive_workspaces_and_rejects_untrusted_settings() {
    let (dir, _) = validation::fixture(vec![]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let root = dir.path().join("agents");
    for name in ["author", "inactive", "invalid", "archived"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("AGENTS.md"), "旧规则").unwrap();
    }
    fs::write(root.join("inactive/.xihe-id"), "unregistered").unwrap();
    fs::write(root.join("archived/.xihe-id"), "other").unwrap();
    fs::write(
        root.join("invalid/agent.json"),
        r#"{"all_workspaces":true}"#,
    )
    .unwrap();
    fs::write(root.join("author/agent.json"), r#"{"name":"作家"}"#).unwrap();
    host.dispatch(Request::Load).await.unwrap();
    host.dispatch(Request::Load).await.unwrap();
    {
        let s = host.lock().unwrap();
        assert_eq!(s.saved.data.agents.len(), 3);
        let found = &s.saved.data.agents[2];
        assert_eq!(found.name, "作家");
        assert_eq!(found.model, "m");
        assert!(s.saved.data.desk(&found.id, "m").is_none());
    }
    grant(&host, "main", true, AgentWriteScope::Own);
    let tools = manager(&host, true).unwrap();
    let conflict = invoke(
        &tools,
        "create",
        json!({"path":"agents/inactive","kind":"directory"}),
    )
    .unwrap_err();
    assert_eq!(conflict.issue, Some(FileIssue::NameOccupied));
    assert!(conflict.message.contains("agents/inactive-2"));
    let list = invoke(&tools, "list", json!({"path":"agents"})).unwrap();
    assert_eq!(list["occupied"], json!(["archived", "inactive", "invalid"]));
    assert!(invoke(&tools, "read", json!({"path":"agents/inactive/AGENTS.md"})).is_err());
    assert!(
        invoke(
            &tools,
            "create",
            json!({"path":"agents/inactive","kind":"directory"})
        )
        .is_err()
    );
    assert_eq!(
        fs::read_to_string(root.join("inactive/AGENTS.md")).unwrap(),
        "旧规则"
    );
    fs::write(root.join("author/agent.json"), r#"{"name":"作者"}"#).unwrap();
    host.dispatch(Request::Load).await.unwrap();
    let mut agent = host.lock().unwrap().saved.data.agents[2].clone();
    assert_eq!(agent.name, "作者");
    agent.name = "编剧".into();
    host.dispatch(Request::SaveAgent { agent }).await.unwrap();
    assert!(
        fs::read_to_string(root.join("author/agent.json"))
            .unwrap()
            .contains("编剧")
    );
}

#[tokio::test]
async fn automatic_scope_is_independent_and_rechecked_at_execution() {
    let (dir, _) = validation::fixture(vec![]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let peer = format!(
        "agent:{}",
        host.lock().unwrap().saved.data.agents[1].english_name
    );
    for interactive in [true, false] {
        let own = manager(&host, interactive).unwrap();
        let mut tools = Toolbox::default();
        own.register(&mut tools);
        assert_eq!(tools.descriptors.len(), 8);
        assert!(
            own.execute("write", &write(&peer, "MEMORY.md", "拒绝"), None)
                .is_err()
        );
        assert!(invoke(&own, "read", json!({"root":peer,"path":"AGENTS.md"})).is_err());
        assert!(
            invoke(
                &own,
                "create",
                json!({"path":"agents/assistant","kind":"directory"})
            )
            .is_err()
        );
    }
    grant(&host, "main", false, AgentWriteScope::All);
    let all = manager(&host, false).unwrap();
    let created = invoke(
        &all,
        "create",
        json!({"path":"agents/assistant","kind":"directory"}),
    )
    .unwrap();
    assert_eq!(created["created"], "agents/assistant");
    all.execute("write", &write(&peer, "MEMORY.md", "摘要"), None)
        .unwrap();
    assert_eq!(
        invoke(&all, "read", json!({"root":peer,"path":"MEMORY.md"})).unwrap()["content"],
        "摘要"
    );
    grant(&host, "main", false, AgentWriteScope::Off);
    assert!(
        all.execute("write", &write(&peer, "MEMORY.md", "第二条"), None)
            .is_err()
    );
    assert!(manager(&host, false).is_none());
    assert_eq!(
        host.read_document("peer", "MEMORY.md").unwrap().body,
        "摘要"
    );
}

#[tokio::test]
async fn scheduled_channel_and_peer_runs_use_their_own_grants() {
    let (dir, _) = validation::fixture(vec![]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    host.lock().unwrap().saved.data.models[0].base =
        format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for step in ["计划", "", "消息", "", "分工", "协作", "", "汇总"] {
            let (mut conn, _) = listener.accept().await.unwrap();
            let request = crate::tests::read_request(&mut conn).await;
            let mut message = json!({"role":"assistant","content":"完成"});
            if step == "分工" {
                message["content"] = json!(r#"["核对"]"#);
            } else if matches!(step, "计划" | "消息" | "协作") {
                let tools = request["tools"].as_array().unwrap();
                assert_eq!(tools.len(), if step == "协作" { 11 } else { 8 });
                for name in ["list_agents", "delegate_tasks", "artifact"] {
                    assert_eq!(
                        tools.iter().any(|t| t["function"]["name"] == name),
                        step == "协作"
                    );
                }
                assert!(tools.iter().any(|t| t["function"]["name"] == "write"));
                message["content"] = json!("");
                message["tool_calls"] = json!([{"id":"op","type":"function","function":{
                    "name":"write", "arguments":write("self","MEMORY.md",if step=="协作"{step}else if step=="计划"{"\n计划"}else{"\n消息"}).arguments.to_string()}}]);
            } else if step.is_empty() {
                let result = request["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(result["role"], "tool");
                assert!(!result.to_string().contains("saved private data"));
                assert!(
                    result["content"].as_str().unwrap().contains("saved"),
                    "{result}"
                );
            }
            let reason = if message.get("tool_calls").is_some() {
                "tool_calls"
            } else {
                "stop"
            };
            let body = json!({"model":"demo","choices":[{"index":0,"message":message,"finish_reason":reason}]}).to_string();
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    grant(&host, "main", false, AgentWriteScope::Own);
    grant(&host, "peer", false, AgentWriteScope::Own);
    host.save_document("main", "MEMORY.md", "", "saved private data")
        .unwrap();
    let wait = || async {
        tokio::time::timeout(Duration::from_secs(6), async {
            while !host.lock().unwrap().running.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };
    host.configure(
        "main",
        "m",
        DeskAction::Schedule {
            plan: Plan {
                text: "计划任务".into(),
                ..Default::default()
            },
            watch: None,
            delay: 1,
            calendar: None,
            minutes: 0,
        },
    )
    .await
    .unwrap();
    host.lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .schedules[0]
        .next = 0;
    host.tick().unwrap();
    wait().await;
    host.start(
        "main".into(),
        String::new(),
        Plan {
            text: "远程消息".into(),
            ..Default::default()
        },
        Origin::Incoming("m".into(), "mock".into(), "event".into()),
    )
    .unwrap();
    wait().await;
    host.start(
        "main".into(),
        String::new(),
        Plan {
            text: "与协作者核对".into(),
            peers: vec!["peer:m".into()],
            execute_peers: false,
            ..Default::default()
        },
        Origin::Manual("m".into()),
    )
    .unwrap();
    wait().await;
    tokio::time::timeout(Duration::from_secs(6), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        host.read_document("main", "MEMORY.md").unwrap().body,
        "saved private data\n计划\n消息"
    );
    assert_eq!(
        host.read_document("peer", "MEMORY.md").unwrap().body,
        "协作"
    );
}

#[tokio::test]
async fn streamed_file_call_is_applied_once_before_the_final_answer() {
    let (dir, _) = validation::fixture(vec![]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    {
        let mut s = host.lock().unwrap();
        let m = &mut s.saved.data.models[0];
        m.base = format!("http://{}/v1", listener.local_addr().unwrap());
        m.stream = true;
        s.saved.data.desk_mut("main", "m").connections.chat_files = ChatFileScope::Own;
    }
    let server = tokio::spawn(async move {
        for step in 0..2 {
            let (mut conn, _) = listener.accept().await.unwrap();
            let req = crate::tests::read_request(&mut conn).await;
            assert_eq!(req["stream"], true);
            let (delta, reason) = if step == 0 {
                let arguments = write("self", "workspace/report.md", "完成")
                    .arguments
                    .to_string();
                (
                    json!({"tool_calls":[{"index":0,"id":"op","type":"function","function":{"name":"write","arguments":arguments}}]}),
                    "tool_calls",
                )
            } else {
                let msg = req["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(msg["role"], "tool");
                assert!(msg["content"].as_str().unwrap().contains("saved"));
                (json!({"content":"已写入"}), "stop")
            };
            let chunk = json!({"model":"demo","choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
            let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    crate::tests::send_with_approvals(&host, "main", "记录", &["文件操作 · write"]).await;
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("agents/main/workspace/report.md")).unwrap(),
        "完成"
    );
    let turn = &host.lock().unwrap().saved.data.rooms[0].turns[0];
    assert_eq!(turn.answer, "已写入");
    assert_eq!(turn.tools, ["write"]);
    assert!(turn.approval.is_none());
}

#[test]
fn old_grants_migrate_and_an_absent_grant_requires_confirmation() {
    for (legacy, scope) in [(true, ChatFileScope::All), (false, ChatFileScope::Ask)] {
        let c: Connections = serde_json::from_value(json!({"manage_agents":legacy})).unwrap();
        assert_eq!(c.chat_files, scope);
        let stored = serde_json::to_value(&c).unwrap();
        assert!(stored.get("manage_agents").is_none());
        assert_eq!(serde_json::from_value::<Connections>(stored).unwrap(), c);
    }
    assert_eq!(Connections::default().chat_files, ChatFileScope::Ask);
}

#[tokio::test]
async fn one_time_access_is_scoped_to_the_call_and_does_not_change_saved_permissions() {
    let (dir, _) = validation::fixture(vec![]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let files = manager(&host, true).unwrap();
    let create = ToolCall::new(
        "once",
        "create",
        json!({"kind":"directory","path":"agents/editor"}),
    );
    assert!(files.execute("create", &create, None).is_err());
    assert!(!dir.path().join("agents/editor").exists());
    let creation = files.approval_scope("create", &create.arguments).unwrap();
    files.execute("create", &create, Some(&creation)).unwrap();
    let update = write("self", "agents/editor/AGENTS.md", "授权一次");
    let approval = files.approval_scope("write", &update.arguments).unwrap();
    assert!(files.execute("write", &update, None).is_err());
    assert!(
        manager(&host, false)
            .unwrap()
            .execute("write", &update, Some(&approval))
            .is_err()
    );
    files.execute("write", &update, Some(&approval)).unwrap();
    assert!(files.execute("write", &update, None).is_err());
    let editor = host
        .lock()
        .unwrap()
        .saved
        .data
        .agents
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        host.read_document(&editor.id, "AGENTS.md").unwrap().body,
        "授权一次"
    );
    assert!(host.lock().unwrap().saved.data.desk("main", "m").is_none());
    // Simulate a crash while moving a directory to the trash, before the manifest commits.
    directories::Archive::stage(dir.path(), &editor).unwrap();
    drop(files);
    drop(host);
    let host = Workspace::open(dir.path().into()).unwrap();
    assert_eq!(
        host.read_document(&editor.id, "AGENTS.md").unwrap().body,
        "授权一次"
    );
}
