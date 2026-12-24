use super::*;
use std::path::Path;

fn model(c: &mut catalog::Catalog, name: &str, secret: Option<&str>) -> String {
    c.save_model(ModelEdit {
        name: name.into(),
        base: "http://127.0.0.1:8123/v1".into(),
        secret: secret.map(String::from),
        ..Default::default()
    })
    .unwrap()
}

fn route(a: &Agent, m: &str) -> Route {
    serde_json::from_value(json!({"agent":a.id,"model":m})).unwrap()
}

#[test]
fn credentials_and_endpoints_are_not_interchangeable() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("workspace.db");
    let mut db = Store::open(&path).unwrap();
    let key = db
        .update(|c| Ok(model(c, "one", Some("test-key-sentinel"))))
        .unwrap();
    let mut serialized = db.state("").unwrap().to_string();
    assert!(!serialized.contains("test-key-sentinel"));
    assert!(db.catalog.model(&key).unwrap().provider().is_ok());
    for address in [
        "https://different.example/v1",
        "http://public.example/v1",
        "https://secret@provider.test",
        "https://x/v1?key=token",
        "file:///tmp/demo",
    ] {
        assert!(
            db.update(|c| c.save_model(ModelEdit {
                id: key.clone(),
                name: "one".into(),
                base: address.into(),
                ..Default::default()
            }))
            .is_err()
        );
    }
    drop(db);
    assert!(
        !std::fs::read(&path)
            .unwrap()
            .windows(17)
            .any(|s| s == b"test-key-sentinel")
    );
    let db = Store::open(&path).unwrap();
    assert!(db.catalog.model(&key).unwrap().provider().is_err());
    serialized = db.state("").unwrap().to_string();
    assert!(!serialized.contains("test-key-sentinel"));
    assert_eq!(db.state("").unwrap()["unlocked"], json!([]));
}

#[tokio::test]
async fn parallel_context_is_scoped_to_one_agent_model_and_room() {
    let mut db = Store::open(Path::new(":memory:")).unwrap();
    let a = model(&mut db.catalog, "a", None);
    let b = model(&mut db.catalog, "b", None);
    let alpha = db.catalog.agents[0].clone();
    let beta = db.catalog.agents[1].clone();
    let pair = || vec![route(&alpha, &a), route(&beta, &b)];
    let (room, runs) = db.prepare(String::new(), "joint".into(), pair()).unwrap();
    for r in &runs {
        let task = tokio::spawn(std::future::pending::<()>());
        db.begin(&room, r.id.clone(), task.abort_handle());
        db.append(&r.id, &format!("answer-{}", r.request.model))
            .unwrap();
    }
    assert_eq!(db.state(&room).unwrap()["active"], 2);
    assert!(db.prepare(room.clone(), "busy".into(), pair()).is_err());
    assert!(db.room_action(&room, "delete", "").is_err());
    db.finish(&runs[1].id, Some(Ok(TokenUsage::new(0, 12))))
        .unwrap();
    db.finish(&runs[0].id, Some(Ok(TokenUsage::new(0, 13))))
        .unwrap();
    let view = db.state(&room).unwrap();
    assert_eq!(view["rooms"][0]["tokens"], 25);
    let (_, next) = db.prepare(room.clone(), "second".into(), pair()).unwrap();
    for r in next {
        assert_eq!(r.request.messages.len(), 4);
        assert_eq!(
            r.request.messages[2].content,
            format!("answer-{}", r.request.model)
        );
    }
    let (_, swapped) = db
        .prepare(
            room,
            "swap".into(),
            vec![route(&alpha, &b), route(&beta, &a)],
        )
        .unwrap();
    let (_, other) = db.prepare(String::new(), "other".into(), pair()).unwrap();
    for r in swapped.into_iter().chain(other) {
        assert_eq!(r.request.messages.len(), 2);
    }
}

#[tokio::test]
async fn cancelling_one_reply_keeps_the_other_and_never_replays_on_open() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("chats.sqlite");
    let mut db = Store::open(&path).unwrap();
    let m = db.update(|c| Ok(model(c, "test", None))).unwrap();
    let routes = db.catalog.agents.iter().map(|a| route(a, &m)).collect();
    let (key, runs) = db.prepare(String::new(), "first".into(), routes).unwrap();
    let jobs: Vec<_> = runs
        .iter()
        .map(|r| {
            let job = tokio::spawn(std::future::pending::<()>());
            db.begin(&key, r.id.clone(), job.abort_handle());
            db.append(&r.id, "partial").unwrap();
            job
        })
        .collect();
    db.finish(&runs[0].id, None).unwrap();
    tokio::task::yield_now().await;
    assert!(jobs[0].is_finished());
    assert!(!jobs[1].is_finished());
    db.finish(&runs[1].id, Some(Ok(TokenUsage::new(0, 1))))
        .unwrap();
    assert_eq!(db.state(&key).unwrap()["active"], 1);
    drop(db);
    let db = Store::open(&path).unwrap();
    let state = db.state(&key).unwrap();
    let replies = &state["turns"][0]["replies"];
    assert_eq!(replies[0]["status"], "stopped");
    assert_eq!(replies[1]["status"], "done");
    assert_eq!(replies[2]["status"], "stopped");
    assert_eq!(state["active"], 0);
    db.room_action(&key, "delete", "").unwrap();
    assert_eq!(db.state("").unwrap()["rooms"], json!([]));
}

