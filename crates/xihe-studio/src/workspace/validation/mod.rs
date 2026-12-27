mod agents;
mod conversation;
mod knowledge;
mod migration;
mod permissions;
mod reviews;
mod schedules;

use super::*;
use crate::tests::{read_request, send_and_wait};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, task::JoinHandle};

pub(super) async fn fixture(
    replies: Vec<&'static str>,
) -> (tempfile::TempDir, JoinHandle<Vec<Value>>) {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(dir.path().join("library.json"), json!({
        "models":[{"id":"m","name":"demo","base":format!("http://{}/v1",listener.local_addr().unwrap())}],
        "agents":[{"id":"main","name":"主助手","model":"m","prompt":"整合建议"},
                  {"id":"peer","name":"复核员","model":"m","prompt":"核对假设"}]
    }).to_string()).unwrap();
    let server = tokio::spawn(async move {
        let mut requests = vec![];
        for content in replies {
            let (mut conn, _) = tokio::time::timeout(Duration::from_secs(8), listener.accept())
                .await
                .unwrap()
                .unwrap();
            requests.push(read_request(&mut conn).await);
            let body=json!({"model":"demo","choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}]}).to_string();
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (dir, server)
}
fn open(dir: &tempfile::TempDir) -> Arc<Workspace> {
    Arc::new(Workspace::open(dir.path().into()).unwrap())
}
fn desk(action: DeskAction) -> Request {
    Request::Desk {
        agent: "main".into(),
        model: "m".into(),
        action,
    }
}
fn review(room: String, review: Review) -> Request {
    Request::Review {
        room,
        index: 0,
        review,
    }
}

async fn wait_for_room(host: &Arc<Workspace>, room: &str) -> Turn {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let status = host
                .dispatch(Request::Status { room: room.into() })
                .await
                .unwrap();
            if status.is_null() {
                let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
                return snapshot
                    .data
                    .rooms
                    .iter()
                    .find(|r| r.id == room)
                    .unwrap()
                    .turns
                    .last()
                    .unwrap()
                    .clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}
