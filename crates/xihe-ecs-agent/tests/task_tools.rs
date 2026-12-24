//! 外部进程、文件和 MCP 协议集成。
#![cfg(feature = "tasks")]
use serde_json::{Value, json};
use std::time::Duration;
use xihe_ecs_agent::{agent_llm::ToolCall, agent_tasks::*, *};
fn workspace() -> Workspace {
    Workspace::new(&serde_json::from_value(json!({
        "id":"x","object":"1","template":"a","family":"files","split":"discovery","question":"update",
        "tools":[],"files":{"a":"hello"},"writable":["a"]
    })).unwrap()).unwrap()
}
async fn execute(tools: &ToolRegistry, name: &str, args: Value) -> ToolOutcome {
    tools
        .execute(
            &ToolContext::new(Entity::from_raw(1, 1)),
            &ToolCall::new("1", name, args),
        )
        .await
        .unwrap()
}
#[tokio::test]
async fn registration_and_approval() {
    let w = workspace();
    let tools = w.tools();
    assert_eq!(
        execute(&tools, "search_files", json!({"query":"hello"}))
            .await
            .payload,
        json!(["a"])
    );
    let mut builder = AgentRuntime::configure(
        LlmService::from_provider(MockProvider::with_script([
            Reply::tool("write_file", json!({"path":"a","text":"forbidden"})),
            Reply::text("done"),
        ])),
        tools,
    );
    let id = builder
        .register(
            ReactAgent::new("worker", ""),
            Learning::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let mut rt = builder.build().await.unwrap();
    rt.submit(id, "update").unwrap();
    rt.run(3).await.unwrap();
    assert!(
        rt.app_mut()
            .world_mut()
            .get_mut::<ReactAgent>(id)
            .unwrap()
            .reject("no")
    );
    rt.run(4).await.unwrap();
    assert_eq!(w.read("a").unwrap(), "hello");
}
#[tokio::test]
async fn bridge_real_stdio_server() {
    let client = McpClient::connect(
        Program::new(
            env!("CARGO_BIN_EXE_xihe-mcp"),
            vec![],
            Duration::from_secs(5),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let mut tools = ToolRegistry::new();
    client
        .register(&mut tools, "xihe_validate_graph", "planner", true)
        .unwrap();
    assert!(
        client
            .register(&mut tools, "xihe_plan", "planner", false)
            .is_err()
    );
    client
        .register(&mut tools, "xihe_plan", "offer", false)
        .unwrap();
    assert!(tools.requires_approval("offer"));
    let args = json!({"nodes":[{"id":"b","after":["a"]},{"id":"a"}]});
    for _ in 0..2 {
        let r = execute(&tools, "planner", args.clone()).await;
        assert!(r.ok, "{}", r.text);
        assert_eq!(r.payload["order"], json!(["a", "b"]));
        assert_eq!(
            serde_json::from_str::<Value>(&r.text).unwrap()["order"],
            json!(["a", "b"])
        );
        assert!(!execute(&tools, "planner", json!({"nodes":[]})).await.ok);
        client.reconnect().await.unwrap();
    }
}
#[cfg(unix)]
#[tokio::test]
async fn command_does_not_accept_dynamic_arguments_and_expires() {
    let w = workspace();
    let mut tools = w.tools();
    let shell = Program::new(
        "/bin/sh",
        vec!["-c".into(), "printf test-case-42; exit 1".into()],
        Duration::from_secs(2),
    )
    .unwrap();
    tools.register(HostCommand::new("check", "diagnosis", shell, w.clone()));
    assert!(tools.requires_approval("check"));
    assert!(!execute(&tools, "check", json!({"args":"other"})).await.ok);
    assert!(execute(&tools, "check", json!({})).await.ok);
    assert_eq!(
        w.evidence().unwrap().receipts["check"],
        json!({"stdout":"test-case-42","exit":1})
    );
    let sleeper = Program::new("/bin/sleep", vec!["8".into()], Duration::from_millis(40)).unwrap();
    tools.register(HostCommand::new("check", "timeout", sleeper, w.clone()));
    assert!(!execute(&tools, "check", json!({})).await.ok);
    assert!(!w.evidence().unwrap().receipts.contains_key("check"));
}
#[tokio::test]
#[ignore = "requires XIHE_CHROME and internet"]
async fn real_web_tools() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let w = workspace();
    let mut tools = w.tools();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = server.accept().await {
            tokio::spawn(async move {
                let _ = stream.read(&mut [0; 2048]).await;
                let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body><script>document.body.innerText='version-'+(21*2)</script></body>").await;
            });
        }
    });
    tools.register(
        BrowserPage::new(
            std::env::var("XIHE_CHROME").unwrap(),
            "page",
            &url,
            w.clone(),
        )
        .unwrap(),
    );
    let r = execute(&tools, "page", json!({})).await;
    assert!(r.ok && r.text.contains("version-42"), "{}", r.text);
    tools.register(
        WebSearch::new("https://crates.io/api/v1/crates?per_page=2", "q", w.clone()).unwrap(),
    );
    let r = execute(&tools, "web_search", json!({"query":"tokio"})).await;
    assert!(
        r.ok && r.payload["crates"][0]["id"] == "tokio",
        "{}",
        r.text
    );
}

