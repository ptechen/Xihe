use super::*;
use crate::artifacts::{ArtifactStorage, Store};
use std::io::Read;

async fn invite(conn: TcpStream, agent: &str, ids: Vec<&str>) {
    call(
        conn,
        "delegate_tasks",
        json!({"tasks":[{"agent":agent,"task":"核对产物","artifact_ids":ids}]}),
    )
    .await;
}

fn disable_writer_tools(studio: &Studio) {
    let mut state = studio.host.lock().unwrap();
    let connections = &mut state.saved.data.desk_mut("a", "p").connections;
    connections.agent_writes = AgentWriteScope::Off;
    connections.delegation = DelegationScope::Off;
    connections.delegated_tools = false;
}

#[tokio::test]
async fn manual_task_save_needs_approval_even_without_remembered_chat_grants() {
    let studio = Studio::new().await;
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            Plan {
                text: "生成报告".into(),
                peers: vec!["a:p".into()],
                ..Default::default()
            },
            Origin::Manual("m".into()),
        )
        .unwrap();
    let room = room.as_str().unwrap();
    let body = "x".repeat(70000);
    say(studio.next().await.0, r#"["撰写"]"#).await;
    say(studio.next().await.0, &body).await;
    let (mut lead, _) = studio.next().await;
    let turn = studio.host.lock().unwrap().running[room].progress();
    let id = &turn.consulted[0].result_ref.as_ref().unwrap().id;
    let path = studio.host.root.join("agents/main/workspace/report.txt");
    for allow in [false, true] {
        call(
            lead,
            "artifact",
            json!({"action":"save","id":id,"path":"workspace/report.txt"}),
        )
        .await;
        let prompt = studio.prompt(room).await;
        assert!(prompt.remember_scope.is_none());
        assert!(!path.exists());
        studio
            .host
            .dispatch(Request::DecideMcp {
                room: room.into(),
                id: prompt.id,
                allow,
                remember: false,
            })
            .await
            .unwrap();
        let (next, req) = studio.next().await;
        assert_eq!(last(&req)["error"].is_string(), !allow, "{}", last(&req));
        assert_eq!(path.exists(), allow);
        lead = next;
    }
    assert_eq!(fs::read_to_string(path).unwrap(), body);
    say(lead, "已保存").await;
    assert!(studio.finish(room).await.error.is_empty());
}

#[tokio::test]
async fn explicit_handoff_enables_reading_without_files_delegation_or_external_tools() {
    let studio = Studio::new().await;
    disable_writer_tools(&studio);
    let room = studio.start();
    invite(studio.next().await.0, "reviewer", vec![]).await;
    say(studio.next().await.0, &"q".repeat(70000)).await;
    let (lead, req) = studio.next().await;
    let item = last(&req)["results"][0]["result_ref"].clone();
    let id = item["id"].as_str().unwrap();
    invite(lead, "writer", vec![id]).await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["artifacts"][0], item);
    assert_eq!(req["tools"].as_array().unwrap().len(), 1);
    assert_eq!(
        tool(&req, "artifact").unwrap()["parameters"]["properties"]["action"]["enum"],
        json!(["list", "read", "share"])
    );
    call(writer, "artifact", json!({"action":"read","id":id})).await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["text"], "q".repeat(12 * 1024));
    call(
        writer,
        "artifact",
        json!({"action":"save","id":id,"path":"workspace/test.txt"}),
    )
    .await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    assert!(
        !studio
            .host
            .root
            .join("agents/writer/workspace/test.txt")
            .exists()
    );
    say(writer, "已核对").await;
    // Knowledge agents get their own prior content back without enabling tools.
    invite(studio.next().await.0, "reviewer", vec![]).await;
    let (reviewer, req) = studio.next().await;
    assert!(req["tools"].is_null());
    assert_eq!(last(&req)["previous"]["reply"], "q".repeat(70000));
    assert!(!req.to_string().contains(id));
    say(reviewer, "确认").await;
    say(studio.next().await.0, "处理完成").await;
    assert!(studio.finish(&room).await.error.is_empty());
}

