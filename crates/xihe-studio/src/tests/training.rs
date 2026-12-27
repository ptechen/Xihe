use super::*;

#[tokio::test]
async fn evolution_is_off_by_default_and_rejects_nonlocal_connections() {
    use EvolutionAction::*;
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    for (base, name, anthropic) in [
        ("https://models.example.com/v1", "remote", false),
        ("http://localhost:18789/v1", "openclaw:main", false),
        ("http://127.0.0.1:8000/v1", "native", true),
        ("http://127.0.0.1:8000/v1", "local", false),
    ] {
        let snap = host
            .dispatch(Request::SaveModel {
                model: Model {
                    base: base.into(),
                    name: name.into(),
                    anthropic,
                    ..Default::default()
                },
                key: String::new(),
            })
            .await
            .unwrap();
        assert!(snap["data"].get("evolution").is_none());
        assert_eq!(snap["evolution"], json!({}));
        let id = snap["data"]["models"].as_array().unwrap().last().unwrap()["id"]
            .as_str()
            .unwrap();
        let req = |action| Request::Evolution {
            model: id.into(),
            action,
        };
        for action in [
            Train,
            Rollback,
            Refresh,
            Import { jsonl: "{}".into() },
            Capture {
                room: "x".into(),
                index: 0,
            },
        ] {
            assert!(host.dispatch(req(action)).await.is_err());
        }
        let error = host
            .dispatch(req(Enable {
                target: "none".into(),
                mps: false,
            }))
            .await
            .unwrap_err();
        assert!(error.contains(if name == "local" {
            "模型目录"
        } else {
            "本机直连"
        }));
    }
    drop(host);
    let restart = Arc::new(Workspace::open(dir.path().into()).unwrap());
    assert!(
        restart.dispatch(Request::Load).await.unwrap()["data"]
            .get("evolution")
            .is_none()
    );
    assert!(!dir.path().join("evolution").exists());
}