#[cfg(unix)]
#[tokio::test]
async fn paged_mcp_cancellation_closes_session_and_never_replays() {
    // 只模拟固定的握手和两页目录。收到工具调用后不回复，直到会话取消。
    let script = r#"
set -eu
read -r hello
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"capabilities":{"tools":{}},"protocolVersion":"2025-06-18"}}'
read -r initialized
read -r first
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[],"nextCursor":"page-2"}}'
read -r second
case "$second" in *'"cursor":"page-2"'*) ;; *) exit 1 ;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"slow","inputSchema":{"type":"object"}}]}}'
read -r call
exec /bin/sleep 60
"#;
    let client = McpClient::connect(
        Program::new(
            "/bin/sh",
            vec!["-c".into(), script.into()],
            Duration::from_secs(4),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let mut tools = ToolRegistry::new();
    client.register(&mut tools, "slow", "test", false).unwrap();
    let attempt = || {
        tokio::time::timeout(
            Duration::from_millis(100),
            execute(&tools, "test", json!({})),
        )
    };
    assert!(attempt().await.is_err());
    assert!(!attempt().await.unwrap().ok);
    client.reconnect().await.unwrap();
    assert!(attempt().await.is_err());
}

#[tokio::test]
async fn mcp_resource_and_prompt_are_explicit_grants_for_both_protocols() {
    for modern in [false, true] {
        let program = Program::new(
            env!("CARGO_BIN_EXE_xihe-mcp"),
            vec![],
            Duration::from_secs(5),
        )
        .unwrap();
        let client = if modern {
            McpClient::discover(program).await
        } else {
            McpClient::connect(program).await
        }
        .unwrap();
        assert_eq!(
            client.version(),
            if modern { "2026-07-28" } else { "2025-11-25" }
        );
        assert_eq!(client.descriptors().count(), 4);
        assert_eq!(client.items().count(), 6);
        client.ping().await.unwrap();
        let mut tools = ToolRegistry::default();
        client
            .register_item(
                &mut tools,
                McpKind::Resource,
                "xihe://planning/guide",
                "guide",
                false,
            )
            .unwrap();
        client
            .register_item(&mut tools, McpKind::Prompt, "plan_task", "prompt", false)
            .unwrap();
        assert!(
            client
                .register_item(
                    &mut tools,
                    McpKind::Resource,
                    "file:///other",
                    "other",
                    true
                )
                .is_err()
        );
        assert!(tools.requires_approval("guide"));
        let r = execute(&tools, "guide", json!({})).await;
        assert!(r.ok && r.text.contains("xihe_plan"));
        assert!(!execute(&tools, "guide", json!({"uri":"other"})).await.ok);
        assert!(!execute(&tools, "prompt", json!({})).await.ok);
        let prompt = execute(&tools, "prompt", json!({"goal":"test"})).await;
        assert!(prompt.ok && prompt.text.contains("test"));
        assert_eq!(prompt.payload["messages"][0]["role"], "user");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn mcp_interleaved_traffic_does_not_poison_session_or_bypass_grants() {
    let script = r#"
set -eu
read -r hello
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{"listChanged":true}}}}'
read -r ready
read -r list
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"x","inputSchema":{"type":"object"}}]}}'
read -r call
printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"ping"}'
read -r pong
case "$pong" in *'"result":{}'*) ;; *) exit 1 ;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"bad args"}}'
read -r call
printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":4,"progress":5,"total":7}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"image","mimeType":"image/png","data":"AQ=="},{"type":"audio","mimeType":"audio/wav","data":"Aw=="},{"type":"resource_link","uri":"file:///x"}],"structuredContent":{"n":1}}}'
read -r list
case "$list" in *tools/list*) ;; *) exit 1 ;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{"tools":[{"name":"x","inputSchema":{"type":"object"}},{"name":"extra","inputSchema":{"type":"object"}}]}}'
read -r call
printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
printf '%s\n' '{"jsonrpc":"2.0","id":6,"result":{"content":[],"structuredContent":{"answer":42}}}'
read -r list
printf '%s\n' '{"jsonrpc":"2.0","id":7,"result":{"tools":[{"name":"x","description":"changed","inputSchema":{"type":"object"}}]}}'
"#;
    let client = McpClient::connect(
        Program::new(
            "/bin/sh",
            vec!["-c".into(), script.into()],
            Duration::from_secs(4),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(client.version(), "2025-03-26");
    let mut tools = ToolRegistry::default();
    client.register(&mut tools, "x", "x", false).unwrap();
    let progress = client.progress();
    let call = || execute(&tools, "x", json!({}));
    assert!(call().await.text.contains("-32602"));
    let mixed = call().await;
    assert!(mixed.ok);
    assert_eq!(mixed.payload["content"].as_array().unwrap().len(), 3);
    assert_eq!(mixed.payload["structuredContent"]["n"], 1);
    assert_eq!(progress.borrow().total, Some(7.0));
    assert_eq!(call().await.payload["answer"], 42);
    assert!(!tools.contains("extra"));
    assert!(call().await.text.contains("catalog changed"));
}

#[test]
fn mcp_http_rejects_untrusted_routing_and_forbidden_headers() {
    let http = |url| McpHttp::new(url, Duration::from_secs(1));
    for url in [
        "http://example.com",
        "https://a:b@server/",
        "https://site/?key=1",
        "https://site/#fragment",
    ] {
        assert!(http(url).is_err());
    }
    for header in [
        "Host",
        "Mcp-Session-Id",
        "Content-Length",
        "X-Forwarded-Host",
        "Transfer-Encoding",
    ] {
        assert!(
            http("https://example.com/mcp")
                .unwrap()
                .with_header(header, "v")
                .is_err()
        );
    }
}

#[cfg(feature = "desk")]
#[tokio::test]
async fn mcp_http_tracks_session_streams_progress_and_answers_ping() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let pong = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let got = pong.clone();
    let end = closed.clone();
    let app=Router::new().route("/mcp",post(move |headers:HeaderMap,Json(v):Json<Value>|async move{
        assert_eq!(headers["authorization"],"Bearer test");
        if v["method"]=="initialize" {
            return ([("Mcp-Session-Id","testing")],Json(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}))).into_response()
        }
        assert_eq!(headers["mcp-session-id"],"testing");
        assert_eq!(headers["mcp-protocol-version"],"2025-06-18");
        match v["method"].as_str() {
            Some("notifications/initialized")=>StatusCode::ACCEPTED.into_response(),
            Some("tools/list")=>Json(json!({"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"x","inputSchema":{"type":"object"}}]}})).into_response(),
            Some("tools/call")=>{
                assert_eq!(v["params"]["_meta"]["progressToken"],3);
                let body=concat!(": keepalive\r\n\r\ndata: \r\n\r\n",
                    "data: {\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":\"background\"}\r\n\r\n",
                    "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{\"progressToken\":3,\"progress\":1}}\n\n",
                    "data: {\"jsonrpc\":\"2.0\",\"id\":3,\ndata: \"result\":{\"content\":[{\"type\":\"text\",\"text\":\"done\"}]}}\n\n");
                ([("content-type","text/event-stream; charset=utf-8")],body).into_response()
            }
            None=>{assert_eq!(v["id"],"background");assert_eq!(v["result"],json!({}));got.store(true,Ordering::Release);StatusCode::ACCEPTED.into_response()}
            _=>panic!("unexpected method")
        }
    }).delete(move|headers:HeaderMap|async move{
        assert_eq!(headers["mcp-session-id"],"testing");end.store(true,Ordering::Release);StatusCode::NO_CONTENT
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let http = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    {
        let client = McpClient::connect_http(
            McpHttp::new(&url, Duration::from_secs(4))
                .unwrap()
                .with_header("Authorization", "Bearer test")
                .unwrap(),
        )
        .await
        .unwrap();
        let mut tools = ToolRegistry::default();
        client.register(&mut tools, "x", "x", false).unwrap();
        let r = execute(&tools, "x", json!({})).await;
        assert!(r.ok && r.text == "done", "{}", r.text);
        assert_eq!(client.progress().borrow().progress, 1.0);
        assert!(pong.load(Ordering::Acquire));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while !closed.load(Ordering::Acquire) {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    http.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn mcp_idle_disconnect_rechecks_definition_before_a_fresh_call() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("calls");
    let script = r#"
set -eu
read -r hello
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
read -r ready
read -r first
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"one","inputSchema":{"type":"object"}}]}}'
read -r command
case "$command" in *ping*) exit 0 ;; esac
printf '%s\n' "$command" >> "$1"
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"ok"}]}}'
"#;
    let client = McpClient::connect(
        Program::new(
            "/bin/sh",
            vec![
                "-c".into(),
                script.into(),
                "test".into(),
                record.to_str().unwrap().into(),
            ],
            Duration::from_secs(3),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let mut tools = ToolRegistry::default();
    client.register(&mut tools, "one", "one", false).unwrap();
    assert!(client.check_idle(Duration::ZERO).await.unwrap());
    assert!(!record.exists());
    assert!(execute(&tools, "one", json!({})).await.ok);
    assert_eq!(std::fs::read_to_string(record).unwrap().lines().count(), 1);
}

#[cfg(feature = "desk")]
#[tokio::test]
async fn modern_http_negotiates_discovery_and_maps_only_valid_parameter_headers() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    let app=Router::new().route("/mcp",post(|headers:HeaderMap,Json(v):Json<Value>|async move{
        let method=v["method"].as_str().unwrap();
        if method=="initialize" {return StatusCode::BAD_REQUEST.into_response();}
        assert_eq!(headers["mcp-method"],method);
        assert_eq!(headers["mcp-protocol-version"],"2026-07-28");
        assert_eq!(v["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],"2026-07-28");
        let result=match method {
            "server/discover"=>json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}),
            "tools/list"=>json!({"resultType":"complete","tools":[
                {"name":"echo","inputSchema":{"type":"object","properties":{"query":{"type":"object","properties":{
                    "city":{"type":"string","x-mcp-header":"City"}
                }}}}},
                {"name":"invalid","inputSchema":{"type":"object","items":{"type":"string","x-mcp-header":"id"}}}
            ]}),
            "tools/call"=>{
                assert_eq!(headers["mcp-name"],"echo");
                assert_eq!(headers["mcp-param-city"],"=?base64?5LiK5rW3?=");
                json!({"resultType":"complete","content":[{"type":"text","text":"ok"}]})
            },
            _=>panic!("unexpected request")
        };
        Json(json!({"jsonrpc":"2.0","id":v["id"],"result":result})).into_response()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = McpClient::connect_http(McpHttp::new(&url, Duration::from_secs(4)).unwrap())
        .await
        .unwrap();
    assert_eq!(client.items().count(), 1);
    let mut tools = ToolRegistry::default();
    client.register(&mut tools, "echo", "echo", false).unwrap();
    assert_eq!(
        execute(&tools, "echo", json!({"query":{"city":"上海"}}))
            .await
            .text,
        "ok"
    );
    server.abort();
}