#[tokio::test]
async fn media_handoff_requires_explicit_ids_and_preserves_the_original() {
    let studio = Studio::new().await;
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Standard;
    let source = studio.host.root.join("agents/writer/workspace");
    fs::create_dir_all(&source).unwrap();
    let target = studio.host.root.join("agents/reviewer/workspace");
    fs::create_dir_all(&target).unwrap();
    let bytes = (0..2_000_000).map(|n| (n % 251) as u8).collect::<Vec<_>>();
    fs::write(source.join("成片.mp4"), &bytes).unwrap();
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            Plan {
                text: "剪辑".into(),
                ..Default::default()
            },
            Origin::Chat(PermissionMode::Auto),
        )
        .unwrap();
    invite(studio.next().await.0, "writer", vec![]).await;
    let (writer, req) = studio.next().await;
    assert!(tool(&req, "artifact").is_some());
    call(
        writer,
        "artifact",
        json!({"action":"publish","path":"workspace/成片.mp4"}),
    )
    .await;
    let (writer, req) = studio.next().await;
    let published = last(&req)["artifact"].clone();
    assert_eq!(published["mime"], "video/mp4", "{}", last(&req));
    assert_eq!(published["size"], bytes.len());
    let id = published["id"].as_str().unwrap();
    say(writer, "成片已交付").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["artifacts"][0], published);
    fs::remove_file(source.join("成片.mp4")).unwrap();
    invite(lead, "reviewer", vec![]).await;
    let (reviewer, req) = studio.next().await;
    assert!(!req.to_string().contains(id));
    let save = json!({"action":"save","id":id,"path":"workspace/copy.mp4"});
    call(reviewer, "artifact", save.clone()).await;
    let (reviewer, req) = studio.next().await;
    assert!(last(&req)["error"].as_str().unwrap().contains("未获授权"));
    assert!(!target.join("copy.mp4").exists());
    say(reviewer, "缺少授权").await;
    invite(studio.next().await.0, "reviewer", vec![id]).await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["artifacts"][0], published);
    call(reviewer, "artifact", save.clone()).await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["size"], bytes.len());
    assert_eq!(fs::read(target.join("copy.mp4")).unwrap(), bytes);
    call(reviewer, "artifact", save).await;
    let (reviewer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(reviewer, "完成").await;
    say(studio.next().await.0, "交付").await;
    let turn = studio.finish(room.as_str().unwrap()).await;
    assert_eq!(turn.consulted[0].artifacts[0].id, id);
    assert!(json!(turn).to_string().len() < 16000);

    let base = studio
        .host
        .dispatch(Request::OpenArtifact {
            room: room.as_str().unwrap().into(),
            id: id.into(),
        })
        .await
        .unwrap();
    let base = base.as_str().unwrap();
    assert!(!base.contains(id));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client
        .get(format!("{base}/preview"))
        .header("Range", "bytes=17003-20000")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(
        response.headers()["content-range"],
        "bytes 17003-20000/2000000"
    );
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        &bytes[17003..=20000]
    );
    let response = client
        .get(format!("{base}/preview"))
        .header("Range", "bytes=3000000-")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 416);
    let response = client.get(format!("{base}/download")).send().await.unwrap();
    assert_eq!(response.bytes().await.unwrap().as_ref(), bytes);
    assert!(
        studio
            .host
            .dispatch(Request::OpenArtifact {
                room: room.as_str().unwrap().into(),
                id: "../library.sqlite".into()
            })
            .await
            .is_err()
    );

    let fresh = studio.start();
    invite(studio.next().await.0, "writer", vec![id]).await;
    let (lead, req) = studio.next().await;
    assert_eq!(req["model"], "lead");
    assert!(last(&req)["error"].is_string());
    say(lead, "未授权").await;
    assert!(studio.finish(&fresh).await.consulted.is_empty());
    assert!(
        studio
            .host
            .dispatch(Request::OpenArtifact {
                room: fresh,
                id: id.into()
            })
            .await
            .is_err()
    );
    let original = room.as_str().unwrap();
    studio
        .host
        .dispatch(Request::Delete {
            kind: "room".into(),
            id: original.into(),
        })
        .await
        .unwrap();
    assert!(Store::new(&studio.host.root, original).open(id).is_err());
    assert_eq!(
        client
            .get(format!("{base}/download"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(fs::read(target.join("copy.mp4")).unwrap(), bytes);
}

#[tokio::test]
async fn failed_contract_keeps_published_media_in_the_local_trace_only() {
    let studio = Studio::new().await;
    let folder = studio.host.root.join("agents/writer/workspace");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("private.png"), b"preview").unwrap();
    let room = studio.start();
    call(
        studio.next().await.0,
        "delegate_tasks",
        json!({"tasks":[{
            "agent":"writer","task":"绘图","output_schema":{"type":"object"}
        }]}),
    )
    .await;
    call(
        studio.next().await.0,
        "artifact",
        json!({
            "action":"publish","path":"workspace/private.png"
        }),
    )
    .await;
    studio
        .decide(&room, "作者 (@writer) · artifact", true, false)
        .await;
    let (writer, request) = studio.next().await;
    let item = last(&request)["artifact"].clone();
    let id = item["id"].as_str().unwrap();
    say(writer, "invalid").await;
    let (lead, request) = studio.next().await;
    let result = &last(&request)["results"][0];
    assert_eq!(result["status"], "failed");
    assert!(result["reply"].as_str().unwrap().contains("JSON"));
    assert!(result.get("artifacts").is_none());
    assert!(!request.to_string().contains(id));
    assert!(!request.to_string().contains("private.png"));
    call(lead, "artifact", json!({"action":"list"})).await;
    let (lead, request) = studio.next().await;
    assert_eq!(last(&request)["artifacts"], json!([]));
    say(lead, "未交付").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].artifacts[0].id, id);
}

