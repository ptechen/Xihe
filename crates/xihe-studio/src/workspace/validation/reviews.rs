use super::*;

#[tokio::test]
async fn only_passed_reviews_leave_a_delivery_to_send_or_recover() {
    let (dir, server) = fixture(vec![
        r#"["收集"]"#,
        "资料",
        "证据不足",
        r#"["收集"]"#,
        "资料",
        "PASS\n已核实",
        "汇总完成",
    ])
    .await;
    let host = open(&dir);
    let channel = Channel::new(
        "main".into(),
        "m".into(),
        "webhook".into(),
        "https://receiver.invalid/results".into(),
        String::new(),
    )
    .unwrap();
    host.lock()
        .unwrap()
        .channels
        .insert(channel.id.clone(), channel);
    let saved = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "复核乙".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let reviewer = format!("{}:m", saved["data"]["agents"][2]["id"].as_str().unwrap());
    for passed in [false, true] {
        let room = host
            .dispatch(Request::RunTask {
                agent: "main".into(),
                model: "m".into(),
                plan: Plan {
                    text: "核对后投递".into(),
                    peers: vec!["peer:m".into(), reviewer.clone()],
                    review_last: true,
                    deliver: true,
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        let room = room.as_str().unwrap();
        let turn = wait_for_room(&host, room).await;
        assert_eq!(turn.error.is_empty(), passed);
        let deliveries = host.mail_snapshot().unwrap().1;
        if passed {
            assert_eq!(deliveries.len(), 1);
            assert_eq!(deliveries[0].task, room);
            assert_eq!(deliveries[0].status, "queued");
        } else {
            assert_eq!(turn.consulted.last().unwrap().status, BranchStatus::Failed);
            assert!(deliveries.is_empty());
        }
    }
    assert_eq!(server.await.unwrap().len(), 7);
    drop(host);
    let deliveries = open(&dir).mail_snapshot().unwrap().1;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].status, "queued");
}

#[tokio::test]
async fn required_review_receives_evidence_and_blocks_until_passed() {
    let (dir, server) = fixture(vec![
        r#"["搜集全部材料"]"#,
        "branch-one-data",
        "证据不足",
        "PASS\n依据完整",
        "汇总完成",
    ])
    .await;
    let host = open(&dir);
    let saved = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "复核乙".into(),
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
                review_last: true,
                ..Default::default()
            },
        })
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let first = wait_for_room(&host, &room).await;
    assert!(first.review_last && first.retry_team && first.answer.is_empty());
    assert_eq!(first.consulted[1].status, BranchStatus::Failed);
    drop(host);
    let host = open(&dir);
    host.dispatch(Request::RetryTeam {
        room: room.clone(),
        index: 0,
    })
    .await
    .unwrap();
    let last = wait_for_room(&host, &room).await;
    assert_eq!(last.answer, "汇总完成");
    let requests = server.await.unwrap();
    let planning: Value =
        serde_json::from_str(requests[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(planning["agents"], json!(["复核员"]));
    assert!(requests[1].to_string().contains("搜集全部材料"));
    assert!(requests[2].to_string().contains("branch-one-data"));
    assert!(requests[3].to_string().contains("branch-one-data"));
    assert!(requests[4].to_string().contains("依据完整"));
}
