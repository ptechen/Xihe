use super::*;

async fn assign(conn: TcpStream, agent: &str, task: &str) {
    call(
        conn,
        "delegate_tasks",
        json!({"tasks":[{"agent":agent,"task":task}]}),
    )
    .await;
}

#[tokio::test]
async fn preselected_and_nested_tasks_share_one_turn_limit_and_reject_whole_batches() {
    let studio = Studio::new().await;
    let peers = studio.add_peers(32);
    let mut plan = Plan {
        text: "分工核对".into(),
        peers: vec!["a:p".into()],
        ..Default::default()
    };
    plan.peers
        .extend(peers.iter().map(|a| format!("{}:p", a.id)));
    let error = studio
        .host
        .start(
            "main".into(),
            String::new(),
            plan.clone(),
            Origin::Manual("m".into()),
        )
        .unwrap_err();
    assert!(error.contains("最多分派 32"), "{error}");
    assert!(studio.host.lock().unwrap().saved.data.rooms.is_empty());
    plan.peers.truncate(1);
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            plan,
            Origin::Manual("m".into()),
        )
        .unwrap();
    let room = room.as_str().unwrap();
    say(studio.next().await.0, r#"["撰写"]"#).await;
    let mut tasks = peers
        .iter()
        .map(|a| json!({"agent":a.english_name,"task":"检查"}))
        .collect::<Vec<_>>();
    call(
        studio.next().await.0,
        "delegate_tasks",
        json!({"tasks":tasks}),
    )
    .await;
    let (writer, req) = studio.next().await;
    assert!(
        last(&req)["error"]
            .as_str()
            .unwrap()
            .contains("最多分派 32")
    );
    assert_eq!(
        studio.host.lock().unwrap().running[room]
            .progress()
            .consulted
            .len(),
        1
    );
    tasks.pop();
    call(writer, "delegate_tasks", json!({"tasks":tasks})).await;
    for _ in &tasks {
        say(studio.next().await.0, "无误").await;
    }
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["results"].as_array().unwrap().len(), 31);
    assign(writer, "reviewer", "再次核对").await;
    let (writer, req) = studio.next().await;
    assert!(
        last(&req)["error"]
            .as_str()
            .unwrap()
            .contains("最多分派 32")
    );
    say(writer, "已核实").await;
    say(studio.next().await.0, "已完成").await;
    let turn = studio.finish(room).await;
    assert_eq!(turn.consulted.len(), 32);
    assert!(
        turn.consulted[1..]
            .iter()
            .all(|branch| branch.parent == Some(0))
    );
}

#[tokio::test]
async fn queued_peers_and_descendants_share_slots_while_a_parent_waits() {
    let studio = Studio::new().await;
    let peers = studio.add_peers(12);
    let room = studio.start();
    let mut tasks = vec![json!({"agent":"writer","task":"撰写"})];
    tasks.extend(
        peers
            .iter()
            .map(|a| json!({"agent":a.english_name,"task":"检查"})),
    );
    call(
        studio.next().await.0,
        "delegate_tasks",
        json!({"tasks":tasks}),
    )
    .await;
    let mut writer = None;
    let mut held = Vec::new();
    for _ in 0..12 {
        let (peer, req) = studio.next().await;
        if last(&req)["assignment"] == "撰写" {
            writer = Some(peer);
        } else {
            held.push(peer);
        }
    }
    assert!(
        timeout(Duration::from_millis(100), studio.service.accept())
            .await
            .is_err()
    );
    // The queued sibling gets the slot released by the waiting writer.
    assign(writer.unwrap(), "reviewer", "核实").await;
    let (queued, req) = studio.next().await;
    assert_eq!(last(&req)["assignment"], "检查");
    assert!(
        timeout(Duration::from_millis(100), studio.service.accept())
            .await
            .is_err()
    );
    say(queued, "检查通过").await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["assignment"], "核实");
    say(reviewer, "已核实").await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "已核实");
    say(writer, "已完成").await;
    for peer in held {
        say(peer, "检查通过").await;
    }
    say(studio.next().await.0, "汇总完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted.len(), 14);
    assert!(
        turn.consulted
            .iter()
            .all(|branch| branch.status == BranchStatus::Completed)
    );
}

