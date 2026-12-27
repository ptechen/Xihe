use super::*;
use crate::{
    extensions::{Market, Packages, Toolbox},
    shared::*,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, Write},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xihe_ecs_agent::agent_llm::ToolCall;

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

pub(crate) async fn read_request(conn: &mut tokio::net::TcpStream) -> Value {
    let mut data = vec![];
    loop {
        let mut chunk = [0; 4096];
        let n = conn.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        data.extend_from_slice(&chunk[..n]);
        if let Some(index) = data.windows(4).position(|w| w == b"\r\n\r\n")
            && let Ok(v) = serde_json::from_slice(&data[index + 4..])
        {
            return v;
        }
    }
}

pub(crate) async fn send_and_wait(host: &Arc<Workspace>, agent: &str, text: &str) -> String {
    send_in_room_and_wait(host, agent, "", text, &[]).await
}

pub(crate) async fn send_with_approvals(
    host: &Arc<Workspace>,
    agent: &str,
    text: &str,
    expected: &[&str],
) -> String {
    send_in_room_and_wait(host, agent, "", text, expected).await
}

async fn send_in_room_and_wait(
    host: &Arc<Workspace>,
    agent: &str,
    room: &str,
    text: &str,
    expected: &[&str],
) -> String {
    let id = host
        .dispatch(Request::Send {
            mode: Default::default(),
            agent: agent.into(),
            room: room.into(),
            text: text.into(),
        })
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    let mut approvals = expected.iter();
    for _ in 0..200 {
        let status = host
            .dispatch(Request::Status { room: id.clone() })
            .await
            .unwrap();
        if status.is_null() {
            assert_eq!(approvals.len(), 0, "missing approvals");
            return id;
        }
        if !expected.is_empty()
            && let Some(prompt) = status["approval"]["id"].as_str()
        {
            assert_eq!(
                status["approval"]["name"],
                *approvals.next().expect("unexpected approval")
            );
            host.dispatch(Request::DecideMcp {
                room: id.clone(),
                id: prompt.into(),
                allow: true,
                remember: false,
            })
            .await
            .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for reply");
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
#[ignore = "uses live ClawHub and the locally installed OpenClaw CLI"]
async fn live_registry() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("packages")).unwrap();
    let market = Market::new(dir.path().into());
    for plugin in [false, true] {
        let list = market.search(plugin, "weather", None).await.unwrap().items;
        assert!(!list.is_empty());
        println!("{} {}", list.len(), list[0].source);
    }
    let installed = market
        .install("@steipete/weather", false, true)
        .await
        .unwrap();
    assert_eq!(installed.addon.skills, ["weather"]);
}

// Test-only IPC for the browser harness. Never compiled into shipping binaries.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "stdio harness for scripts/ui.cjs"]
async fn stdio() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let mut stdout = std::io::stdout();
    for line in std::io::stdin()
        .lock()
        .lines()
        .map_while(std::result::Result::ok)
    {
        let req = serde_json::from_str(&line).unwrap();
        let response = host.dispatch(req).await;
        writeln!(stdout, "XIHE {}", serde_json::to_string(&response).unwrap()).unwrap();
        stdout.flush().unwrap();
    }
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
#[ignore = "requires the macOS OpenClaw SDK and Node.js"]
async fn official_sdk_tool() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("package");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("openclaw.plugin.json"),
        r#"{"id":"xihe-echo","configSchema":{"type":"object"}}"#,
    )
    .unwrap();
    fs::write(
        src.join("package.json"),
        r#"{"type":"module","openclaw":{"extensions":["./entry.ts"]}}"#,
    )
    .unwrap();
    fs::write(
        src.join("entry.ts"),
        r#"
        import {defineToolPlugin} from "openclaw/plugin-sdk/tool-plugin";
        import {Type} from "typebox";
        export default defineToolPlugin({
            id:"xihe-echo",name:"Xihe tool",
            tools:tool=>[tool({name:"echo",label:"Echo",description:"Return text",
                parameters:Type.Object({text:Type.String()}),
                execute:async({text}:{text:string})=>({text})})]
        });"#,
    )
    .unwrap();
    let host = Arc::new(Workspace::open(dir.path().join("workspace")).unwrap());
    let request = Request::Install {
        plugin: true,
        source: src.display().to_string(),
        trusted: true,
        icon: None,
    };
    let snap: Snapshot = serde_json::from_value(host.dispatch(request).await.unwrap()).unwrap();
    let addon = &snap.data.addons[0];
    let snap = host
        .dispatch(Request::Toggle {
            agent: "main".into(),
            id: addon.id.clone(),
            enable: true,
        })
        .await
        .unwrap();
    assert_eq!(
        snap["data"]["agents"][0]["bindings"][&addon.id]["registered"],
        json!(["echo"])
    );
    let market = Market::new(dir.path().join("workspace"));
    let tools = Toolbox::load(&market, &[(addon.clone(), json!({}))], "main")
        .await
        .unwrap();
    let response = tools
        .execute(&ToolCall::new("123", "echo", json!({"text":"hello"})))
        .await
        .unwrap();
    assert!(response.as_str().unwrap().contains("hello"));
}

