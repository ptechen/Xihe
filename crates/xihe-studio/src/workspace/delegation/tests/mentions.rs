use super::*;

#[tokio::test]
async fn nine_mentions_run_in_parallel_and_allow_follow_up_in_the_same_turn() {
    let studio = Studio::new().await;
    let peers = studio.add_peers(9);
    let mentions = peers
        .iter()
        .map(|a| format!("@{}", a.name))
        .collect::<Vec<_>>();
    let room = studio.send(&mentions.join(" "));
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_none());
    let delegate = tool(&req, "delegate_tasks").unwrap();
    let schema = &delegate["parameters"]["properties"]["tasks"];
    assert_eq!(schema["minItems"], 1);
    assert_eq!(schema["maxItems"], 32);
    let tasks = peers
        .iter()
        .map(|a| json!({"agent":a.english_name,"task":a.name}))
        .collect::<Vec<_>>();
    call(lead, "delegate_tasks", json!({"tasks":tasks})).await;

    // Hold every response until the whole batch has reached the provider.
    let mut pending = Vec::new();
    for _ in &peers {
        let (conn, req) = studio.next().await;
        assert_eq!(req["model"], "peer");
        pending.push((conn, last(&req)));
    }
    for (conn, input) in pending {
        say(conn, input["assignment"].as_str().unwrap()).await;
    }
    let (lead, req) = studio.next().await;
    let result = last(&req);
    assert_eq!(result["results"].as_array().unwrap().len(), peers.len());
    for (i, peer) in peers.iter().enumerate() {
        assert_eq!(result["results"][i]["reply"], peer.name);
    }
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"peer9","task":"补充"}]}),
    )
    .await;
    let (peer, req) = studio.next().await;
    assert_eq!(last(&req)["previous"]["reply"], "协作者9");
    say(peer, "已补充").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "已补充");
    say(lead, "已汇总").await;
    let turn = studio.finish(&room).await;
    assert!(turn.error.is_empty());
    assert_eq!(turn.consulted.len(), 10);
}

#[tokio::test]
async fn parallel_work_and_follow_up_are_scoped_to_the_recipient() {
    let studio = Studio::new().await;
    let room = studio.start();
    let (lead, _) = studio.next().await;
    call(lead, "list_agents", json!({})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(
        last(&req),
        json!({"agents":[
        {"agent":"writer","name":"作者"},{"agent":"reviewer","name":"复核员"}
    ],"truncated":false})
    );
    call(lead, "delegate_tasks", pair()).await;
    // Neither branch can complete until both requests have reached the provider.
    let mut first = studio.next().await;
    let mut second = studio.next().await;
    if last(&first.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut first, &mut second);
    }
    for req in [&first.1, &second.1] {
        let text = req.to_string();
        assert_eq!(req["model"], "peer");
        for private in ["主助手私有规则", "私有原文"] {
            assert!(!text.contains(private), "{private}");
        }
    }
    assert_eq!(last(&first.1), json!({"assignment":"撰写方案"}));
    assert!(first.1.to_string().contains("作者专属规则"));
    assert!(tool(&first.1, "delegate_tasks").is_some());
    assert!(tool(&first.1, "list_agents").is_some());
    assert_eq!(last(&second.1), json!({"assignment":"核查约束"}));
    assert!(second.1["tools"].is_null());
    say(second.0, "复核结论").await;
    call(
        first.0,
        "write",
        json!({"path":"workspace/plan.md","content":"方案正文"}),
    )
    .await;
    studio
        .decide(&room, "作者 (@writer) · 文件操作 · write", true, false)
        .await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(writer, "初稿完成").await;
    let (lead, req) = studio.next().await;
    let results = last(&req);
    assert_eq!(results["results"][0]["reply"], "初稿完成");
    assert_eq!(results["results"][1]["reply"], "复核结论");
    assert_eq!(results["isError"], false);
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"writer","task":"补充日期"}]}),
    )
    .await;
    let (writer, req) = studio.next().await;
    assert_eq!(
        last(&req),
        json!({"assignment":"补充日期","previous":{"assignment":"撰写方案","reply":"初稿完成"}})
    );
    assert!(!req.to_string().contains("复核结论"));
    say(writer, "周五").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "周五");
    say(lead, "周五交付").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.answer, "周五交付");
    assert!(turn.error.is_empty() && turn.approval.is_none() && !turn.retry_team);
    assert_eq!(turn.consulted.len(), 3);
    assert_eq!(turn.consulted[0].tools, ["write"]);
    assert!(turn.trace.iter().any(|event| matches!(
        event,
        RunEvent::Approval {
            branch: Some(0),
            allowed: true,
            remember: false,
            ..
        }
    )));
    assert!(
        turn.consulted
            .iter()
            .all(|c| c.status == BranchStatus::Completed)
    );
    let agents = studio.host.root.join("agents");
    assert_eq!(
        fs::read_to_string(agents.join("writer/workspace/plan.md")).unwrap(),
        "方案正文"
    );
    assert!(!agents.join("main/workspace/plan.md").exists());
    assert_eq!(studio.host.lock().unwrap().saved.data.rooms.len(), 1);
}

