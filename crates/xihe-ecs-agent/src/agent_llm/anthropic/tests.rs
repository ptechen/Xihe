use super::*;
use crate::agent_llm::{
    ChatMessage, FinishReason, TokenUsage, ToolCall, ToolChoice, ToolDescriptor, collect_stream,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

fn request() -> GenerationRequest {
    GenerationRequest::new("")
        .with_system("职责")
        .with_user("问题")
}

#[test]
fn request_uses_native_messages_and_groups_parallel_results() {
    let config = AnthropicConfig::new("default").with_prompt_cache(true);
    let mut req = request()
        .with_system("补充")
        .with_max_tokens(42)
        .with_message(ChatMessage::assistant("查询").with_tool_calls(vec![
            ToolCall::new("a", "lookup", json!({"key":"A"})),
            ToolCall::new("b", "lookup", json!({"key":"B"})),
        ]))
        .with_message(ChatMessage::tool_result("b", json!("B")))
        .with_message(ChatMessage::tool_result("a", json!("A")))
        .with_tool(ToolDescriptor::new("lookup", "查询").with_required_string("key", "主键"))
        .with_tool_choice(ToolChoice::Only("lookup".into()));
    req.model = "chosen".into();
    req.params.stop.push("done".into());
    let body = wire::encode(&req, &config, true).unwrap();
    assert_eq!(body["model"], "chosen");
    assert_eq!(body["max_tokens"], 42);
    assert_eq!(body["system"], "职责\n\n补充");
    assert_eq!(body["cache_control"], json!({"type":"ephemeral"}));
    assert_eq!(body["tool_choice"], json!({"type":"tool","name":"lookup"}));
    assert_eq!(body["tools"][0]["input_schema"]["required"][0], "key");
    assert_eq!(body["messages"][1]["content"][2]["input"]["key"], "B");
    assert_eq!(body["messages"][2]["role"], "user");
    assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "b");
    assert_eq!(body["messages"][2]["content"][1]["tool_use_id"], "a");
    assert_eq!(body["stop_sequences"], json!(["done"]));
    assert!(body.get("temperature").is_none());
    for (choice, expected) in [
        (ToolChoice::None, "none"),
        (ToolChoice::Auto, "auto"),
        (ToolChoice::Required, "any"),
    ] {
        req.tool_choice = choice;
        assert_eq!(
            wire::encode(&req, &config, false).unwrap()["tool_choice"]["type"],
            expected
        );
    }
    req.messages.pop();
    assert!(wire::encode(&req, &config, false).is_err());
}

#[test]
fn rejected_or_truncated_tool_requests_never_dispatch() {
    let mut value = json!({"model":"m","stop_reason":"max_tokens","content":[{"type":"tool_use","id":"1","name":"read","input":{}}]});
    assert!(wire::decode(value.clone()).is_err());
    value["stop_reason"] = json!("tool_use");
    value["content"][0]["input"] = json!("broken");
    assert!(wire::decode(value.clone()).is_err());
    value["content"] = json!([{"type":"text","text":"answer"}]);
    value["stop_reason"] = json!("refusal");
    assert_eq!(
        wire::decode(value).unwrap().finish_reason,
        Some(FinishReason::ContentFilter)
    );
}

#[test]
fn credentials_are_redacted_and_plain_http_is_local_only() {
    for addr in [
        "http://example.com/v1",
        "https://user:pass@example.org",
        "http://localhost:9/?token=secret",
        "file:///tmp/service",
    ] {
        assert!(
            AnthropicProvider::new(
                AnthropicConfig::new("a")
                    .with_base_url(addr)
                    .with_api_key("secret")
            )
            .is_err()
        );
    }
    assert!(AnthropicProvider::new(AnthropicConfig::new("a")).is_err());
    let mut cfg = AnthropicConfig::new("a").with_api_key("not-a-real-key");
    assert!(!format!("{cfg:?}").contains("not-a-real-key"));
    cfg.version = "2026-10-21".into();
    let body = wire::encode(&request().deterministic(), &cfg, false).unwrap();
    assert!(body.get("temperature").is_none() && body.get("cache_control").is_none());
    for base in [
        "https://example.org/gateway",
        "https://example.org/gateway/v1/",
        "https://example.org/gateway/v1/messages",
    ] {
        let p = AnthropicProvider::new(cfg.clone().with_base_url(base)).unwrap();
        assert_eq!(p.url.as_str(), "https://example.org/gateway/v1/messages");
    }
}

