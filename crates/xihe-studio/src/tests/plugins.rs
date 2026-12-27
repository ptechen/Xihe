use super::*;

#[tokio::test]
async fn isolation_and_skill_files() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Workspace::open(dir.path().join("app")).unwrap());
    let source = dir.path().join("content");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("SKILL.md"),"---\nname: my-skill\ndescription: hello\nmetadata: {\"openclaw\":{\"requires\":{\"bins\":[\"not-a-real-application-995\"]}}}\n---\nsample").unwrap();
    let install = |s: &str| Request::Install {
        source: s.into(),
        plugin: false,
        trusted: true,
        icon: None,
    };
    let mut install_req = install(source.to_str().unwrap());
    let response = host.dispatch(install_req.clone()).await.unwrap();
    let snap: Snapshot = serde_json::from_value(response).unwrap();
    let addon = &snap.data.addons[0];
    assert_eq!(addon.missing.len(), 1);
    assert!(
        host.dispatch(Request::Toggle {
            agent: "main".into(),
            id: addon.id.clone(),
            enable: true
        })
        .await
        .is_err()
    );
    assert!(host.dispatch(install_req.clone()).await.is_err());
    if let Request::Install { source, .. } = &mut install_req {
        *source = "--bad".into()
    }
    assert!(host.dispatch(install_req).await.is_err());
    assert!(host.dispatch(install("npm:untrusted")).await.is_err());
    host.dispatch(Request::Delete {
        kind: "addon".into(),
        id: addon.id.clone(),
    })
    .await
    .unwrap();
    assert!(source.join("SKILL.md").exists());
    fs::write(
        source.join("SKILL.md"),
        "---\nname: my-skill\ndescription: hello\n---\nsample",
    )
    .unwrap();
    fs::write(source.join("guide.txt"), "guide").unwrap();
    let response = host
        .dispatch(install(source.to_str().unwrap()))
        .await
        .unwrap();
    let snap: Snapshot = serde_json::from_value(response).unwrap();
    let mut tools = Toolbox::default();
    let addon = &snap.data.addons[0];
    tools
        .activate(
            &Market::new(dir.path().join("app")),
            addon,
            &addon.index[0],
            true,
            true,
        )
        .unwrap();
    let read = |name: &str| {
        ToolCall::new(
            "id",
            "read_skill_file",
            json!({"skill":"my-skill","path":name}),
        )
    };
    assert_eq!(tools.execute(&read("guide.txt")).await.unwrap(), "guide");
    assert!(tools.execute(&read("../location")).await.is_err());
    assert!(tools.execute(&read("/etc/hosts")).await.is_err());
}