#[test]
fn old_and_new_settings_enable_automatic_delegation_unless_disabled() {
    for value in [
        json!({}),
        json!({"delegation":"ask"}),
        json!({"delegation":"automatic"}),
    ] {
        let settings: Connections = serde_json::from_value(value).unwrap();
        assert_eq!(settings.delegation, DelegationScope::Automatic);
    }
    let disabled: Connections = serde_json::from_value(json!({"delegation":"off"})).unwrap();
    assert_eq!(disabled.delegation, DelegationScope::Off);
}

#[tokio::test]
async fn mentioned_and_model_selected_peers_run_together_without_approval() {
    let studio = Studio::new().await;
    let room = studio.send("请 @作者 写方案，再找一位同伴检查");
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_none());
    let description = tool(&req, "delegate_tasks").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(description.contains("writer"));
    assert!(!description.contains("reviewer"));
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[
            {"agent":"@<作者>", "task":"写方案"},
            {"agent":"reviewer", "task":"检查"}
        ]}),
    )
    .await;
    let first = studio.next().await;
    let second = studio.next().await;
    assert!(
        studio.host.lock().unwrap().running[&room]
            .progress()
            .approval
            .is_none()
    );
    say(first.0, "完成").await;
    say(second.0, "完成").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["isError"], false);
    assert!(tool(&req, "list_agents").is_some());
    say(lead, "已汇总").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.tools, ["delegate_tasks"]);
    assert_eq!(
        turn.trace
            .iter()
            .filter(|event| matches!(event, RunEvent::Request { .. }))
            .count(),
        2
    );
    assert_eq!(turn.consulted.len(), 2);
    assert!(
        turn.consulted
            .iter()
            .all(|c| c.status == BranchStatus::Completed)
    );
    assert!(
        !turn
            .trace
            .iter()
            .any(|e| matches!(e, RunEvent::Approval { .. }))
    );
}

#[tokio::test]
async fn explicit_mentions_use_exact_names_in_prompt_order_and_recheck_at_dispatch() {
    let studio = Studio::new().await;
    let room = studio.send("请@<复核员>、@writer，检查计划");
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_none());
    let description = tool(&req, "delegate_tasks").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(description.contains(r#"["reviewer","writer"]"#));
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Isolated;
    call(lead, "delegate_tasks", pair()).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    assert!(tool(&req, "list_agents").is_some());
    call(lead, "list_agents", json!({"query":"@作者"})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(
        last(&req)["agents"],
        json!([{"agent":"writer","name":"作者"}])
    );
    say(lead, "复核员已不可用").await;
    assert!(studio.finish(&room).await.consulted.is_empty());
}

#[tokio::test]
async fn uncertain_mentions_keep_discovery_available() {
    let studio = Studio::new().await;
    for question in [
        "抄送 test@writer",
        "请 @作者助理 写方案",
        "请 @作者 和 @不存在 写方案",
        "请 @独立 检查",
        "请 @主助手 检查",
    ] {
        let room = studio.send(question);
        let (lead, req) = studio.next().await;
        assert!(tool(&req, "list_agents").is_some(), "{question}");
        say(lead, "请核对名称").await;
        studio.finish(&room).await;
    }
    studio.host.lock().unwrap().saved.data.agents[2].name = "作者".into();
    let room = studio.send("@作者 写方案");
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_some());
    call(lead, "list_agents", json!({"query":"@作者"})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["agents"].as_array().unwrap().len(), 2);
    say(lead, "请用英文名指定同伴").await;
    assert!(studio.finish(&room).await.consulted.is_empty());
}