#[tokio::test]
#[ignore = "downloads the official ClawHub Lobster plugin and runs a fixed, local echo pipeline"]
async fn live_clawhub_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let host = Arc::new(Workspace::open(root.clone()).unwrap());
    let request = Request::Install {
        source: "@openclaw/lobster".into(),
        plugin: true,
        trusted: true,
        icon: None,
    };
    let snap: Snapshot = serde_json::from_value(host.dispatch(request).await.unwrap()).unwrap();
    let addon = snap.data.addons[0].clone();
    assert_eq!(addon.tools, ["lobster"]);
    host.dispatch(Request::Toggle {
        agent: "main".into(),
        id: addon.id.clone(),
        enable: true,
    })
    .await
    .unwrap();
    let tools = Toolbox::load(&Market::new(root), &[(addon, json!({}))], "main")
        .await
        .unwrap();
    let result = tools
        .execute(&ToolCall::new(
            "test",
            "lobster",
            json!({"action":"run","pipeline":"exec --json /bin/echo 1729 | json"}),
        ))
        .await
        .unwrap();
    let v: Value = serde_json::from_str(result.as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["output"].to_string().contains("1729"), "{v}");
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

#[test]
fn glimmer_accepts_only_the_matching_trainable_release() {
    use crate::evolution::TrainingTarget;
    let model = Model {
        name: "glimmer_1_5".into(),
        base: "http://127.0.0.1:8000/v1".into(),
        ..Default::default()
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.to_str().unwrap();
    let bind = || model.bind_weights(path, false);
    fs::write(dir.join("model.pte"), []).unwrap();
    assert!(bind().unwrap_err().contains("推理文件"));
    fs::remove_file(dir.join("model.pte")).unwrap();
    for file in ["tokenizer.json", "config.json", "chat_template.jinja"] {
        fs::write(dir.join(file), "{}").unwrap();
    }
    let index = json!({"weight_map":{"model.embed_tokens":"part1.safetensors","lm_head":"part2.safetensors"}});
    fs::write(dir.join("model.safetensors.index.json"), index.to_string()).unwrap();
    fs::write(dir.join("part1.safetensors"), []).unwrap();
    assert!(bind().unwrap_err().contains("part2.safetensors"));
    fs::write(dir.join("part2.safetensors"), []).unwrap();
    assert!(bind().unwrap_err().contains("BF16"));
    let mut cfg = json!({"model_type":"muse_glimmer","dtype":"bfloat16",
        "text_config":{"num_hidden_layers":52,"hidden_size":6656,"vocab_size":202048,
        "max_position_embeddings":131072}});
    fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    assert!(bind().is_err());
    cfg["text_config"]["max_position_embeddings"] = json!(1048576);
    fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    let bound = bind().unwrap();
    assert!(bound.glimmer);
    assert_eq!(bound.target, dir.canonicalize().unwrap().to_string_lossy());
    let other = Model {
        name: "unrelated".into(),
        ..model
    };
    assert!(other.bind_weights(path, false).is_err());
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

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "set XIHE_UPDATE_ASSETS to a newer signed release directory"]
fn signed_desktop_update() {
    use tauri_plugin_updater::UpdaterExt;

    let assets = std::path::PathBuf::from(std::env::var_os("XIHE_UPDATE_ASSETS").unwrap());
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(assets.join("latest.json")).unwrap()).unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    *context.config_mut() = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Xihe.app");
    let binary = bundle.join("Contents/MacOS/xihe-app");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, b"old").unwrap();
    let updater = app
        .updater_builder()
        .executable_path(&binary)
        .build()
        .unwrap();
    let update = updater.restore_update(manifest.clone()).unwrap().unwrap();
    let name = update
        .download_url
        .path_segments()
        .unwrap()
        .next_back()
        .unwrap();
    assert_eq!(name, "Xihe-macOS-arm64.app.tar.gz");
    let mut package = fs::read(assets.join(name)).unwrap();

    manifest["version"] = json!(update.current_version);
    assert!(updater.restore_update(manifest.clone()).unwrap().is_none());
    manifest["version"] = json!("9999.0.0");
    let mismatch = updater.restore_update(manifest).unwrap().unwrap();
    assert!(matches!(
        mismatch.install(&package),
        Err(tauri_plugin_updater::Error::SignedVersionMismatch { .. })
    ));
    package[0] ^= 1;
    assert!(update.install(&package).is_err());
    assert_eq!(fs::read(&binary).unwrap(), b"old");

    package[0] ^= 1;
    update.install(&package).unwrap();
    assert!(
        std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(bundle)
            .status()
            .unwrap()
            .success()
    );
}