#[test]
fn invalid_batch_is_atomic_and_model_removal_respects_agent_bindings() {
    let mut db = Store::open(Path::new(":memory:")).unwrap();
    let a = model(&mut db.catalog, "a", None);
    let b = model(&mut db.catalog, "b", None);
    let one = &db.catalog.agents[0];
    let two = &db.catalog.agents[1];
    assert!(
        db.prepare(
            String::new(),
            "hello".into(),
            vec![route(one, &a), route(two, "gone")]
        )
        .is_err()
    );
    assert!(
        db.prepare(
            String::new(),
            "hello".into(),
            vec![route(one, &a), route(one, &b)]
        )
        .is_err()
    );
    assert_eq!(db.state("").unwrap()["rooms"], json!([]));
    assert!(db.update(|c| c.remove(&a, true)).is_err());
    db.update(|c| c.remove(&b, true)).unwrap();
    db.update(|c| c.remove(&a, true)).unwrap();
    assert!(db.catalog.agents.iter().all(|a| a.model.is_empty()));
}

#[test]
fn legacy_models_keep_their_protocol_and_cannot_expose_keys_to_another_route() {
    let legacy: catalog::Model = serde_json::from_value(json!({
        "id":"old","name":"same-model","base":"http://127.0.0.1:8421/v1",
        "stream":true,"needs_key":false
    }))
    .unwrap();
    assert_eq!(legacy.provider().unwrap().provider_id(), "openai");
    let mut catalog = catalog::Catalog {
        models: vec![legacy],
        ..Default::default()
    };
    let edit = |id: &str| ModelEdit {
        id: id.into(),
        name: "same-model".into(),
        base: "http://127.0.0.1:8421".into(),
        protocol: catalog::Protocol::Anthropic,
        cache: true,
        bearer: true,
        max_tokens: Some(128),
        secret: Some("workbench-test-key".into()),
        ..Default::default()
    };
    assert!(catalog.save_model(edit("old")).is_err());
    let id = catalog.save_model(edit("")).unwrap();
    let model = catalog.model(&id).unwrap();
    assert_eq!(model.provider().unwrap().provider_id(), "anthropic");
    assert_eq!(model.base, "http://127.0.0.1:8421/v1");
    assert_eq!(model.max_tokens, Some(128));
    assert!(
        catalog
            .save_model(ModelEdit {
                bearer: false,
                ..edit(&id)
            })
            .is_err()
    );
    let bytes = serde_json::to_string(&catalog).unwrap();
    assert!(!bytes.contains("workbench-test-key"));
    let reopened: catalog::Catalog = serde_json::from_str(&bytes).unwrap();
    let saved = reopened.model(&id).unwrap();
    assert!(saved.bearer && saved.cache && saved.provider().is_err());
}

#[tokio::test]
async fn incomplete_replies_remain_visible_but_never_enter_history() {
    use xihe_ecs_agent::agent_llm::{ChatClient, GenerationResponse, MockProvider, Reply};
    for stream in [false, true] {
        for reason in [
            FinishReason::Length,
            FinishReason::ContentFilter,
            FinishReason::Aborted,
        ] {
            let mut db = Store::open(Path::new(":memory:")).unwrap();
            let m = model(&mut db.catalog, "demo", None);
            let agent = db.catalog.agents[0].clone();
            let routes = || vec![route(&agent, &m)];
            let (room, mut runs) = db.prepare(String::new(), "first".into(), routes()).unwrap();
            let mut run = runs.pop().unwrap();
            let mut response = GenerationResponse::text("partial answer");
            response.finish_reason = Some(reason);
            run.provider =
                ChatClient::from_provider(MockProvider::with_script([Reply::Response(response)]));
            run.stream = stream;
            db.begin(&room, run.id.clone(), tokio::spawn(async {}).abort_handle());
            let workspace = Workspace(Arc::new(Mutex::new(db)));
            let outcome = workspace.generate(&run).await;
            assert!(outcome.is_err());
            let mut db = workspace.lock().unwrap();
            db.finish(&run.id, Some(outcome)).unwrap();
            let state = db.state(&room).unwrap();
            let reply = &state["turns"][0]["replies"][0];
            assert_eq!(reply["status"], "failed");
            assert_eq!(reply["text"], "partial answer");
            assert_ne!(reply["error"], "");
            let (_, next) = db.prepare(room, "next".into(), routes()).unwrap();
            assert_eq!(next[0].request.messages.len(), 2);
        }
    }
}