#[tokio::test]
async fn large_valid_json_becomes_a_readable_reference_after_schema_validation() {
    let studio = Studio::new().await;
    let room = studio.start();
    let expected = json!({"body":"你好".repeat(12000)});
    let schema =
        json!({"type":"object","required":["body"],"properties":{"body":{"type":"string"}}});
    let assign = json!({"tasks":[{"agent":"writer","task":"撰写","output_schema":schema}]});
    call(studio.next().await.0, "delegate_tasks", assign.clone()).await;
    say(studio.next().await.0, &expected.to_string()).await;
    let (lead, req) = studio.next().await;
    let result = last(&req)["results"][0].clone();
    assert_eq!(result["status"], "completed");
    assert!(result.get("result").is_none());
    let id = result["result_ref"]["id"].as_str().unwrap();
    assert!(!req.to_string().contains("你好"));
    call(lead, "artifact", json!({"action":"read","id":id})).await;
    let (lead, req) = studio.next().await;
    let page = last(&req);
    assert!(
        expected
            .to_string()
            .starts_with(page["text"].as_str().unwrap())
    );
    assert_eq!(page["next_offset"], page["text"].as_str().unwrap().len());
    disable_writer_tools(&studio);
    call(lead, "delegate_tasks", assign).await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["previous"]["result_ref"]["id"], id);
    call(writer, "artifact", json!({"action":"read","id":id})).await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req), page);
    call(writer, "artifact", json!({"action":"share","id":id})).await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(writer, &json!({"wrong":"x".repeat(70000)}).to_string()).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["status"], "failed");
    say(lead, "已保存").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].result_ref.as_ref().unwrap().id, id);
    assert!(turn.consulted[1].result_ref.is_none());
    let (_, file) = Store::new(&studio.host.root, &room).open(id).unwrap();
    assert_eq!(serde_json::from_reader::<_, Value>(file).unwrap(), expected);
}

