use super::*;

async fn install_clock(studio: &Studio) {
    let snapshot = studio
        .host
        .dispatch(Request::Install {
            source: "xihe:clock".into(),
            plugin: true,
            trusted: true,
            icon: None,
        })
        .await
        .unwrap();
    studio
        .host
        .dispatch(Request::Toggle {
            agent: "a".into(),
            id: snapshot["data"]["addons"][0]["id"].as_str().unwrap().into(),
            enable: true,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn queued_writer_loses_external_tools_when_access_is_revoked() {
    let studio = Studio::new().await;
    install_clock(&studio).await;
    let grant = |allowed| {
        let mut state = studio.host.lock().unwrap();
        let connections = &mut state.saved.data.desk_mut("a", "p").connections;
        connections.delegated_tools = allowed;
    };
    grant(true);
    let mut tasks: Vec<_> = studio
        .add_peers(12)
        .iter()
        .map(|a| json!({"agent":a.english_name,"task":"检查"}))
        .collect();
    tasks.push(json!({"agent":"writer","task":"核对时间"}));
    let room = studio.start();
    call(
        studio.next().await.0,
        "delegate_tasks",
        json!({"tasks":tasks}),
    )
    .await;
    let mut held = Vec::new();
    for _ in 0..12 {
        let (peer, req) = studio.next().await;
        assert_eq!(last(&req)["assignment"], "检查");
        held.push(peer);
    }
    grant(false);
    say(held.pop().unwrap(), "通过").await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["assignment"], "核对时间");
    assert!(tool(&req, "world_clock").is_none());
    say(writer, "已关闭").await;
    for peer in held {
        say(peer, "通过").await;
    }
    say(studio.next().await.0, "已汇总").await;
    assert!(studio.finish(&room).await.error.is_empty());
}

#[tokio::test]
async fn activation_rechecks_the_chain_binding_and_current_servers() {
    let studio = Studio::new().await;
    let directory = {
        let mut state = studio.host.lock().unwrap();
        let data = &mut state.saved.data;
        let connections = &mut data.desk_mut("a", "p").connections;
        connections.delegated_tools = true;
        connections.servers.push(McpServer {
            name: "media".into(),
            enabled: true,
            ..Default::default()
        });
        Delegation::bind(
            &studio.host,
            &data.agents[0],
            data,
            &Origin::Chat(PermissionMode::Auto),
            &Plan::default(),
        )
        .unwrap()
    };
    let peers = directory.resolve(&["writer"]).unwrap();
    let queued = peers[0].as_ref().unwrap();
    let activate = || directory.activate(queued);
    let servers = || activate().unwrap().execution.unwrap().connections.servers;
    assert_eq!(servers().len(), 1);
    {
        let mut state = studio.host.lock().unwrap();
        let connections = &mut state.saved.data.desk_mut("a", "p").connections;
        connections.servers.clear();
    }
    assert!(servers().is_empty());
    studio.host.lock().unwrap().saved.data.agents[1].model = "m".into();
    assert!(activate().is_err());
    {
        let mut state = studio.host.lock().unwrap();
        let data = &mut state.saved.data;
        data.agents[1].model = "p".into();
        data.desk_mut("main", "m").connections.delegation = DelegationScope::Off;
    }
    assert!(activate().is_err());
}

#[tokio::test]
async fn delegated_plugins_require_the_recipient_binding_and_approval() {
    let studio = Studio::new().await;
    install_clock(&studio).await;
    let configure = |allowed| {
        let mut state = studio.host.lock().unwrap();
        let connections = &mut state.saved.data.desk_mut("a", "p").connections;
        connections.delegated_tools = allowed;
        connections.delegation = DelegationScope::Off;
        connections.agent_writes = AgentWriteScope::Off;
        connections.desktop = true;
        connections.nodes = vec!["office".into()];
    };
    configure(false);
    let room = studio.start();
    let assign = json!({"tasks":[{"agent":"writer","task":"检查时间"}]});
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "world_clock").is_none());
    call(lead, "delegate_tasks", assign.clone()).await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "world_clock").is_none());
    say(writer, "未授权").await;

    configure(true);
    call(studio.next().await.0, "delegate_tasks", assign.clone()).await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "world_clock").is_some());
    for name in ["delegate_tasks", "write", "desktop_open", "device_node"] {
        assert!(tool(&req, name).is_none());
    }
    call(writer, "world_clock", json!({})).await;
    studio
        .decide(&room, "作者 (@writer) · world_clock", true, false)
        .await;
    let (writer, req) = studio.next().await;
    assert!(
        req["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains('年')
    );
    say(writer, "已核实").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["tools"], json!(["world_clock"]));
    configure(false);
    call(lead, "delegate_tasks", assign.clone()).await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "world_clock").is_none());
    say(writer, "已关闭").await;
    say(studio.next().await.0, "完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[1].tools, ["world_clock"]);
    assert!(turn.trace.iter().any(|e|matches!(e,RunEvent::Tool {branch:Some(1), state:ToolState::Completed,name,..} if name=="world_clock")));

    configure(true);
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            Plan {
                text: "只做计划".into(),
                ..Default::default()
            },
            Origin::Chat(PermissionMode::Plan),
        )
        .unwrap();
    call(studio.next().await.0, "delegate_tasks", assign).await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "world_clock").is_none());
    say(writer, "只读分析").await;
    say(studio.next().await.0, "完成计划").await;
    assert!(studio.finish(room.as_str().unwrap()).await.error.is_empty());
}

#[tokio::test]
async fn external_grants_are_scoped_by_model_scene_and_invitation_type() {
    let studio = Studio::new().await;
    let directory = {
        let mut s = studio.host.lock().unwrap();
        let data = &mut s.saved.data;
        data.desk_mut("a", "m").connections.delegated_tools = true;
        data.desk_mut("a", "p").connections.agent_writes = AgentWriteScope::Off;
        data.desk_mut("b", "p").connections.delegated_tools = true;
        Delegation::bind(
            &studio.host,
            &data.agents[0],
            data,
            &Origin::Chat(PermissionMode::Auto),
            &Plan::default(),
        )
        .unwrap()
    };
    for peer in directory
        .resolve(&["writer", "reviewer"])
        .unwrap()
        .into_iter()
        .flatten()
    {
        assert!(directory.activate(&peer).unwrap().execution.is_none());
    }
    let mut s = studio.host.lock().unwrap();
    s.saved.data.desk_mut("a", "p").connections.delegated_tools = true;
    let plan = Plan {
        text: "核对".into(),
        peers: vec!["a:p".into()],
        ..Default::default()
    };
    let leader = s.bound("main", "m").unwrap();
    for origin in [
        Origin::Manual("m".into()),
        Origin::Scheduled("m".into(), "job".into()),
    ] {
        assert!(
            s.peers(leader, &plan, &origin).unwrap()[0]
                .execution
                .is_none()
        );
    }
}
