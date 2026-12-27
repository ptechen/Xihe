use super::*;

#[tokio::test]
async fn a_refused_peer_write_allows_a_reply_but_not_positive_learning() {
    let studio = Studio::new().await;
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .learn = true;
    let room = studio.start();
    call(
        studio.next().await.0,
        "delegate_tasks",
        json!({"tasks":[{"agent":"writer","task":"保存草稿"}]}),
    )
    .await;
    call(
        studio.next().await.0,
        "write",
        json!({"path":"workspace/draft.md","content":"draft"}),
    )
    .await;
    studio
        .decide(&room, "作者 (@writer) · 文件操作 · write", false, false)
        .await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(writer, "写入未获批准").await;
    say(studio.next().await.0, "未保存草稿").await;
    let turn = studio.finish(&room).await;
    assert!(turn.error.is_empty());
    assert_eq!(turn.consulted[0].status, BranchStatus::Completed);
    assert_eq!(turn.answer, "未保存草稿");

    // If reflection starts it will block waiting for the mock model.
    timeout(
        Duration::from_secs(5),
        studio.host.dispatch(Request::Review {
            room,
            index: 0,
            review: Review::Helpful,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    let state = studio.host.lock().unwrap();
    let profile = &state.saved.learning["main"];
    let summary = profile.summary();
    let entry = &summary.entries[0];
    assert!(entry.finished);
    assert_eq!(entry.review, Some(Review::Helpful));
    assert_eq!((entry.denied, entry.tool_errors), (1, 0));
    assert!(!profile.approved_sample(&turn));
    assert!(
        state
            .saved
            .data
            .desk("main", "m")
            .unwrap()
            .review_status
            .is_empty()
    );
}

#[tokio::test]
async fn planning_keeps_leader_and_recruited_agents_read_only_even_with_write_grants() {
    let studio = Studio::new().await;
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .chat_files = ChatFileScope::All;
    let bootstrap = studio.host.root.join("agents/main/BOOTSTRAP.md");
    fs::write(&bootstrap, "首次问候").unwrap();
    let room = studio
        .host
        .dispatch(Request::Send {
            agent: "main".into(),
            room: String::new(),
            mode: PermissionMode::Plan,
            text: "请 @作者 拟定计划".into(),
        })
        .await
        .unwrap();
    let room = room.as_str().unwrap();
    let forbidden = json!({"path":"workspace/plan.md","content":"未经授权的写入"});
    let (lead, req) = studio.next().await;
    let check_read_only = |req: &Value| {
        let system = req["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("Plan 模式"));
        assert!(!system.contains("首次问候"));
        let names = req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(names.contains(&"read"));
        assert!(names.iter().all(|n| matches!(
            *n,
            "list" | "read" | "search" | "delegate_tasks" | "list_agents"
        )));
    };
    check_read_only(&req);
    call(lead, "write", forbidden.clone()).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"writer","task":"列出步骤"}]}),
    )
    .await;
    let (writer, req) = studio.next().await;
    check_read_only(&req);
    call(writer, "write", forbidden).await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(writer, "建议先核对需求").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "建议先核对需求");
    say(lead, "核对需求后再写文件").await;
    let turn = studio.finish(room).await;
    assert_eq!(turn.mode, PermissionMode::Plan);
    assert_eq!(turn.consulted[0].status, BranchStatus::Completed);
    for actor in ["main", "writer"] {
        assert!(
            !studio
                .host
                .root
                .join(format!("agents/{actor}/workspace/plan.md"))
                .exists()
        );
    }
    assert_eq!(fs::read_to_string(bootstrap).unwrap(), "首次问候");
}

#[tokio::test]
async fn auto_allows_workspace_changes_and_blocks_other_writes_without_waiting() {
    let studio = Studio::new().await;
    let room = studio
        .host
        .dispatch(Request::Send {
            agent: "main".into(),
            room: String::new(),
            mode: PermissionMode::Auto,
            text: "处理文档".into(),
        })
        .await
        .unwrap();
    let (lead, req) = studio.next().await;
    assert!(
        !req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "delete")
    );
    let path = "workspace/notes.md";
    call(lead, "write", json!({"path":path,"content":"original"})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "move", json!({"path":path,"destination":"new.md"})).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(lead, "delete", json!({"path":path})).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "write",
        json!({"root":"agent:writer","path":path,"content":"outside"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "只写入了工作区").await;
    let turn = studio.finish(room.as_str().unwrap()).await;
    assert_eq!(turn.mode, PermissionMode::Auto);
    assert!(turn.approval.is_none() && turn.error.is_empty());
    assert_eq!(
        fs::read_to_string(studio.host.root.join("agents/main").join(path)).unwrap(),
        "original"
    );
    assert!(!studio.host.root.join("agents/writer").join(path).exists());
}