async fn overflow(mut lead: TcpStream) {
    let body = r#"{"error":{"message":"context_length_exceeded"}}"#;
    lead.write_all(format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
}

#[tokio::test]
async fn manual_synthesis_preserves_the_task_and_stores_only_the_findings_under_pressure() {
    for retry in [false, true] {
        let studio = Studio::new().await;
        studio.host.lock().unwrap().saved.data.models[0].context_tokens =
            if retry { 65536 } else { 8192 };
        let room = studio
            .host
            .start(
                "main".into(),
                String::new(),
                Plan {
                    text: "请汇总原始用户任务".into(),
                    peers: vec!["a:p".into()],
                    ..Default::default()
                },
                Origin::Manual("m".into()),
            )
            .unwrap();
        let room = room.as_str().unwrap();
        let body = "x".repeat(31000);
        say(studio.next().await.0, r#"["写报告"]"#).await;
        say(studio.next().await.0, &body).await;
        if retry {
            let (lead, request) = studio.next().await;
            assert!(request.to_string().contains(&body));
            overflow(lead).await;
        }
        let (lead, request) = studio.next().await;
        assert!(tool(&request, "artifact").is_some());
        let message = request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(message.contains("请汇总原始用户任务"));
        assert!(!message.contains(&body));
        let reference: Value = serde_json::from_str(message.lines().nth(1).unwrap()).unwrap();
        let id = reference["result_ref"]["id"].as_str().unwrap();
        let (_, file) = Store::new(&studio.host.root, room).open(id).unwrap();
        let stored: Value = serde_json::from_reader(file).unwrap();
        assert_eq!(stored[0]["assignment"], "写报告");
        assert_eq!(stored[0]["reply"], body);
        call(lead, "artifact", json!({"action":"read","id":id})).await;
        let (lead, request) = studio.next().await;
        assert!(last(&request)["text"].as_str().unwrap().contains("xxxx"));
        say(lead, "已汇总").await;
        let turn = studio.finish(room).await;
        assert!(turn.error.is_empty(), "{}", turn.error);
        assert_eq!(turn.artifacts.len(), 1);
    }
}

#[tokio::test]
async fn tight_context_returns_contiguous_utf8_pages_even_after_provider_retry() {
    for retry in [false, true] {
        let studio = Studio::new().await;
        studio.host.lock().unwrap().saved.data.models[0].context_tokens =
            if retry { 65536 } else { 8192 };
        let room = studio.start();
        let body = "稿🚢\"\n".repeat(8000);
        invite(studio.next().await.0, "writer", vec![]).await;
        say(studio.next().await.0, &body).await;
        let (mut lead, request) = studio.next().await;
        let result = last(&request);
        let id = result["results"][0]["result_ref"]["id"].as_str().unwrap();
        let mut offset = 0;
        for _ in 0..2 {
            call(
                lead,
                "artifact",
                json!({"action":"read","id":id,"offset":offset}),
            )
            .await;
            if retry {
                let (conn, req) = studio.next().await;
                assert!(last(&req)["text"].as_str().unwrap().len() >= 12 * 1024 - 3);
                overflow(conn).await;
            }
            let (conn, req) = studio.next().await;
            let page = last(&req);
            assert_eq!(page["id"], id);
            let text = page["text"].as_str().unwrap();
            assert!(!text.is_empty() && text.len() < 12 * 1024 - 3);
            assert!(body[offset..].starts_with(text));
            offset += text.len();
            assert_eq!(page["next_offset"], offset);
            lead = conn;
        }
        say(lead, "已核对").await;
        assert!(studio.finish(&room).await.error.is_empty());
    }
}

#[tokio::test]
async fn small_validated_results_survive_local_and_provider_context_pressure() {
    for (mode, retry) in [
        (PermissionMode::Plan, false),
        (PermissionMode::Auto, false),
        (PermissionMode::Plan, true),
        (PermissionMode::Auto, true),
    ] {
        let studio = Studio::new().await;
        studio.host.lock().unwrap().saved.data.models[0].context_tokens =
            if retry { 65536 } else { 8192 };
        let room = studio
            .host
            .start(
                "main".into(),
                String::new(),
                Plan {
                    text: "核对".into(),
                    ..Default::default()
                },
                Origin::Chat(mode),
            )
            .unwrap();
        let room = room.as_str().unwrap();
        let expected = json!({"body":"x".repeat(31000)});
        call(studio.next().await.0, "delegate_tasks", json!({"tasks":[
            {"agent":"writer","task":"撰写","output_schema":{"type":"object","required":["body"]}}
        ]})).await;
        say(studio.next().await.0, &expected.to_string()).await;
        if retry {
            let (lead, request) = studio.next().await;
            assert_eq!(last(&request)["results"][0]["result"], expected);
            overflow(lead).await;
        }
        if mode == PermissionMode::Auto {
            let (lead, request) = studio.next().await;
            let output = last(&request);
            let id = output["result_ref"]["id"].as_str().unwrap();
            let (_, file) = Store::new(&studio.host.root, room).open(id).unwrap();
            let full: Value = serde_json::from_reader(file).unwrap();
            assert_eq!(full["results"][0]["result"], expected);
            call(lead, "artifact", json!({"action":"read","id":id})).await;
            let (lead, request) = studio.next().await;
            let page = last(&request);
            assert!(page["text"].as_str().unwrap().contains("xxxx"));
            say(lead, "核对完成").await;
        }
        let turn = studio.finish(room).await;
        assert_eq!(turn.consulted[0].result().unwrap(), expected);
        if mode == PermissionMode::Plan {
            assert!(turn.error.contains("上下文不足"), "{}", turn.error);
            assert!(turn.artifacts.is_empty());
        } else {
            assert!(turn.error.is_empty(), "{}", turn.error);
        }
    }
}

#[tokio::test]
async fn large_batches_keep_full_text_and_preserve_their_result_order() {
    let studio = Studio::new().await;
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    for _ in 0..2 {
        let (peer, req) = studio.next().await;
        let prefix = last(&req)["assignment"].as_str().unwrap().to_string();
        say(peer, &format!("{prefix}{}", "z".repeat(50500))).await;
    }
    let (lead, req) = studio.next().await;
    let output = last(&req);
    assert_eq!(output["isError"], false);
    let id = output["result_ref"]["id"].as_str().unwrap();
    let (_, mut file) = Store::new(&studio.host.root, &room).open(id).unwrap();
    let mut raw = String::new();
    file.read_to_string(&mut raw).unwrap();
    let full: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(full["results"][0]["agent"], "writer");
    assert_eq!(full["results"][1]["agent"], "reviewer");
    for item in full["results"].as_array().unwrap() {
        assert!(
            item["reply"]
                .as_str()
                .unwrap()
                .ends_with(&"z".repeat(50500))
        );
    }
    say(lead, "已汇总").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.artifacts[0].id, id);
}

#[tokio::test]
async fn nested_batch_is_private_until_the_branch_explicitly_shares_it() {
    for share in [false, true] {
        let studio = Studio::new().await;
        studio.add_peers(1);
        let room = studio.start();
        invite(studio.next().await.0, "writer", vec![]).await;
        call(
            studio.next().await.0,
            "delegate_tasks",
            json!({"tasks":[
                {"agent":"reviewer","task":"初审"},{"agent":"peer1","task":"复核"}
            ]}),
        )
        .await;
        for _ in 0..2 {
            say(studio.next().await.0, &"z".repeat(50500)).await;
        }
        let (writer, req) = studio.next().await;
        let output = last(&req);
        let id = output["result_ref"]["id"].as_str().unwrap();
        call(writer, "artifact", json!({"action":"read","id":id})).await;
        let (mut writer, req) = studio.next().await;
        let page = last(&req);
        assert!(page["text"].as_str().unwrap().contains("zzzz"));
        if share {
            call(writer, "artifact", json!({"action":"share","id":id})).await;
            let (next, req) = studio.next().await;
            assert_eq!(last(&req)["artifact"]["id"], id);
            writer = next;
        }
        say(writer, "核对完成").await;
        let (lead, req) = studio.next().await;
        assert_eq!(req.to_string().contains(id), share);
        call(lead, "artifact", json!({"action":"read","id":id})).await;
        let (lead, req) = studio.next().await;
        if share {
            assert_eq!(last(&req), page);
        } else {
            assert!(last(&req)["error"].is_string());
        }
        say(lead, "已收到摘要").await;
        let turn = studio.finish(&room).await;
        assert_eq!(turn.consulted[0].artifacts.len(), usize::from(share));
        assert!(turn.artifacts.is_empty());
    }
}

#[tokio::test]
async fn plan_keeps_large_results_inline_or_reports_context_overflow() {
    for fits in [true, false] {
        let studio = Studio::new().await;
        studio.host.lock().unwrap().saved.data.models[0].context_tokens =
            if fits { 65536 } else { 8192 };
        let room = studio
            .host
            .start(
                "main".into(),
                String::new(),
                Plan {
                    text: "核对计划".into(),
                    ..Default::default()
                },
                Origin::Chat(PermissionMode::Plan),
            )
            .unwrap();
        let (lead, req) = studio.next().await;
        assert!(tool(&req, "artifact").is_none());
        invite(lead, "writer", vec![]).await;
        let body = "a".repeat(105000);
        say(studio.next().await.0, &body).await;
        if fits {
            let (lead, req) = studio.next().await;
            assert_eq!(last(&req)["results"][0]["reply"], body);
            say(lead, "已核对").await;
        }
        let turn = studio.finish(room.as_str().unwrap()).await;
        assert_eq!(turn.error.is_empty(), fits, "{}", turn.error);
        if !fits {
            assert!(turn.error.contains("上下文不足"), "{}", turn.error);
        }
        assert!(turn.artifacts.is_empty());
        assert!(turn.consulted[0].result_ref.is_none());
    }
}

#[tokio::test]
async fn scheduled_synthesis_gets_the_full_reply_without_a_reader() {
    let studio = Studio::new().await;
    studio
        .host
        .dispatch(Request::Desk {
            agent: "main".into(),
            model: "m".into(),
            action: DeskAction::Schedule {
                plan: Plan {
                    text: "汇总".into(),
                    peers: vec!["a:p".into()],
                    ..Default::default()
                },
                watch: None,
                delay: 1,
                calendar: None,
                minutes: 0,
            },
        })
        .await
        .unwrap();
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .schedules[0]
        .next = 0;
    studio.host.tick().unwrap();
    let body = "s".repeat(70000);
    say(studio.next().await.0, r#"["汇总"]"#).await;
    say(studio.next().await.0, &body).await;
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "artifact").is_none());
    let message = req["messages"].as_array().unwrap().last().unwrap();
    assert!(message["content"].as_str().unwrap().contains(&body));
    say(lead, "完成").await;
    let room = studio.host.lock().unwrap().saved.data.rooms[0].id.clone();
    let turn = studio.finish(&room).await;
    assert!(turn.error.is_empty());
    assert_eq!(turn.consulted[0].reply, body);
    assert!(turn.consulted[0].result_ref.is_none());
}

