mod artifacts;
mod cancellation;
mod directory;
mod external;
mod mentions;
mod nested;
mod permissions;
mod results;

use super::*;
use crate::tests::read_request;
use std::time::Duration;
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

struct Studio {
    _dir: tempfile::TempDir,
    host: Arc<Workspace>,
    service: TcpListener,
}

impl Studio {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let service = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", service.local_addr().unwrap());
        let library = json!({
            "models":[{"id":"m","name":"lead","base":base},{"id":"p","name":"peer","base":base}],
            "agents":[
                {"id":"main","name":"主助手","english_name":"main","model":"m","prompt":"主助手私有规则"},
                {"id":"a","name":"作者","english_name":"writer","model":"p","prompt":"作者专属规则"},
                {"id":"b","name":"复核员","english_name":"reviewer","model":"p","scene":"knowledge"},
                {"id":"c","name":"独立","english_name":"solo","model":"m","scene":"isolated"}
            ]
        });
        fs::write(dir.path().join("library.json"), library.to_string()).unwrap();
        for (name, id) in [("writer", "a"), ("reviewer", "b"), ("solo", "c")] {
            let folder = dir.path().join("agents").join(name);
            fs::create_dir_all(&folder).unwrap();
            directories::mark(&folder, id).unwrap();
        }
        let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
        Self {
            _dir: dir,
            host,
            service,
        }
    }

    fn add_peers(&self, count: usize) -> Vec<Agent> {
        let mut state = self.host.lock().unwrap();
        (1..=count)
            .map(|i| {
                let agent = Agent {
                    name: format!("协作者{i}"),
                    english_name: format!("peer{i}"),
                    model: "p".into(),
                    scene: Scene::Knowledge,
                    ..Default::default()
                };
                self.host.save_agent(&mut state, agent).unwrap()
            })
            .collect()
    }

    fn start(&self) -> String {
        self.send("请协作处理，私有原文不转发")
    }

    fn send(&self, question: &str) -> String {
        self.host
            .start(
                "main".into(),
                String::new(),
                Plan {
                    text: question.into(),
                    ..Default::default()
                },
                Origin::Chat(Default::default()),
            )
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn next(&self) -> (TcpStream, Value) {
        timeout(Duration::from_secs(5), async {
            let (mut conn, _) = self.service.accept().await.unwrap();
            let request = read_request(&mut conn).await;
            (conn, request)
        })
        .await
        .expect("expected another model request")
    }

    async fn prompt(&self, room: &str) -> ToolApproval {
        timeout(Duration::from_secs(3), async {
            loop {
                if let Some(prompt) = self.host.lock().unwrap().running[room].progress().approval {
                    return prompt;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("approval prompt")
    }

    async fn decide(&self, room: &str, expected: &str, allow: bool, remember: bool) {
        let prompt = self.prompt(room).await;
        assert_eq!(prompt.name, expected);
        assert!(prompt.remember_scope.is_some());
        self.host
            .dispatch(Request::DecideMcp {
                room: room.into(),
                id: prompt.id,
                allow,
                remember,
            })
            .await
            .unwrap();
    }

    async fn finish(&self, room: &str) -> Turn {
        timeout(Duration::from_secs(5), async {
            while self.host.lock().unwrap().running.contains_key(room) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let s = self.host.lock().unwrap();
        s.saved
            .data
            .rooms
            .iter()
            .find(|r| r.id == room)
            .unwrap()
            .turns
            .last()
            .unwrap()
            .clone()
    }
}

async fn respond(mut conn: TcpStream, message: Value) {
    let reason = if message["tool_calls"].is_array() {
        "tool_calls"
    } else {
        "stop"
    };
    let body =
        json!({"model":"demo","choices":[{"index":0,"message":message,"finish_reason":reason}]})
            .to_string();
    conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
}

async fn say(conn: TcpStream, answer: &str) {
    respond(conn, json!({"role":"assistant","content":answer})).await
}

async fn call(conn: TcpStream, name: &str, arguments: Value) {
    respond(
        conn,
        json!({"role":"assistant","content":"","tool_calls":[
            {"id":name,"type":"function","function":{"name":name,"arguments":arguments.to_string()}}
        ]}),
    )
    .await
}

fn last(req: &Value) -> Value {
    let message = req["messages"].as_array().unwrap().last().unwrap();
    serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
}

fn pair() -> Value {
    json!({"tasks":[{"agent":"writer","task":"撰写方案"},{"agent":"reviewer","task":"核查约束"}]})
}

fn tool<'a>(request: &'a Value, name: &str) -> Option<&'a Value> {
    request["tools"]
        .as_array()?
        .iter()
        .map(|entry| &entry["function"])
        .find(|function| function["name"] == name)
}
