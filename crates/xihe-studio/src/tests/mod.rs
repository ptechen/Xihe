mod feedback;
mod market;
mod plugins;
mod training;

use super::*;
use crate::{
    extensions::{Market, Packages, Toolbox},
    shared::*,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::{
    fs,
    io::{BufRead, Write},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xihe_ecs_agent::agent_llm::ToolCall;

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
