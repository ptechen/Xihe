use super::*;

#[tokio::test]
async fn chat_lists_its_own_older_tasks_and_pages_the_notified_answer() {
    let (dir, _) = validation::fixture(vec![]).await;
    let ws = Workspace::open(dir.path().into()).unwrap();
    let model = Uuid::new_v4().to_string();
    let c = Channel::new(
        "main".into(),
        model.clone(),
        "feishu_app".into(),
        "cli_mock:mock-credentials".into(),
        "oc_a:ou_b".into(),
    )
    .unwrap();
    {
        let mut s = ws.lock().unwrap();
        s.saved.data.models[0].id = model.clone();
        s.saved.data.agents[0].model = model.clone();
        s.channels.insert(c.id.clone(), c.clone());
    }
    ws.allow_route(
        RemoteGrant {
            route: c.id.clone(),
            agent: "main".into(),
            model: model.clone(),
            profile: String::new(),
        },
        true,
        false,
    )
    .unwrap();
    let token: String = ws
        .mail()
        .unwrap()
        .grant_token(xihe_sqlite::params![&c.id], |r| r.get(0))
        .unwrap();
    ws.board(&model, BoardAction::List).unwrap();
    ws.lock().unwrap().boards.clear();
    let db =
        xihe_sqlite::Store::open(ws.board_root().unwrap().join(format!("{model}.sqlite"))).unwrap();
    let key = format!("{:032x}", 0);
    let detail = json!({"artifact":" \n", "answer":"答".repeat(1400) + "结尾"});
    // The same topic may also contain a stale origin from a different grant.
    for index in 0..=51 {
        let id = format!("{index:032x}");
        let topic = if index == 0 || index == 51 {
            "first"
        } else {
            "second"
        };
        let grant = if index == 51 { "stale" } else { &token };
        db.seed_task(params![id, format!("remote/{grant}"), detail.to_string()])
            .unwrap();
        ws.mail()
            .unwrap()
            .seed_origin(params![id, c.id, topic])
            .unwrap();
    }
    drop(db);
    ws.receive(&c, "list", "/jobs", "first").unwrap();
    assert_eq!(
        ws.remote_command(&c.id, "list", "/jobs").unwrap(),
        format!("accepted v3 /status {key}")
    );
    let status = format!("/status {key}");
    ws.receive(&c, "status", &status, "first").unwrap();
    assert!(
        ws.remote_command(&c.id, "status", &status)
            .unwrap()
            .ends_with("结尾")
    );
    let page = format!("/result {key} 2");
    ws.receive(&c, "page", &page, "first").unwrap();
    assert_eq!(
        ws.remote_command(&c.id, "page", &page).unwrap(),
        "Xihe · 2/2\n结尾"
    );
    ws.receive(&c, "foreign", &page, "second").unwrap();
    assert!(ws.remote_command(&c.id, "foreign", &page).is_err());
}

#[test]
fn task_keeps_attachment_whitespace_and_final_newlines() {
    let source = "  一行 \t\r\n\r\n  二行\t  \n";
    let request = parse(&format!("/task 核对 \r\n{source}"), "event").unwrap();
    assert_eq!(request.question, "核对");
    assert_eq!(request.source.as_bytes(), source.as_bytes());
    let limit = "x".repeat(65536);
    assert!(parse(&format!("/task 核对\n{limit}"), "event").is_ok());
    assert!(parse(&format!("/task 核对\n{limit}\n"), "event").is_err());
}

#[test]
fn remote_approval_shows_the_target_and_actions_before_the_commands() {
    let row = BoardRow {
        id: "abc".into(),
        revision: 3,
        state: "approval".into(),
        detail: json!({
            "tool":"read_page","arguments":{"value":"hello"},
            "network":{"url":"https://example.org/form","actions":[
                {"op":"fill","selector":"#name"},
                {"op":"click","selector":"#submit"},
                {"op":"read","selector":"#result"}
            ]}
        }),
        ..Default::default()
    };
    let body = Notice::try_from(json!(row)).unwrap().body;
    let (summary, _) = body.split_once("/approve abc 3").unwrap();
    assert!(summary.contains("https://example.org/form"));
    assert!(summary.contains("1. fill \"#name\"\n2. click \"#submit\"\n3. read \"#result\""));
    assert!(summary.contains("hello"));
}
