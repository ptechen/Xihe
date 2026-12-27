use super::*;

fn contract() -> Value {
    json!({
        "$defs":{"count":{"type":"integer","minimum":1}},
        "type":"object", "required":["count"], "additionalProperties":false,
        "properties":{"count":{"$ref":"#/$defs/count"}}
    })
}

#[tokio::test]
async fn invalid_contracts_reject_the_whole_batch_before_dispatch() {
    let studio = Studio::new().await;
    let room = studio.start();
    let (mut lead, req) = studio.next().await;
    let params = &tool(&req, "delegate_tasks").unwrap()["parameters"]["properties"];
    assert_eq!(
        params["tasks"]["items"]["properties"]["output_schema"]["type"],
        "object"
    );
    for schema in [
        Value::Null,
        json!({"type":"not_a_type"}),
        json!({"$ref":"file:///tmp/xihe-invalid-ref.json"}),
        json!({"$ref":"https://example.invalid/example.json"}),
        json!({"required":"invalid"}),
    ] {
        let mut batch = pair();
        batch["tasks"][1]["output_schema"] = schema;
        call(lead, "delegate_tasks", batch).await;
        let (next, req) = studio.next().await;
        assert_eq!(req["model"], "lead");
        assert!(last(&req)["error"].as_str().unwrap().contains("Schema"));
        lead = next;
    }
    say(lead, "未分派").await;
    assert!(studio.finish(&room).await.consulted.is_empty());
}

#[tokio::test]
async fn typed_results_survive_round_trips_and_failed_replies_never_become_context() {
    let studio = Studio::new().await;
    let room = studio.start();
    let mut batch = pair();
    batch["tasks"][0]["output_schema"] = contract();
    batch["tasks"][1]["outputSchema"] = json!({"type":"array","items":{"type":"string"}});
    call(studio.next().await.0, "delegate_tasks", batch).await;
    let long = "A".repeat(6100);
    for _ in 0..2 {
        let (peer, req) = studio.next().await;
        assert!(
            req["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("output_schema")
        );
        let input = last(&req);
        if input["assignment"] == "撰写方案" {
            assert_eq!(input["output_schema"], contract());
            say(peer, r#"{"count":"invalid secret"}"#).await;
        } else {
            assert_eq!(input["output_schema"]["type"], "array");
            say(peer, &json!([long]).to_string()).await;
        }
    }
    let (lead, req) = studio.next().await;
    let output = last(&req);
    assert_eq!(output["isError"], true);
    assert_eq!(output["results"][0]["status"], "failed");
    assert!(output["results"][0].get("result").is_none());
    assert!(
        output["results"][0]["reply"]
            .as_str()
            .unwrap()
            .ends_with("/count/type")
    );
    assert!(!output.to_string().contains("invalid secret"));
    assert_eq!(output["results"][1]["result"], json!([long]));
    call(lead, "delegate_tasks", pair()).await;
    for _ in 0..2 {
        let (peer, req) = studio.next().await;
        let input = last(&req);
        if input["assignment"] == "撰写方案" {
            assert!(input.get("previous").is_none());
        } else {
            assert_eq!(input["previous"]["result"], json!([long]));
        }
        assert!(input.get("output_schema").is_none());
        say(peer, "普通文本").await;
    }
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "普通文本");
    say(lead, "完成").await;
    let turn = studio.finish(&room).await;
    let stored: Turn = serde_json::from_value(json!(turn)).unwrap();
    assert!(stored.consulted[0].result().is_none());
    assert_eq!(stored.consulted[1].result(), Some(json!([long])));
}

#[tokio::test]
async fn non_json_is_rejected_and_a_valid_json_null_is_returned_explicitly() {
    let studio = Studio::new().await;
    let room = studio.start();
    let assign =
        json!({"tasks":[{"agent":"writer","task":"查找","output_schema":{"type":"null"}}]});
    call(studio.next().await.0, "delegate_tasks", assign.clone()).await;
    say(studio.next().await.0, "```json\nnull\n```").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["isError"], true);
    assert!(
        last(&req)["results"][0]["reply"]
            .as_str()
            .unwrap()
            .contains("JSON")
    );
    call(lead, "delegate_tasks", assign).await;
    say(studio.next().await.0, "null").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0].get("result"), Some(&Value::Null));
    say(lead, "无").await;
    assert_eq!(
        studio.finish(&room).await.consulted[1].result(),
        Some(Value::Null)
    );
}

#[tokio::test]
async fn planned_retry_keeps_schema_and_leaves_the_pass_reviewer_unconstrained() {
    let studio = Studio::new().await;
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            Plan {
                text: "统计".into(),
                peers: vec!["a:p".into(), "b:p".into()],
                output_schema: Some(contract()),
                review_last: true,
                ..Default::default()
            },
            Origin::Manual("m".into()),
        )
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    say(studio.next().await.0, r#"["计数"]"#).await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["output_schema"], contract());
    say(writer, r#"{"count":0}"#).await;
    let turn = studio.finish(&room).await;
    assert!(turn.retry_team);
    assert_eq!(turn.consulted[0].status, BranchStatus::Failed);
    studio.host.retry_team(room.clone(), 0).unwrap();
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["output_schema"], contract());
    say(writer, r#"{"count":7}"#).await;
    let (reviewer, req) = studio.next().await;
    assert!(last(&req).get("output_schema").is_none());
    assert!(
        last(&req)["assignment"]
            .as_str()
            .unwrap()
            .contains(r#""evidence":{"count":7}"#)
    );
    say(reviewer, "PASS\n统计无误").await;
    let (lead, req) = studio.next().await;
    assert!(
        req["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains(r#""result":{"count":7}"#)
    );
    say(lead, "已核实").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].result(), Some(json!({"count":7})));
    assert!(turn.consulted[1].output_schema.is_none());
    assert!(turn.error.is_empty());
}