async fn server(replies: Vec<String>) -> (String, JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let thread = tokio::spawn(async move {
        let mut requests = vec![];
        for reply in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0; 8192];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                assert_ne!(n, 0);
                raw.extend_from_slice(&buf[..n]);
                let Some(idx) = raw.windows(4).position(|s| s == b"\r\n\r\n") else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&raw[..idx]).to_lowercase();
                let len = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap_or("0")
                    .parse::<usize>()
                    .unwrap();
                if raw.len() >= idx + 4 + len {
                    requests.push((
                        headers,
                        if len == 0 {
                            Value::Null
                        } else {
                            serde_json::from_slice(&raw[idx + 4..]).unwrap()
                        },
                    ));
                    break;
                }
            }
            let data = reply.as_bytes();
            let mid = data.iter().position(|b| *b >= 128).unwrap_or(0) + 1;
            socket.write_all(&data[..mid]).await.unwrap();
            tokio::task::yield_now().await;
            let _ = socket.write_all(&data[mid..]).await;
        }
        requests
    });
    (url, thread)
}

fn http(body: Value) -> String {
    format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{body}")
}

#[tokio::test]
async fn react_sends_native_tool_results_back_to_the_same_provider() {
    use crate::{
        agent::{EchoTool, LlmService, React, ReactAgent, ToolRegistry},
        ecs_core::World,
        ecs_schedule::{System, SystemContext, WorldHandle},
    };
    let replies = vec![
        http(
            json!({"type":"message","model":"m","content":[{"type":"tool_use","id":"toolu_1","name":"echo","input":{"text":"hello"}}],"stop_reason":"tool_use","usage":{"input_tokens":5,"output_tokens":2}}),
        ),
        http(
            json!({"type":"message","model":"m","content":[{"type":"text","text":"回声"},{"type":"text","text":"成功"}],"stop_reason":"end_turn","usage":{"input_tokens":7,"output_tokens":1}}),
        ),
    ];
    let (url, requests) = server(replies).await;
    let provider = AnthropicProvider::new(
        AnthropicConfig::new("m")
            .with_base_url(url)
            .with_api_key("fake"),
    )
    .unwrap();
    let mut world = World::new();
    let mut tools = ToolRegistry::default();
    tools.register(EchoTool);
    world.insert_resource(tools);
    world.insert_resource(LlmService::from_provider(provider));
    let entity = world.spawn_with((ReactAgent::new("test", "rules").ask("echo hello"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    tokio::time::timeout(Duration::from_secs(5), React::new().run(ctx.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ctx.world
            .read()
            .await
            .get::<ReactAgent>(entity)
            .unwrap()
            .answer(),
        Some("回声成功")
    );
    let calls = requests.await.unwrap();
    assert!(calls[0].0.starts_with("post /v1/messages "));
    assert!(calls[0].0.contains("x-api-key: fake") && !calls[0].0.contains("authorization:"));
    assert_eq!(calls[0].1["tools"][0]["name"], "echo");
    let results = calls[1].1["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(results["content"][0]["tool_use_id"], "toolu_1");
    assert!(
        results["content"][0]["content"]
            .as_str()
            .unwrap()
            .contains("hello")
    );
}

fn sse(events: &[Value]) -> String {
    let mut raw = String::from(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n: heartbeat\r\n\r\n",
    );
    for event in events {
        raw.push_str(&format!(
            "event: {}\r\ndata: {event}\r\n\r\n",
            event["type"].as_str().unwrap()
        ));
    }
    raw
}
fn stream_events() -> Vec<Value> {
    vec![
        json!({"type":"message_start","message":{"model":"served","usage":{"input_tokens":10,"output_tokens":1,"cache_creation_input_tokens":15,"cache_read_input_tokens":50}}}),
        json!({"type":"ping"}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"你好"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"id":"toolu_2","type":"tool_use","name":"echo","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"text\":"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"world\"}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ]
}

#[tokio::test]
async fn native_stream_merges_fragmented_tools_and_usage_once() {
    let (url, calls) = server(vec![sse(&stream_events())]).await;
    let p = AnthropicProvider::new(
        AnthropicConfig::new("m")
            .with_base_url(url)
            .with_auth_token("fake-token"),
    )
    .unwrap();
    let response = collect_stream(p.stream(&request()).await.unwrap())
        .await
        .unwrap();
    assert_eq!(response.content, "你好");
    assert_eq!(response.model, "served");
    assert_eq!(response.usage, TokenUsage::new(75, 5));
    assert_eq!(
        response.tool_calls[0].string_argument("text"),
        Some("world")
    );
    assert_eq!(response.finish_reason, Some(FinishReason::ToolCalls));
    let call = &calls.await.unwrap()[0];
    assert!(call.0.contains("anthropic-version: 2023-06-01"));
    assert!(call.0.contains("authorization: bearer fake-token") && !call.0.contains("x-api-key:"));
    assert_eq!(call.1["stream"], true);
    assert!(call.1.get("stream_options").is_none());
}

#[tokio::test]
async fn incomplete_and_malformed_streams_fail_without_releasing_calls() {
    use futures::StreamExt;
    let events = stream_events();
    let mut bad = events.clone();
    bad.remove(7);
    for body in [sse(&events[..7]), sse(&events[..10]), sse(&bad)] {
        let (url, _) = server(vec![body]).await;
        let p = AnthropicProvider::new(AnthropicConfig::new("m").with_base_url(url)).unwrap();
        let mut stream = p.stream(&request()).await.unwrap();
        let mut error = false;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => assert!(chunk.tool_calls.is_empty() && !chunk.is_last()),
                Err(e) => {
                    assert_eq!(e.kind(), "decode");
                    error = true;
                }
            }
        }
        assert!(error);
    }
}

#[tokio::test]
async fn status_and_sse_errors_are_classified_without_echoing_secrets() {
    let (url,_)=server(vec![
        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3\r\nConnection: close\r\n\r\n".into(),
        sse(&[json!({"type":"error","error":{"type":"overloaded_error","message":"do not echo"}})]),
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:1\r\nConnection: close\r\n\r\n".into()
    ]).await;
    let p = AnthropicProvider::new(AnthropicConfig::new("m").with_base_url(url)).unwrap();
    let e = p.generate(&request()).await.unwrap_err();
    assert_eq!(e.retry_after(), Some(Duration::from_secs(3)));
    let e = collect_stream(p.stream(&request()).await.unwrap())
        .await
        .unwrap_err();
    assert!(e.is_retryable() && !e.to_string().contains("do not echo"));
    assert!(matches!(
        p.generate(&request()).await,
        Err(LlmError::Api { status: 307, .. })
    ));
}

#[tokio::test]
async fn model_discovery_uses_the_same_prefix_and_authorization() {
    let (url, calls) = server(vec![http(json!({"data":[{"id":"a"},{"id":"b"}]}))]).await;
    let config = AnthropicConfig::new("m")
        .with_base_url(format!("{url}/proxy/v1/"))
        .with_api_key("fake");
    let models = AnthropicProvider::new(config)
        .unwrap()
        .list_models()
        .await
        .unwrap();
    assert_eq!(models, ["a", "b"]);
    let headers = &calls.await.unwrap()[0].0;
    assert!(headers.starts_with("get /proxy/v1/models ") && headers.contains("x-api-key: fake"));
}

#[test]
fn nonstreamed_usage_includes_cached_input_and_ignores_hidden_text() {
    let value = json!({
        "model":"m","stop_reason":"end_turn",
        "content":[{"type":"thinking","thinking":"internal"},{"type":"text","text":"visible"}],
        "usage":{"input_tokens":2,"cache_creation_input_tokens":20,"cache_read_input_tokens":4,"output_tokens":12}
    });
    let result = wire::decode(value).unwrap();
    assert_eq!(result.usage, TokenUsage::new(26, 12));
    assert_eq!(result.content, "visible");
}
