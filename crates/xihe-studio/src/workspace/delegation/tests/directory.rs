use super::*;

#[tokio::test]
async fn manual_and_scheduled_plans_accept_more_than_four_distinct_peers() {
    let studio = Studio::new().await;
    let peers = studio.add_peers(5);
    let mut plan = Plan {
        text: "分工检查".into(),
        peers: peers
            .iter()
            .map(|a| format!("{}:{}", a.id, a.model))
            .collect(),
        ..Default::default()
    };
    let state = studio.host.lock().unwrap();
    let leader = state.bound("main", "m").unwrap();
    let manual = Origin::Manual("m".into());
    let scheduled = Origin::Scheduled("m".into(), "job".into());
    for origin in [&manual, &scheduled] {
        assert_eq!(
            state.peers(leader, &plan, origin).unwrap().len(),
            peers.len()
        );
    }
    plan.peers.push(plan.peers[0].clone());
    assert!(state.peers(leader, &plan, &manual).is_err());
}

#[tokio::test]
async fn directory_is_limited_to_private_interactive_leaders_and_rechecks_grants() {
    let studio = Studio::new().await;
    let data = studio.host.lock().unwrap().saved.data.clone();
    let plan = Plan::default();
    let bind = |id: usize, origin, plan: &Plan| {
        Delegation::bind(&studio.host, &data.agents[id], &data, &origin, plan)
    };
    for origin in [
        Origin::Scheduled("m".into(), "job".into()),
        Origin::Vision("image".into(), Default::default()),
        Origin::Incoming("m".into(), "channel".into(), "event".into()),
        Origin::Retry("m".into(), 0),
    ] {
        assert!(bind(0, origin, &plan).is_none());
    }
    assert!(bind(2, Origin::Chat(Default::default()), &plan).is_none());
    assert!(bind(3, Origin::Chat(Default::default()), &plan).is_none());
    let manual = || Origin::Manual("m".into());
    assert!(
        bind(
            0,
            manual(),
            &Plan {
                peers: vec!["a:p".into(), "b:p".into()],
                review_last: true,
                ..Default::default()
            }
        )
        .is_none()
    );
    assert!(
        bind(
            0,
            manual(),
            &Plan {
                deliver: true,
                ..Default::default()
            }
        )
        .is_none()
    );
    let directory = bind(0, manual(), &plan).unwrap();
    assert!(directory.resolve(&["main"]).is_err());
    assert!(directory.resolve(&["writer", "@作者"]).is_err());
    assert!(directory.resolve(&["@<writer>"]).is_ok());
    assert!(directory.resolve(&["writer", "solo"]).is_err());
    assert_eq!(
        directory.list("复核").unwrap()["agents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .delegation = DelegationScope::Off;
    assert!(directory.resolve(&["writer"]).is_err());
    assert!(directory.list("").is_err());
}

#[tokio::test]
async fn a_recreated_agent_requires_a_new_delete_approval_in_the_same_chat() {
    let studio = Studio::new().await;
    let room = studio.start();
    let path = "agents/writer";
    call(studio.next().await.0, "delete", json!({"path":path})).await;
    studio.decide(&room, "文件操作 · delete", true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["deleted"], path);
    call(lead, "create", json!({"path":path, "kind":"directory"})).await;
    studio.decide(&room, "文件操作 · create", true, false).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], path);
    call(lead, "delete", json!({"path":path})).await;
    studio
        .decide(&room, "文件操作 · delete", false, false)
        .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "已保留新的智能体").await;
    studio.finish(&room).await;
    let state = studio.host.lock().unwrap();
    assert!(
        state
            .saved
            .data
            .agents
            .iter()
            .any(|a| a.english_name == "writer" && a.id != "a")
    );
}

#[tokio::test]
async fn remembered_agent_creation_initializes_only_agents_created_by_that_grant() {
    let studio = Studio::new().await;
    let room = studio.start();
    let create = |name| json!({"path":format!("agents/{name}"),"kind":"directory"});
    call(studio.next().await.0, "create", create("editor")).await;
    studio.decide(&room, "文件操作 · create", true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], "agents/editor");
    call(
        lead,
        "write",
        json!({"path":"agents/editor/agent.json","content":r#"{"name":"编辑"}"#}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req).get("error").is_none());
    call(
        lead,
        "write",
        json!({"root":"agents","path":"editor/AGENTS.md","content":"规则"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(
        lead,
        "write",
        json!({"root":"agent:editor","path":"IDENTITY.md","content":"身份"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "已创建").await;
    let turn = studio.finish(&room).await;
    assert_eq!(
        turn.trace
            .iter()
            .filter(|e| matches!(e, RunEvent::Approval { .. }))
            .count(),
        1
    );

    studio
        .host
        .dispatch(Request::Send {
            room: room.clone(),
            agent: "main".into(),
            text: "再建一位".into(),
            mode: PermissionMode::Manual,
        })
        .await
        .unwrap();
    call(
        studio.next().await.0,
        "create",
        json!({"root":"agents","path":"artist","kind":"directory"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], "agents/artist");
    call(
        lead,
        "write",
        json!({"path":"agents/artist/AGENTS.md","content":"新规则"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    // A duplicate create cannot authorize writes to a pre-existing agent.
    call(lead, "create", create("writer")).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "write",
        json!({"path":"agents/writer/AGENTS.md","content":"禁止"}),
    )
    .await;
    studio.decide(&room, "文件操作 · write", false, false).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "已保留原文件").await;
    studio.finish(&room).await;
}

#[tokio::test]
async fn newly_created_agent_can_join_the_same_turn_and_stops_with_the_leader() {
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
    let room = studio.start();
    call(
        studio.next().await.0,
        "create",
        json!({"path":"agents/editor","kind":"directory"}),
    )
    .await;
    studio.decide(&room, "文件操作 · create", true, false).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], "agents/editor");
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"editor","task":"校对"}]}),
    )
    .await;
    let (_pending, req) = studio.next().await;
    assert_eq!(last(&req), json!({"assignment":"校对"}));
    assert!(tool(&req, "delegate_tasks").is_some());
    studio
        .host
        .dispatch(Request::Stop { room: room.clone() })
        .await
        .unwrap();
    let turn = studio.finish(&room).await;
    assert_eq!(turn.error, "已停止");
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    assert!(turn.approval.is_none() && !turn.retry_team);
}

#[tokio::test]
async fn invalid_batches_fail_before_any_branch_is_launched() {
    let studio = Studio::new().await;
    let room = studio.start();
    let (mut lead, _) = studio.next().await;
    for args in [
        json!({"tasks":[]}),
        json!({"tasks":[{"agent":"writer","task":"first"},{"agent":"writer","task":"second"}]}),
        json!({"tasks":[{"agent":"writer","task":"valid"},{"agent":"solo","task":"isolated"}]}),
        json!({"tasks":[{"agent":"writer","task":"x".repeat(4097)}]}),
        json!({"tasks":[{"agent":"writer","task":"test","model":"m"}]}),
    ] {
        call(lead, "delegate_tasks", args).await;
        let (next, req) = studio.next().await;
        assert_eq!(req["model"], "lead");
        assert!(last(&req)["error"].is_string());
        lead = next;
    }
    say(lead, "没有派发").await;
    let turn = studio.finish(&room).await;
    assert!(turn.consulted.is_empty() && turn.error.is_empty());
}
