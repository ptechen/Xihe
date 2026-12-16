//! 通过回环 HTTP 服务验证桌面引擎的模型切换、流式工具审批及跨网络帧的中文。

use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use xihe::agent::Decision;
use xihe_desktop::config::{ModelConfig, ModelMode};
use xihe_desktop::engine::{self, EngineHandle, TerminalLink, UiCommand, UiEvent};

async fn request(listener: &TcpListener) -> (TcpStream, Value) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1\r\n");
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        assert!(!lower.starts_with("authorization:"));
        if let Some(value) = lower.strip_prefix("content-length:") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["model"], "local-test");
    assert_eq!(body["stream"], true);
    assert!(!body.to_string().contains("demo-only"));
    (reader.into_inner(), body)
}

const HEAD: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

async fn serve(listener: TcpListener) {
    let (mut socket, body) = request(&listener).await;
    assert!(body.to_string().contains("new-task"));
    socket.write_all(HEAD.as_bytes()).await.unwrap();
    for delta in [
        json!({"tool_calls":[{"id":"abc","index":0,"function":{"name":"run_command","arguments":"{\"command\":"}}]}),
        json!({"tool_calls":[{"index":0,"function":{"arguments":"\"echo test\"}"}}]}),
    ] {
        let event = json!({"choices":[{"delta": delta}]});
        socket
            .write_all(format!("data: {event}\n\n").as_bytes())
            .await
            .unwrap();
    }
    socket.write_all(b"data: [DONE]\n\n").await.unwrap();
    drop(socket);

    let (mut socket, body) = request(&listener).await;
    assert!(
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["tool_call_id"] == "abc")
    );
    let payload = format!(
        "{HEAD}data: {{\"choices\":[{{\"delta\":{{\"content\":\"羲和\"}}}}]}}\n\ndata: [DONE]\n\n"
    );
    let split = payload.find('羲').unwrap() + 1;
    socket
        .write_all(&payload.as_bytes()[..split])
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    socket
        .write_all(&payload.as_bytes()[split..])
        .await
        .unwrap();
}

async fn event(engine: &mut EngineHandle) -> UiEvent {
    loop {
        let e = engine.events.recv().await.expect("engine closed");
        match e {
            UiEvent::Status { .. } | UiEvent::Stream { .. } => continue,
            _ => return e,
        }
    }
}

#[tokio::test]
async fn local_server_without_a_key_receives_only_the_new_conversation() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = ModelConfig {
            mode: ModelMode::Local,
            api_key: String::new(),
            model: "local-test".into(),
            base_url: format!("http://{}/v1/", listener.local_addr().unwrap()),
        };
        let server = tokio::spawn(serve(listener));
        let (_tx, blocks) = tokio::sync::watch::channel(Arc::new(Vec::new()));
        let mut engine = engine::spawn(
            ModelConfig::default(),
            None,
            TerminalLink {
                writer: xihe_desktop::pty::PtyWriter::new(Box::new(std::io::sink())),
                blocks,
            },
        );
        let tx = engine.commands.clone();
        tx.send(UiCommand::Ask("demo-only".into())).unwrap();
        let UiEvent::ApprovalNeeded { id, .. } = event(&mut engine).await else {
            panic!("missing demo approval")
        };
        tx.send(UiCommand::Cancel).unwrap();
        assert!(matches!(
            event(&mut engine).await,
            UiEvent::EpisodeDone { .. }
        ));
        tx.send(UiCommand::Reconfigure(config)).unwrap();
        tx.send(UiCommand::Ask("new-task".into())).unwrap();
        let approval = event(&mut engine).await;
        let UiEvent::ApprovalNeeded { id: next, call, .. } = approval else {
            panic!("{approval:?}")
        };
        assert_ne!(id, next);
        assert_eq!(call.arguments["command"], "echo test");
        tx.send(UiCommand::Decide {
            id: next,
            decision: Decision::reject("declined"),
        })
        .unwrap();
        let answer = event(&mut engine).await;
        assert!(
            matches!(&answer, UiEvent::Answer { text, .. } if text == "羲和"),
            "{answer:?}"
        );
        assert!(matches!(
            event(&mut engine).await,
            UiEvent::EpisodeDone { .. }
        ));
        server.await.unwrap();
    })
    .await
    .expect("local test timed out");
}

#[tokio::test]
async fn redirected_local_request_cannot_forward_chat_to_another_endpoint() {
    use xihe::agent_llm::{GenerationRequest, OpenAiConfig, OpenAiProvider, Provider};
    let endpoint = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = other.local_addr().unwrap();
    let base = format!("http://{}/v1", endpoint.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = request(&endpoint).await;
        let redirect = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/v1/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(redirect.as_bytes()).await.unwrap();
    });
    let provider = OpenAiProvider::fixed_endpoint(
        OpenAiConfig {
            base_url: base,
            api_key: None,
            model: "local-test".into(),
            timeout: Duration::from_secs(2),
            headers: vec![],
        },
        true,
    )
    .unwrap();
    let req = GenerationRequest::new("local-test").with_user("private message");
    tokio::select! {
        _ = other.accept() => panic!("unexpected redirect"),
        result = provider.stream(&req) => assert!(matches!(result, Err(error) if error.to_string().contains("307"))),
    }
    server.await.unwrap();
}
