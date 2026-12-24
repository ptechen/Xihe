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