#[tokio::test]
async fn stopping_a_nested_branch_is_local_and_blocks_reinvites_from_the_root() {
    let studio = Studio::new().await;
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Standard;
    studio.add_peers(1);
    let room = studio.start();
    assign(studio.next().await.0, "writer", "撰写").await;
    assign(studio.next().await.0, "reviewer", "核对").await;
    let (reviewer, req) = studio.next().await;
    assert!(tool(&req, "delegate_tasks").is_some());
    assign(reviewer, "main", "拒绝跨层循环").await;
    let (reviewer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    assign(reviewer, "peer1", "检查附件").await;
    let (_pending, _) = studio.next().await;
    let live = studio.host.lock().unwrap().running[&room].progress();
    let leaf = &live.consulted[2];
    assert!(leaf.stoppable);
    assert_eq!(leaf.parent, Some(1));
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: leaf.stop_key(),
        })
        .await
        .unwrap();
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    say(reviewer, "仅检查正文").await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "仅检查正文");
    say(writer, "缺少附件").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "缺少附件");
    assign(lead, "peer1", "再试").await;
    let (lead, req) = studio.next().await;
    assert_eq!(req["model"], "lead");
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    say(lead, "已停止检查附件").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted.len(), 3);
    assert_eq!(turn.consulted[0].status, BranchStatus::Completed);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
    assert_eq!(turn.consulted[2].status, BranchStatus::Interrupted);
}

#[tokio::test]
async fn nested_results_and_follow_ups_stay_with_their_caller() {
    let studio = Studio::new().await;
    let room = studio.start();
    assign(studio.next().await.0, "writer", "私有草稿").await;
    let (writer, _) = studio.next().await;
    call(writer, "list_agents", json!({})).await;
    let (mut writer, req) = studio.next().await;
    assert_eq!(
        last(&req)["agents"],
        json!([{"agent":"reviewer","name":"复核员"}])
    );
    for ancestor in ["@主助手", "writer"] {
        assign(writer, ancestor, "循环").await;
        let (next, req) = studio.next().await;
        assert!(last(&req)["error"].is_string());
        writer = next;
    }
    assign(writer, "reviewer", "检查日期").await;
    let (reviewer, req) = studio.next().await;
    assert!(req["tools"].is_null());
    assert_eq!(last(&req), json!({"assignment":"检查日期"}));
    for hidden in ["私有草稿", "私有原文", "作者专属规则"] {
        assert!(!req.to_string().contains(hidden));
    }
    say(reviewer, "内部依据").await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "内部依据");
    assign(writer, "reviewer", "再核实").await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["previous"]["reply"], "内部依据");
    say(reviewer, "正确").await;
    say(studio.next().await.0, "周五交付").await;
    let (lead, req) = studio.next().await;
    let output = last(&req);
    assert_eq!(output["results"].as_array().unwrap().len(), 1);
    assert_eq!(output["results"][0]["reply"], "周五交付");
    assert_eq!(output["isError"], false);
    assert!(!req.to_string().contains("内部依据"));
    assign(lead, "reviewer", "独立核对").await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req), json!({"assignment":"独立核对"}));
    say(reviewer, "确认").await;
    say(studio.next().await.0, "完成").await;
    let turn = studio.finish(&room).await;
    assert!(turn.error.is_empty());
    assert_eq!(
        turn.consulted.iter().map(|b| b.parent).collect::<Vec<_>>(),
        [None, Some(0), Some(0), None]
    );
    assert_eq!(turn.consulted[0].tools.len(), 5);
    assert_eq!(turn.tools, ["delegate_tasks", "delegate_tasks"]);
}

#[tokio::test]
async fn delegation_is_independent_of_file_access_and_checks_the_entire_chain() {
    let studio = Studio::new().await;
    let set_scope = |id, model, scope| {
        let mut state = studio.host.lock().unwrap();
        let connections = &mut state.saved.data.desk_mut(id, model).connections;
        connections.agent_writes = AgentWriteScope::Off;
        connections.delegation = scope;
    };
    set_scope("a", "p", DelegationScope::Off);
    let room = studio.start();
    assign(studio.next().await.0, "writer", "写作").await;
    let (writer, req) = studio.next().await;
    assert!(req["tools"].is_null());
    say(writer, "独立完成").await;
    set_scope("a", "p", DelegationScope::Automatic);
    assign(studio.next().await.0, "writer", "再核实").await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "delegate_tasks").is_some());
    assert!(tool(&req, "write").is_none());
    set_scope("main", "m", DelegationScope::Off);
    assign(writer, "reviewer", "已撤销").await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["error"], "协作权限已变化，请重新发起任务");
    say(writer, "无法邀请").await;
    say(studio.next().await.0, "收到").await;
    assert_eq!(studio.finish(&room).await.consulted.len(), 2);
}