#[tokio::test]
async fn manual_reads_run_without_a_prompt() {
    let studio = Studio::new().await;
    let room = studio.start();
    let path = studio.host.root.join("agents/main/workspace");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("readme.txt"), "fixture").unwrap();
    for (name, args) in [
        ("list", json!({"path":"workspace"})),
        ("read", json!({"path":"workspace/readme.txt"})),
        ("read", json!({"path":"agent.json"})),
        ("search", json!({"path":"workspace","query":"fixture"})),
    ] {
        call(studio.next().await.0, name, args).await;
    }
    let (lead, req) = studio.next().await;
    assert!(last(&req).to_string().contains("readme.txt"));
    say(lead, "已读取").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.tools, ["list", "read", "read", "search"]);
    assert!(turn.trace.iter().all(|event| match event {
        RunEvent::Approval { .. } => false,
        RunEvent::Tool { state, .. } => *state == ToolState::Completed,
        _ => true,
    }));
}

#[tokio::test]
async fn remembered_file_changes_cover_a_mixed_batch_and_the_next_instruction() {
    let studio = Studio::new().await;
    let room = studio.start();
    let path = "workspace/draft.txt";
    let calls = [
        ("create", json!({"path":path})),
        (
            "write",
            json!({"root":"self","path":path,"content":"first"}),
        ),
        (
            "edit",
            json!({"path":path,"old_text":"first","content":"second"}),
        ),
    ]
    .into_iter()
    .map(|(name, args)| {
        json!({
            "id":name,"type":"function","function":{"name":name,"arguments":args.to_string()}
        })
    })
    .collect::<Vec<_>>();
    respond(
        studio.next().await.0,
        json!({"role":"assistant","content":"","tool_calls":calls}),
    )
    .await;
    studio.decide(&room, "文件操作 · create", true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "第一条指令完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.tools, ["create", "write", "edit"]);
    let file = studio.host.root.join("agents/main").join(path);
    assert_eq!(fs::read_to_string(&file).unwrap(), "second");

    studio
        .host
        .dispatch(Request::Send {
            agent: "main".into(),
            room: room.clone(),
            text: "继续修改草稿".into(),
            mode: PermissionMode::Manual,
        })
        .await
        .unwrap();
    call(
        studio.next().await.0,
        "edit",
        json!({"path":path,"old_text":"second","content":"third"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(
        lead,
        "write",
        json!({"path":"agents/main/workspace/draft.txt","append":true,"content":"!"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "第二条指令完成").await;
    studio.finish(&room).await;
    assert_eq!(fs::read_to_string(file).unwrap(), "third!");
}

#[tokio::test]
async fn manual_grants_follow_the_operation_across_arguments_and_turns_in_one_chat() {
    let studio = Studio::new().await;
    let first = studio.start();
    let path = "workspace/approved.md";
    let file = studio.host.root.join("agents/main").join(path);
    let write = |text: &str| json!({"path":path,"append":true,"content":text});
    let label = "文件操作 · write";
    call(studio.next().await.0, "write", write("A")).await;
    studio.decide(&first, label, true, false).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "write", write("A")).await;
    studio.decide(&first, label, true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "write", write("B")).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "delete", json!({"path":path})).await;
    studio
        .decide(&first, "文件操作 · delete", false, false)
        .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "write",
        json!({"path":"agents/writer/AGENTS.md","content":"outside"}),
    )
    .await;
    studio.decide(&first, label, false, false).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "处理完毕").await;
    let turn = studio.finish(&first).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "AAB");
    assert!(!serde_json::to_string(&turn).unwrap().contains(path));

    let send = |room: &str, mode| Request::Send {
        agent: "main".into(),
        room: room.into(),
        text: "重复请求".into(),
        mode,
    };
    studio
        .host
        .dispatch(send(&first, PermissionMode::Manual))
        .await
        .unwrap();
    call(
        studio.next().await.0,
        "write",
        json!({"root":"self","content":"C","path":"workspace/another.md"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "已重复").await;
    let turn = studio.finish(&first).await;
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            reused_approval: true,
            state: ToolState::Completed,
            ..
        }
    )));

    let second = studio.start();
    call(studio.next().await.0, "write", write("A")).await;
    studio.decide(&second, label, false, false).await;
    say(studio.next().await.0, "已拒绝").await;
    studio.finish(&second).await;
    studio
        .host
        .dispatch(send(&first, PermissionMode::Plan))
        .await
        .unwrap();
    say(studio.next().await.0, "计划").await;
    studio.finish(&first).await;
    studio
        .host
        .dispatch(send(&first, PermissionMode::Manual))
        .await
        .unwrap();
    call(studio.next().await.0, "write", write("A")).await;
    studio.decide(&first, label, false, false).await;
    say(studio.next().await.0, "已拒绝").await;
    studio.finish(&first).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "AAB");
    assert_eq!(
        fs::read_to_string(file.with_file_name("another.md")).unwrap(),
        "C"
    );
}
