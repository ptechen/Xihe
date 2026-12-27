use super::*;

#[tokio::test]
async fn drafts_require_approval_survive_restart_and_rollback() {
    let (dir,server) = fixture(vec![
        "答复",
        r#"{"note":{"title":"环境","body":"蓝色预发布"},"skill":{"title":"检查","body":"核对版本"}}"#,
        "已核对",
        r#"{"skill":{"title":"检查","body":"先核对环境再核对版本"}}"#,
        "其他助手",
        "暂停学习",
    ]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Learn { enabled: true }))
        .await
        .unwrap();
    let room = send_and_wait(&host, "main", "发布前要做什么").await;
    host.dispatch(review(room, Review::Helpful)).await.unwrap();
    let state: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let entries = &state.data.desks[0].entries;
    assert_eq!(entries.len(), 2, "{state:?}");
    assert!(entries.iter().all(|e| !e.active && e.body.is_empty()));
    assert!(
        state.data.desks[0]
            .recall("/检查 环境", &mut Turn::default())
            .is_empty()
    );
    for item in entries {
        host.dispatch(desk(DeskAction::Update {
            id: item.id.clone(),
            action: Change::Publish,
        }))
        .await
        .unwrap();
    }
    drop(host);
    let host = open(&dir);
    let room = send_and_wait(&host, "main", "/检查 环境").await;
    let result = host
        .dispatch(review(room, Review::Unhelpful))
        .await
        .unwrap();
    let skill = entries.iter().find(|e| e.skill).unwrap();
    let find = |s: Value| {
        s["data"]["desks"][0]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["skill"] == true)
            .unwrap()
            .clone()
    };
    let item = find(result);
    assert_eq!(item["misses"], 1);
    assert_eq!(item["body"], "核对版本");
    assert_eq!(item["pending"], "先核对环境再核对版本");
    let update = |action| {
        desk(DeskAction::Update {
            id: skill.id.clone(),
            action,
        })
    };
    assert_eq!(
        find(host.dispatch(update(Change::Publish)).await.unwrap())["body"],
        item["pending"]
    );
    assert_eq!(
        find(host.dispatch(update(Change::Rollback)).await.unwrap())["body"],
        "核对版本"
    );
    send_and_wait(&host, "peer", "/检查 环境").await;
    host.dispatch(Request::Learning {
        agent: "main".into(),
        action: LearningAction::Pause,
    })
    .await
    .unwrap();
    let paused = host
        .dispatch(Request::Send {
            mode: Default::default(),
            agent: "main".into(),
            room: String::new(),
            text: "/检查 环境".into(),
        })
        .await
        .unwrap_err();
    assert!(paused.contains("未启用"));
    send_and_wait(&host, "main", "检查 环境").await;
    let calls = server.await.unwrap();
    assert!(calls[2].to_string().contains("蓝色预发布"));
    assert!(calls[2].to_string().contains("核对版本"));
    assert!(calls[3].to_string().contains("核对版本"));
    for req in &calls[4..] {
        assert!(!req.to_string().contains("蓝色预发布") && !req.to_string().contains("核对版本"));
    }
}

#[test]
fn negative_feedback_only_retires_the_recalled_revision() {
    let mut desk = Desk::default();
    desk.apply(DeskAction::Write {
        id: String::new(),
        title: "验收".into(),
        body: "保留证据".into(),
        allowed: vec![],
        skill: true,
        pinned: false,
    })
    .unwrap();
    let mut old = Turn::default();
    desk.recall("/验收", &mut old);
    desk.record(&old, Review::Unhelpful);
    assert!(desk.entries[0].active);
    desk.record(&old, Review::VerifyResult);
    assert!(!desk.entries[0].active);
    desk.apply(DeskAction::Write {
        id: desk.entries[0].id.clone(),
        title: "验收".into(),
        body: "核查并保留证据".into(),
        allowed: vec![],
        skill: true,
        pinned: false,
    })
    .unwrap();
    desk.record(&old, Review::Unhelpful);
    assert!(desk.entries[0].active);
    assert_eq!(desk.entries[0].misses, 0);
}

#[tokio::test]
async fn paired_evaluation_excludes_labels_and_does_not_train() {
    let (dir, server) = fixture(vec!["错", "正确"]).await;
    let host = open(&dir);
    host.dispatch(desk(DeskAction::Write {
        id: String::new(),
        title: "颜色".into(),
        body: "代号指引".into(),
        pinned: true,
        allowed: vec![],
        skill: false,
    }))
    .await
    .unwrap();
    let before = host.snapshot().unwrap();
    let result = host
        .dispatch(Request::Evaluate {
            agent: "main".into(),
            model: "m".into(),
            items: vec![Case {
                rule: "exact".into(),
                question: "代号".into(),
                answer: "正确".into(),
            }],
        })
        .await
        .unwrap();
    assert_eq!(result[0]["baseline"], false);
    assert_eq!(result[0]["guided"], true);
    let requests = server.await.unwrap();
    assert!(!requests[0].to_string().contains("代号指引"));
    assert!(requests[1].to_string().contains("代号指引"));
    assert!(!json!(requests).to_string().contains("正确"));
    assert_eq!(host.snapshot().unwrap(), before);
}
