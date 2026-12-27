use super::*;

#[tokio::test]
async fn stopping_a_mentioned_peer_blocks_reinvites_until_the_next_user_turn() {
    let studio = Studio::new().await;
    let room = studio.send("@作者 编个故事");
    let story = |agent: &str| json!({"tasks":[{"agent":agent,"task":"编个故事"}]});
    call(studio.next().await.0, "delegate_tasks", story("@作者")).await;
    let (_pending, req) = studio.next().await;
    assert_eq!(req["model"], "peer");
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    assert!(
        !tool(&req, "delegate_tasks").unwrap()["description"]
            .as_str()
            .unwrap()
            .contains("writer")
    );
    // Even if the provider ignores the stop and switches to the English name,
    // the next request must go back to the leader, never to the writer.
    call(lead, "delegate_tasks", story("writer")).await;
    let (lead, retry) = studio.next().await;
    assert_eq!(retry["model"], "lead");
    assert_eq!(last(&retry)["results"][0]["tools"], json!([]));
    for result in [last(&req), last(&retry)] {
        assert_eq!(result["isError"], false);
        assert_eq!(result["results"][0]["status"], "interrupted");
        assert!(
            result["results"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("用户")
        );
    }
    call(lead, "list_agents", json!({})).await;
    let (lead, list) = studio.next().await;
    assert_eq!(
        last(&list)["agents"],
        json!([{"agent":"reviewer","name":"复核员"}])
    );
    say(lead, "已停止作者的协作").await;
    let turn = studio.finish(&room).await;
    assert!(turn.error.is_empty());
    assert_eq!(turn.consulted.len(), 1);
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    let attempts = turn
        .trace
        .iter()
        .filter_map(|event| match event {
            RunEvent::Tool { name, state, .. } if name == "delegate_tasks" => Some(*state),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(attempts, [ToolState::Interrupted, ToolState::Skipped]);

    studio
        .host
        .dispatch(Request::Send {
            room: room.clone(),
            agent: "main".into(),
            mode: PermissionMode::Manual,
            text: "@作者 重新写一个故事".into(),
        })
        .await
        .unwrap();
    call(studio.next().await.0, "delegate_tasks", story("writer")).await;
    let (writer, req) = studio.next().await;
    assert_eq!(req["model"], "peer");
    say(writer, "新故事").await;
    say(studio.next().await.0, "已完成").await;
    assert_eq!(
        studio.finish(&room).await.consulted[0].status,
        BranchStatus::Completed
    );
}

#[tokio::test]
async fn stopping_a_branch_preserves_the_other_reply_and_returns_partial_results() {
    let studio = Studio::new().await;
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    let mut first = studio.next().await;
    let mut second = studio.next().await;
    if last(&first.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut first, &mut second);
    }
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    say(second.0, "已检查").await;
    let (lead, req) = studio.next().await;
    let results = last(&req);
    assert_eq!(results["isError"], false);
    assert_eq!(results["results"][0]["status"], "interrupted");
    assert_eq!(results["results"][1]["reply"], "已检查");
    call(lead, "delegate_tasks", pair()).await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["previous"]["reply"], "已检查");
    say(reviewer, "复查完成").await;
    let (lead, req) = studio.next().await;
    assert_eq!(req["model"], "lead");
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    assert_eq!(last(&req)["results"][1]["reply"], "复查完成");
    say(lead, "作者已停止，复核完成").await;
    let turn = studio.finish(&room).await;
    assert!(!turn.retry_team);
    assert_eq!(turn.consulted.len(), 3);
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
    assert_eq!(turn.consulted[2].peer, "b:p");
}

#[tokio::test]
async fn a_failed_peer_can_still_be_retried() {
    let studio = Studio::new().await;
    let room = studio.start();
    let task = json!({"tasks":[{"agent":"writer","task":"撰写方案"}]});
    call(studio.next().await.0, "delegate_tasks", task.clone()).await;
    say(studio.next().await.0, "").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["isError"], true);
    assert_eq!(last(&req)["results"][0]["status"], "failed");
    call(lead, "delegate_tasks", task).await;
    let (writer, req) = studio.next().await;
    assert_eq!(req["model"], "peer");
    say(writer, "方案").await;
    say(studio.next().await.0, "已完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].status, BranchStatus::Failed);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
}

#[tokio::test]
async fn manual_team_only_offers_stop_for_cancellable_branches() {
    for execute_peers in [true, false] {
        let studio = Studio::new().await;
        let room = studio
            .host
            .start(
                "main".into(),
                String::new(),
                Plan {
                    text: "请协作撰写".into(),
                    peers: vec!["a:p".into()],
                    execute_peers,
                    ..Default::default()
                },
                Origin::Manual("m".into()),
            )
            .unwrap();
        let room = room.as_str().unwrap();
        say(studio.next().await.0, r#"["撰写方案"]"#).await;
        let (writer, _) = studio.next().await;
        let live = studio.host.lock().unwrap().running[room].progress();
        assert_eq!(live.consulted[0].status, BranchStatus::Running);
        assert_eq!(live.consulted[0].stoppable, !execute_peers);
        say(writer, "方案").await;
        say(studio.next().await.0, "已汇总").await;
        let turn = studio.finish(room).await;
        assert!(!turn.consulted[0].stoppable);
    }
}

#[tokio::test]
async fn approved_writes_remain_visible_when_a_peer_fails_or_is_stopped() {
    for stop in [false, true] {
        let studio = Studio::new().await;
        let room = studio.start();
        let task = json!({"tasks":[{"agent":"writer","task":"撰写方案"}]});
        call(studio.next().await.0, "delegate_tasks", task).await;
        let write = |path| json!({"path":path,"content":"私有文件内容"});
        call(studio.next().await.0, "write", write("workspace/first.md")).await;
        studio
            .decide(&room, "作者 (@writer) · 文件操作 · write", true, true)
            .await;
        let (writer, req) = studio.next().await;
        assert_eq!(last(&req)["saved"], true);
        call(writer, "write", write("workspace/second.md")).await;
        let (writer, req) = studio.next().await;
        assert_eq!(last(&req)["saved"], true);
        let live = studio.host.lock().unwrap().running[&room].progress();
        assert!(live.consulted[0].stoppable);
        assert_eq!(live.consulted[0].tools, ["write", "write"]);
        if stop {
            studio
                .host
                .dispatch(Request::StopBranch {
                    room: room.clone(),
                    peer: "a:p".into(),
                })
                .await
                .unwrap();
        } else {
            say(writer, "").await;
        }
        let (lead, request) = studio.next().await;
        let result = &last(&request)["results"][0];
        assert_eq!(result["tools"], json!(["write", "write"]));
        assert_eq!(
            result["status"],
            if stop { "interrupted" } else { "failed" }
        );
        say(lead, "已结束").await;
        let turn = studio.finish(&room).await;
        assert!(!turn.consulted[0].stoppable);
        assert_eq!(
            turn.consulted[0].status,
            if stop {
                BranchStatus::Interrupted
            } else {
                BranchStatus::Failed
            }
        );
        assert_eq!(turn.consulted[0].tools, ["write", "write"]);
        assert_eq!(turn.tools, ["delegate_tasks"]);
        let summary = studio.host.lock().unwrap().saved.learning["main"].summary();
        assert_eq!(summary.entries[0].tool_errors, 1);
        assert_eq!(summary.entries[0].denied, 0);
        for record in [&live, &turn] {
            assert!(record.trace.iter().any(|e| matches!(
                e,
                RunEvent::Approval {
                    branch: Some(0),
                    allowed: true,
                    remember: true,
                    ..
                }
            )));
            let completed = record
                .trace
                .iter()
                .filter_map(|e| match e {
                    RunEvent::Tool {
                        branch: Some(0),
                        name,
                        state: ToolState::Completed,
                        reused_approval,
                        ..
                    } if name == "write" => Some(*reused_approval),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(completed, [false, true]);
            let trace = serde_json::to_string(&record.trace).unwrap();
            assert!(!trace.contains("私有文件内容") && !trace.contains("second.md"));
        }
    }
}

#[tokio::test]
async fn parallel_manual_requests_queue_and_cancelling_a_peer_invalidates_its_prompt() {
    let studio = Studio::new().await;
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Standard;
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    let mut writer = studio.next().await;
    let mut reviewer = studio.next().await;
    if last(&writer.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut writer, &mut reviewer);
    }
    let args = json!({"path":"workspace/same.txt","content":"ok"});
    call(writer.0, "write", args.clone()).await;
    let old = studio.prompt(&room).await;
    assert!(old.name.contains("@writer"));
    call(reviewer.0, "write", args).await;
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while studio.prompt(&room).await.id == old.id {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        studio
            .host
            .dispatch(Request::DecideMcp {
                room: room.clone(),
                id: old.id,
                allow: true,
                remember: true
            })
            .await
            .is_err()
    );
    studio
        .decide(&room, "复核员 (@reviewer) · 文件操作 · write", true, true)
        .await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(reviewer, "已完成").await;
    say(studio.next().await.0, "部分完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            branch: Some(0),
            state: ToolState::Cancelled,
            ..
        }
    )));
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            branch: Some(1),
            state: ToolState::Completed,
            ..
        }
    )));
    assert!(
        !studio
            .host
            .root
            .join("agents/writer/workspace/same.txt")
            .exists()
    );
}