#[tokio::test]
async fn sequential_review_and_synthesis_both_receive_full_structured_evidence() {
    let studio = Studio::new().await;
    for model in &mut studio.host.lock().unwrap().saved.data.models {
        model.context_tokens = 65536;
    }
    let room = studio
        .host
        .start(
            "main".into(),
            String::new(),
            Plan {
                text: "核对材料".into(),
                peers: vec!["a:p".into(), "b:p".into()],
                review_last: true,
                output_schema: Some(json!({"type":"object"})),
                ..Default::default()
            },
            Origin::Manual("m".into()),
        )
        .unwrap();
    let body = "v".repeat(102400);
    say(studio.next().await.0, r#"["收集"]"#).await;
    say(studio.next().await.0, &json!({"value":body}).to_string()).await;
    for reply in ["PASS\n已核对", "已汇总"] {
        let (conn, req) = studio.next().await;
        assert!(tool(&req, "artifact").is_none());
        let message = req["messages"].as_array().unwrap().last().unwrap();
        let text = message["content"].as_str().unwrap();
        assert!(text.contains(&body));
        assert!(!text.contains("result_ref"));
        say(conn, reply).await;
    }
    let turn = studio.finish(room.as_str().unwrap()).await;
    assert!(turn.error.is_empty());
    assert_eq!(turn.consulted[0].result().unwrap()["value"], body);
}

#[tokio::test]
async fn publish_uses_a_live_external_grant_and_never_follows_a_link() {
    let studio = Studio::new().await;
    let output = tempfile::Builder::new()
        .prefix("xihe-media-")
        .tempdir()
        .unwrap();
    let path = output.path().canonicalize().unwrap();
    let file = path.join("render.webm");
    fs::write(&file, b"tool output").unwrap();
    fs::hard_link(&file, path.join("link.webm")).unwrap();
    {
        let mut state = studio.host.lock().unwrap();
        let c = &mut state.saved.data.desk_mut("a", "p").connections;
        c.file_roots.push(path.to_str().unwrap().to_string());
        xihe_files::validate_grants(&studio.host.root, &mut c.file_roots).unwrap();
    }
    let room = studio.start();
    invite(studio.next().await.0, "writer", vec![]).await;
    let publish = json!({"action":"publish","root":"dir:1","path":"render.webm"});
    call(studio.next().await.0, "artifact", publish.clone()).await;
    studio
        .decide(&room, "作者 (@writer) · artifact", true, false)
        .await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    fs::remove_file(path.join("link.webm")).unwrap();
    call(writer, "artifact", publish.clone()).await;
    studio
        .decide(&room, "作者 (@writer) · artifact", true, false)
        .await;
    let (writer, req) = studio.next().await;
    let item = last(&req)["artifact"].clone();
    assert_eq!(item["mime"], "video/webm");
    assert!(!req.to_string().contains(path.to_str().unwrap()));
    call(writer, "artifact", publish).await;
    let _ = studio.prompt(&room).await;
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("a", "p")
        .connections
        .file_roots
        .clear();
    studio
        .decide(&room, "作者 (@writer) · artifact", true, false)
        .await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(writer, "已保存一次").await;
    say(studio.next().await.0, "收到").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].artifacts.len(), 1);
    let id = item["id"].as_str().unwrap().to_string();
    let Studio { host, _dir, .. } = studio;
    drop(host);
    let reopened = Arc::new(Workspace::open(_dir.path().into()).unwrap());
    assert!(
        reopened
            .dispatch(Request::OpenArtifact { room, id })
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn schema_size_is_governed_by_model_context_not_a_fixed_16_kib_gate() {
    let studio = Studio::new().await;
    let schema = json!({"type":"integer","description":"A".repeat(20000)});
    let plan = Plan {
        text: "统计".into(),
        peers: vec!["a:p".into()],
        output_schema: Some(schema),
        ..Default::default()
    };
    let s = studio.host.lock().unwrap();
    let leader = s.bound("main", "m").unwrap();
    let peers = s.peers(leader, &plan, &Origin::Manual("m".into())).unwrap();
    assert!(peers[0].output_schema.is_some());
}

#[tokio::test]
#[ignore = "manual streaming check creates a temporary 1.2 GB artifact"]
async fn gigabyte_artifact_uses_sparse_input_and_seekable_delivery() {
    use std::io::{Seek, SeekFrom, Write};
    let studio = Studio::new().await;
    let room = studio.start();
    say(studio.next().await.0, "已就绪").await;
    studio.finish(&room).await;
    let mut input = tempfile::tempfile().unwrap();
    let length = 1_200_000_000;
    input.seek(SeekFrom::Start(length - 4)).unwrap();
    input.write_all(b"tail").unwrap();
    input.rewind().unwrap();
    let store = Store::new(&studio.host.root, &room);
    let item = store.put("preview.mp4", input).unwrap();
    assert_eq!(item.size, length);
    let url = studio
        .host
        .dispatch(Request::OpenArtifact { room, id: item.id })
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let tail = client
        .get(format!("{}/preview", url.as_str().unwrap()))
        .header("range", "bytes=-4")
        .send()
        .await
        .unwrap();
    assert_eq!(tail.status(), 206);
    assert_eq!(tail.bytes().await.unwrap().as_ref(), b"tail");
}