#[tokio::test]
#[ignore = "offline synthetic Llama fixtures, run scripts/evolution.py"]
async fn desktop_model_evolution() {
    use EvolutionAction::*;
    let dir = tempfile::tempdir().unwrap();
    let fixture = std::path::PathBuf::from(std::env::var_os("XIHE_EVOLUTION_FIXTURES").unwrap());
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let library = json!({
        "agents":[{"name":"A","id":"main","model":id}],
        "models":[{"id":id,"base":format!("http://{}/v1",addr.local_addr().unwrap()),"name":"demo"}],
        "rooms":[{"id":"16","agent":"main","title":"stable canary session","turns":[]}]
    });
    fs::write(dir.path().join("library.json"), library.to_string()).unwrap();
    let open = || Arc::new(Workspace::open(dir.path().into()).unwrap());
    let host = open();
    let req = |action| Request::Evolution {
        model: id.clone(),
        action,
    };
    let enable = || {
        req(Enable {
            target: fixture.join("demo").display().to_string(),
            mps: std::env::var_os("XIHE_TEST_MPS").is_some(),
        })
    };
    let store = dir.path().join("evolution").join(&id).join("lora");
    let snap = host.dispatch(enable()).await.unwrap();
    assert_eq!(snap["evolution"][&id]["train"], 0);
    assert!(host.dispatch(req(Train)).await.is_err());
    assert!(host.dispatch(req(TrainWithAgent)).await.is_err());
    let api = tokio::spawn(async move {
        let (mut conn, _) = addr.accept().await.unwrap();
        let data = read_request(&mut conn).await;
        assert_eq!(data["messages"][1]["content"], "邮箱 user@example.com");
        let body=json!({"model":"tiny","choices":[{"index":0,"message":{"role":"assistant","content":"token=private1234"},"finish_reason":"stop"}]}).to_string();
        conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        addr
    });
    let room = send_and_wait(&host, "main", "邮箱 user@example.com").await;
    let addr = api.await.unwrap();
    let capture = || {
        req(Capture {
            room: room.clone(),
            index: 0,
        })
    };
    assert!(host.dispatch(capture()).await.is_err());
    let verdict = |room, index| Request::Review {
        room,
        index,
        review: Review::Helpful,
    };
    let snap = host.dispatch(verdict(room.clone(), 0)).await.unwrap();
    assert_eq!(snap["evolution"][&id]["train"], 0);
    let snap = host.dispatch(capture()).await.unwrap();
    assert_eq!(snap["evolution"][&id]["train"], 1);
    assert!(host.dispatch(capture()).await.is_err());
    let db = fs::read(store.join("pipeline.db")).unwrap();
    let text = String::from_utf8_lossy(&db);
    assert!(text.contains("[已脱敏]"));
    assert!(!text.contains("user@example.com") && !text.contains("private1234"));
    let jsonl = fs::read_to_string(fixture.join("approved.jsonl")).unwrap();
    let snap = host
        .dispatch(req(Import {
            jsonl: jsonl.clone(),
        }))
        .await
        .unwrap();
    assert!(host.dispatch(req(Import { jsonl })).await.is_err());
    let state = &snap["evolution"][&id];
    assert_eq!(
        state["train"].as_u64().unwrap() + state["holdout"].as_u64().unwrap(),
        181
    );
    let agent = tokio::spawn(async move {
        let valid = json!([
            {"op":"lora","target":"qkvo","rank":4},
            {"op":"probe"},
            {"op":"fit","rate_ppm":300},
            {"op":"fit","rate_ppm":100},
            {"op":"evaluate"}
        ]);
        for code in [json!([{"op":"shell","command":"blocked"}]), valid] {
            let (mut conn, _) = addr.accept().await.unwrap();
            let request = read_request(&mut conn).await;
            assert!(request["tools"].is_null());
            assert_eq!(request["messages"].as_array().unwrap().len(), 2);
            let text = request["messages"][1]["content"].as_str().unwrap();
            let spec: Value = serde_json::from_str(text).unwrap();
            assert_eq!(spec["family"], "llama");
            assert_eq!(spec["targets"], json!(["qv", "qkvo"]));
            assert!(spec["fresh"].as_u64().unwrap() >= 100);
            assert!(
                !text.contains("sample ") && !text.contains("private1234") && !text.contains('/')
            );
            let body=json!({"model":"tiny","choices":[{"index":0,"message":{"role":"assistant","content":code.to_string()},"finish_reason":"stop"}]}).to_string();
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    let error = host.dispatch(req(TrainWithAgent)).await.unwrap_err();
    assert!(error.contains("未开始训练"), "{error}");
    let unchanged = host.dispatch(req(Refresh)).await.unwrap();
    assert_eq!(unchanged["evolution"][&id]["versions"], 0);
    assert_eq!(unchanged["evolution"][&id]["running"], false);
    host.dispatch(req(TrainWithAgent)).await.unwrap();
    agent.await.unwrap();
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let snap = host.dispatch(req(Refresh)).await.unwrap();
        if snap["evolution"][&id]["running"] == false {
            break;
        }
    }
    let snap = host.dispatch(req(Refresh)).await.unwrap();
    let status = &snap["evolution"][&id];
    println!("evaluation {status}");
    assert_eq!(status["route"], "canary");
    assert_eq!(status["regressions"], 0);
    let version = store.join(status["current"].as_str().unwrap());
    let report: Value =
        serde_json::from_slice(&fs::read(version.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["probe_passed"], true);
    assert_eq!(
        report["program"],
        json!({"target":"qkvo","rank":4,"rates_ppm":[300,100]})
    );
    assert_eq!(report["epochs"], 2);
    assert_eq!(report["target"]["projection"], "qkvo");
    assert!(version.join("target.safetensors").is_file());
    assert!(!version.join("teacher.safetensors").exists());
    assert!(!version.join("student.safetensors").exists());
    // Room 16 is in the stable 5% canary bucket. With the HTTP provider offline,
    // exercise the workspace system prompt and then the restored conversation.
    let check_reply = async |host: &Arc<Workspace>, question: &str, expected: &str| {
        send_in_room_and_wait(host, "main", "16", question, &[]).await;
        let snap: Snapshot =
            serde_json::from_value(host.dispatch(Request::Load).await.unwrap()).unwrap();
        let room = snap.data.rooms.iter().find(|room| room.id == "16").unwrap();
        let turn = room.turns.last().unwrap();
        assert_eq!(turn.question, question);
        assert!(turn.error.is_empty(), "{}", turn.error);
        assert_eq!(turn.answer, expected);
        assert_eq!(
            turn.evolution.as_ref().unwrap().release.as_deref(),
            status["current"].as_str()
        );
    };
    check_reply(&host, "sample 221 color blue", "B").await;
    drop(host);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let host = open();
    assert_eq!(
        host.dispatch(req(Refresh)).await.unwrap()["evolution"][&id]["route"],
        "canary"
    );
    check_reply(&host, "sample 222 color red", "R").await;
    assert_eq!(
        host.dispatch(verdict("16".into(), 1)).await.unwrap()["evolution"][&id]["reviewed"],
        1
    );
    let snap = host.dispatch(req(Rollback)).await.unwrap();
    assert_eq!(snap["evolution"][&id]["route"], "rollback");
    let more = fs::read_to_string(fixture.join("approved.jsonl"))
        .unwrap()
        .replace("sample ", "extra ");
    host.dispatch(req(Import { jsonl: more })).await.unwrap();
    let training = host.dispatch(req(Train)).await.unwrap();
    assert_eq!(training["evolution"][&id]["running"], true);
    host.dispatch(req(Disable)).await.unwrap();
    let snap = host.dispatch(Request::Load).await.unwrap();
    assert_eq!(snap["data"]["evolution"][&id]["enabled"], false);
    assert_eq!(snap["evolution"], json!({}));
    assert!(host.dispatch(req(Train)).await.is_err());
    assert!(store.join("pipeline.db").is_file());
    let snap = host.dispatch(req(Reset)).await.unwrap();
    assert!(snap["data"].get("evolution").is_none());
    assert!(!store.exists());
    assert!(fixture.join("demo/model.safetensors").is_file());
}

#[tokio::test]
async fn legacy_configuration_cannot_serve_or_alter_the_current_model() {
    use crate::evolution::LocalEvolution;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = uuid::Uuid::new_v4().to_string();
    let model = Model {
        id: id.clone(),
        name: "glimmer_1_5".into(),
        base: "http://127.0.0.1:8000/v1".into(),
        ..Default::default()
    };
    let old = root.join("evolution").join(&id);
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("pipeline.db"), "original").unwrap();
    let library = json!({
        "models":[model],
        "evolution":{&id:{"enabled":true,"student":root,"teacher":"/old/teacher","mps":false,"epoch":"a"}}
    });
    fs::write(root.join("library.json"), library.to_string()).unwrap();
    let host = Arc::new(Workspace::open(root.into()).unwrap());
    let snap = host.dispatch(Request::Load).await.unwrap();
    assert!(snap["data"].get("evolution").is_none());
    assert_eq!(snap["evolution"], json!({}));
    assert_eq!(model.evolution_path(root).unwrap(), old.join("lora"));
    assert_eq!(
        fs::read_to_string(old.join("pipeline.db")).unwrap(),
        "original"
    );
    for field in ["teacher", "student"] {
        let action = json!({"kind":"enable","target":root,"mps":false,field:"/other"});
        assert!(serde_json::from_value::<EvolutionAction>(action).is_err());
    }
}
