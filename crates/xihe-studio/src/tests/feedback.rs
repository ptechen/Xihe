use super::*;

#[tokio::test]
async fn streaming_feedback_survives_restart_without_sharing_transcripts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    // Old libraries have no learning fields and existing replies must not become evidence.
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "agents": [{"id":"main","name":"主助手"}, {"id":"other","name":"其他助手"}],
            "rooms": [{"id":"old","agent":"main","title":"旧会话","turns":[{"answer":"旧回答"}]}]
        }))
        .unwrap(),
    )
    .unwrap();
    let open = || Arc::new(Workspace::open(dir.path().into()).unwrap());
    let host = open();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    host.dispatch(Request::SaveModel {
        model: Model {
            name: "stream".into(),
            base: format!("http://{}/v1", listener.local_addr().unwrap()),
            stream: true,
            ..Default::default()
        },
        key: String::new(),
    })
    .await
    .unwrap();
    let server = tokio::spawn(async move {
        let mut prompts = vec![];
        for _ in 0..6 {
            let (mut conn, _) = listener.accept().await.unwrap();
            let data = read_request(&mut conn).await;
            assert_eq!(data["stream"], true);
            assert_eq!(data["messages"].as_array().unwrap().len(), 2);
            prompts.push(data["messages"][0]["content"].as_str().unwrap().to_owned());
            let delta = json!({"model":"stream","choices":[{"index":0,"delta":{"content":"private-answer"},"finish_reason":"stop"}]});
            let body = format!("data: {delta}\n\ndata: [DONE]\n\n");
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        prompts
    });
    let review = |room: &str, review| Request::Review {
        room: room.into(),
        index: 0,
        review,
    };
    let manage = |action| Request::Learning {
        agent: "main".into(),
        action,
    };
    assert!(host.dispatch(review("old", Review::Helpful)).await.is_err());
    let first = send_and_wait(&host, "main", "private-question").await;
    drop(host);
    let host = open();
    let reply = host
        .dispatch(review(&first, Review::Concise))
        .await
        .unwrap();
    assert_eq!(reply["learning"]["main"]["preference"], "concise");
    assert!(
        host.dispatch(review(&first, Review::Helpful))
            .await
            .is_err()
    );
    let saved: Value = host.persisted();
    assert!(!saved["learning"].to_string().contains("private-"));
    drop(host);
    let host = open();
    let second = send_and_wait(&host, "main", "new").await;
    host.dispatch(review(&second, Review::CheckArguments))
        .await
        .unwrap();
    let other = send_and_wait(&host, "other", "isolated").await;
    host.dispatch(review(&other, Review::ExplainSteps))
        .await
        .unwrap();
    host.dispatch(manage(LearningAction::Pause)).await.unwrap();
    drop(host);
    let host = open();
    let paused = send_and_wait(&host, "main", "paused").await;
    host.dispatch(manage(LearningAction::Resume)).await.unwrap();
    assert!(
        host.dispatch(review(&paused, Review::Helpful))
            .await
            .is_err()
    );
    let resumed = send_and_wait(&host, "main", "resumed").await;
    let cleared = host.dispatch(manage(LearningAction::Clear)).await.unwrap();
    assert_eq!(cleared["learning"]["main"]["entries"], json!([]));
    assert_eq!(cleared["learning"]["other"]["preference"], "explain_steps");
    assert_eq!(
        cleared["data"]["rooms"][0]["turns"][0]["answer"],
        "private-answer"
    );
    drop(host);
    let host = open();
    let fresh = send_and_wait(&host, "main", "cleared").await;
    assert!(
        host.dispatch(review(&first, Review::Helpful))
            .await
            .is_err()
    );
    assert!(
        host.dispatch(review(&resumed, Review::Helpful))
            .await
            .is_err()
    );
    host.dispatch(review(&fresh, Review::Helpful))
        .await
        .unwrap();
    let prompts = server.await.unwrap();
    assert!(prompts[1].contains("Keep the answer concise"));
    assert!(prompts[4].contains("Check tool arguments"));
    assert!(prompts[4].contains("Keep the answer concise"));
    for i in [0, 2, 3, 5] {
        assert!(!prompts[i].contains("Optional guidance"));
    }
}

#[test]
fn parallel_learning_orders_preferences_and_discards_invalidated_jobs() {
    use crate::learning::{DesktopLearning, Profile};
    let mut profile = Profile::default();
    let first = profile.begin().unwrap();
    let second = profile.begin().unwrap();
    let mut turn = Turn::default();
    profile.finish(second, &mut turn);
    profile
        .review(turn.experience.unwrap(), Review::ExplainSteps)
        .unwrap();
    profile.finish(first, &mut turn);
    profile
        .review(turn.experience.unwrap(), Review::Concise)
        .unwrap();
    assert_eq!(profile.summary().preference, Some(Review::ExplainSteps));
    let stale = profile.begin().unwrap();
    profile.manage(LearningAction::Pause).unwrap();
    profile.manage(LearningAction::Resume).unwrap();
    profile.finish(stale, &mut Turn::default());
    assert_eq!(profile.summary().entries.len(), 2);
    let stale = profile.begin().unwrap();
    profile.manage(LearningAction::Clear).unwrap();
    profile.finish(stale, &mut Turn::default());
    assert!(profile.summary().entries.is_empty());
    for _ in 0..65 {
        let task = profile.begin().unwrap();
        profile.finish(task, &mut Turn::default());
    }
    assert_eq!(profile.summary().entries.len(), 64);
    assert!(profile.review(1, Review::Helpful).is_err());
}