#[tokio::test]
async fn parallel_parents_can_invite_and_stop_the_same_peer_independently() {
    let studio = Studio::new().await;
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Standard;
    studio.add_peers(1);
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    let mut writer = studio.next().await;
    let mut reviewer = studio.next().await;
    if last(&writer.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut writer, &mut reviewer);
    }
    assign(writer.0, "peer1", "检查草稿").await;
    let (_draft, _) = studio.next().await;
    assign(reviewer.0, "peer1", "核对引文").await;
    let (citations, req) = studio.next().await;
    assert_eq!(last(&req), json!({"assignment":"核对引文"}));
    let live = studio.host.lock().unwrap().running[&room].progress();
    let [_, _, a, b] = live.consulted.as_slice() else {
        panic!("expected two nested branches")
    };
    assert_eq!(a.peer, b.peer);
    assert_ne!(a.stop_key(), b.stop_key());
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: a.stop_key(),
        })
        .await
        .unwrap();
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    say(writer, "已停止检查草稿").await;
    say(citations, "引文无误").await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "引文无误");
    assert!(!req.to_string().contains("检查草稿"));
    say(reviewer, "复核完成").await;
    let (lead, req) = studio.next().await;
    let result = last(&req);
    assert_eq!(result["results"][0]["reply"], "已停止检查草稿");
    assert_eq!(result["results"][1]["reply"], "复核完成");
    assert_eq!(result["results"].as_array().unwrap().len(), 2);
    say(lead, "已汇总").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[2].status, BranchStatus::Interrupted);
    assert_eq!(turn.consulted[3].status, BranchStatus::Completed);
}

#[tokio::test]
async fn stopping_a_parent_cancels_its_nested_approval_and_preserves_siblings() {
    let studio = Studio::new().await;
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Standard;
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    let mut writer = studio.next().await;
    let mut sibling = studio.next().await;
    if last(&writer.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut writer, &mut sibling);
    }
    assign(writer.0, "reviewer", "保存检查结果").await;
    call(
        studio.next().await.0,
        "write",
        json!({"path":"workspace/result.md","content":"待确认"}),
    )
    .await;
    let prompt = studio.prompt(&room).await;
    assert!(prompt.name.contains("@reviewer"));
    let live = studio.host.lock().unwrap().running[&room].progress();
    assert!(live.consulted.iter().all(|b| b.stoppable));
    assert_eq!(live.consulted[2].parent, Some(0));
    assert_ne!(live.consulted[1].stop_key(), live.consulted[2].stop_key());
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    say(sibling.0, "独立完成").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    assert_eq!(last(&req)["results"][1]["reply"], "独立完成");
    assert!(
        studio.host.lock().unwrap().running[&room]
            .progress()
            .approval
            .is_none()
    );
    say(lead, "部分完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[2].status, BranchStatus::Interrupted);
    assert_eq!(turn.consulted[2].tools, ["write"]);
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            branch: Some(2),
            state: ToolState::Cancelled,
            ..
        }
    )));
    assert!(
        !studio
            .host
            .root
            .join("agents/reviewer/workspace/result.md")
            .exists()
    );
}

#[tokio::test]
async fn manual_team_members_can_delegate_without_adding_descendants_to_synthesis() {
    let studio = Studio::new().await;
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            Plan {
                text: "撰写".into(),
                peers: vec!["a:p".into()],
                ..Default::default()
            },
            Origin::Manual("m".into()),
        )
        .unwrap();
    say(studio.next().await.0, r#"["起草"]"#).await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "delegate_tasks").is_some());
    assign(writer, "reviewer", "检查").await;
    say(studio.next().await.0, "内部意见").await;
    say(studio.next().await.0, "成稿").await;
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "delegate_tasks").is_none());
    assert!(req.to_string().contains("成稿"));
    assert!(!req.to_string().contains("内部意见"));
    say(lead, "已完成").await;
    let turn = studio.finish(room.as_str().unwrap()).await;
    assert_eq!(turn.consulted.len(), 2);
    assert!(!turn.retry_team);
}