#[tokio::test]
async fn agent_model_plugin_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", addr.local_addr().unwrap());
    let key = "xihe-private-credential";
    let req = Request::SaveModel {
        model: Model {
            name: "test".into(),
            base,
            ..Default::default()
        },
        key: key.into(),
    };
    host.dispatch(req).await.unwrap();
    for (source, plugin) in [("xihe:review", false), ("xihe:clock", true)] {
        let result = host
            .dispatch(Request::Install {
                source: source.into(),
                plugin,
                trusted: true,
                icon: None,
            })
            .await
            .unwrap();
        let snap: Snapshot = serde_json::from_value(result).unwrap();
        let a = snap.data.addons.last().unwrap();
        assert!(!snap.data.agents[0].addons.contains(&a.id));
        host.dispatch(Request::Toggle {
            agent: "main".into(),
            id: a.id.clone(),
            enable: true,
        })
        .await
        .unwrap();
    }
    let server = tokio::spawn(async move {
        for step in 0..2 {
            let (mut conn, _) = addr.accept().await.unwrap();
            let body = read_request(&mut conn).await;
            assert!(
                !body["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("待评审")
            );
            assert!(body["tools"].to_string().contains("world_clock"));
            let msg = if step == 0 {
                json!({"role":"assistant","content":"","tool_calls":[{"id":"call_one","type":"function","function":{"name":"world_clock","arguments":"{}"}}]})
            } else {
                let result = body["messages"].as_array().unwrap().last().unwrap();
                assert_eq!(result["role"], "tool");
                assert_eq!(result["tool_call_id"], "call_one");
                assert!(result["content"].as_str().unwrap().contains('年'));
                json!({"role":"assistant","content":"已查询"})
            };
            let body=json!({"model":"test","choices":[{"index":0,"message":msg,"finish_reason":if step==0{"tool_calls"}else{"stop"}}]}).to_string();
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    let id = send_with_approvals(&host, "main", "time?", &["world_clock"]).await;
    let snap = host.dispatch(Request::Load).await.unwrap();
    assert_eq!(
        snap["data"]["rooms"][0]["turns"][0]["answer"], "已查询",
        "{snap}"
    );
    server.await.unwrap();
    assert!(!snap.to_string().contains(key));
    assert!(!host.persisted().to_string().contains(key));
    drop(host);
    let restart = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let snap = restart
        .dispatch(Request::Review {
            room: id.clone(),
            index: 0,
            review: Review::Helpful,
        })
        .await
        .unwrap();
    assert_eq!(
        snap["learning"]["main"]["entries"][0]["tools"],
        json!(["world_clock"])
    );
    assert_eq!(snap["learning"]["main"]["accepted"], 1);
    assert!(
        restart
            .dispatch(Request::Send {
                mode: Default::default(),
                agent: "main".into(),
                room: id,
                text: "again".into()
            })
            .await
            .is_err()
    );
}

#[tokio::test]
async fn bundles_are_data_only_and_path_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = Arc::new(Workspace::open(root.join("workspace")).unwrap());
    let package = root.join("sample");
    let file = package.join("skills/brief");
    fs::create_dir_all(&file).unwrap();
    fs::write(file.join("SKILL.md"),"---\nname: brief\ndescription: brief text\ndisable-model-invocation: true\n---\nexplicit only").unwrap();
    fs::write(
        package.join("plugin.json"),
        r#"{"name":"sample","skills":"./skills"}"#,
    )
    .unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"openclaw":{"extensions":["./missing.js"]}}"#,
    )
    .unwrap();
    let request = Request::Install {
        plugin: true,
        source: package.display().to_string(),
        trusted: true,
        icon: None,
    };
    let snapshot: Snapshot =
        serde_json::from_value(app.dispatch(request.clone()).await.unwrap()).unwrap();
    let addon = snapshot.data.addons[0].clone();
    assert_eq!(addon.skills, ["brief"]);
    let market = Market::new(root.join("workspace"));
    use crate::workspace::{Recall, SkillCatalog};
    let prompt = |query: &str| {
        let catalog = SkillCatalog::build(Desk::default(), [&addon], query).unwrap();
        catalog
            .resolve(
                query,
                &mut Turn::default(),
                &Default::default(),
                &market,
                &mut Toolbox::default(),
                true,
            )
            .unwrap()
    };
    assert!(prompt("hello").is_empty());
    assert!(prompt("/brief hello").contains("explicit only"));
    fs::write(
        package.join("plugin.json"),
        r#"{"name":"sample","skills":["../workspace"]}"#,
    )
    .unwrap();
    assert!(
        app.dispatch(request)
            .await
            .unwrap_err()
            .contains("超出安装目录")
    );
}

#[tokio::test]
async fn prefer_built_entry_and_flag_gateway_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Workspace::open(dir.path().join("store")).unwrap());
    let src = dir.path().join("bundle");
    fs::create_dir_all(src.join("dist")).unwrap();
    fs::write(src.join("openclaw.plugin.json"),r#"{"id":"gw","configSchema":{"type":"object"},"contracts":{"decisionProviders":["external"]}}"#).unwrap();
    fs::write(
        src.join("package.json"),
        r#"{"openclaw":{"extensions":["./src.ts"],"runtimeExtensions":["./dist/main.js"]}}"#,
    )
    .unwrap();
    fs::write(
        src.join("dist/main.js"),
        "throw Error('must not load during install')",
    )
    .unwrap();
    let snap: Snapshot = serde_json::from_value(
        host.dispatch(Request::Install {
            source: src.display().to_string(),
            plugin: true,
            trusted: true,
            icon: None,
        })
        .await
        .unwrap(),
    )
    .unwrap();
    let addon = &snap.data.addons[0];
    assert!(addon.missing[0].contains("Gateway"));
    assert!(
        host.dispatch(Request::Toggle {
            agent: "main".into(),
            id: addon.id.clone(),
            enable: true
        })
        .await
        .is_err()
    );
}
