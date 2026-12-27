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

#[tokio::test]
async fn parallel_work_and_follow_up_are_scoped_to_the_recipient() {
    let studio = Studio::new().await;
    let room = studio.start();
    let (lead, _) = studio.next().await;
    call(lead, "list_agents", json!({})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(
        last(&req),
        json!({"agents":[
        {"agent":"writer","name":"作者"},{"agent":"reviewer","name":"复核员"}
    ],"truncated":false})
    );
    call(lead, "delegate_tasks", pair()).await;
    // Neither branch can complete until both requests have reached the provider.
    let mut first = studio.next().await;
    let mut second = studio.next().await;
    if last(&first.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut first, &mut second);
    }
    for req in [&first.1, &second.1] {
        let text = req.to_string();
        assert_eq!(req["model"], "peer");
        for private in [
            "主助手私有规则",
            "私有原文",
            "delegate_tasks",
            "list_agents",
        ] {
            assert!(!text.contains(private), "{private}");
        }
    }
    assert_eq!(last(&first.1), json!({"assignment":"撰写方案"}));
    assert!(first.1.to_string().contains("作者专属规则"));
    assert_eq!(last(&second.1), json!({"assignment":"核查约束"}));
    assert!(second.1["tools"].is_null());
    say(second.0, "复核结论").await;
    call(
        first.0,
        "write",
        json!({"path":"workspace/plan.md","content":"方案正文"}),
    )
    .await;
    studio
        .decide(&room, "作者 (@writer) · 文件操作 · write", true, false)
        .await;
    let (writer, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(writer, "初稿完成").await;
    let (lead, req) = studio.next().await;
    let results = last(&req);
    assert_eq!(results["results"][0]["reply"], "初稿完成");
    assert_eq!(results["results"][1]["reply"], "复核结论");
    assert_eq!(results["isError"], false);
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"writer","task":"补充日期"}]}),
    )
    .await;
    let (writer, req) = studio.next().await;
    assert_eq!(
        last(&req),
        json!({"assignment":"补充日期","previous":{"assignment":"撰写方案","reply":"初稿完成"}})
    );
    assert!(!req.to_string().contains("复核结论"));
    say(writer, "周五").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "周五");
    say(lead, "周五交付").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.answer, "周五交付");
    assert!(turn.error.is_empty() && turn.approval.is_none() && !turn.retry_team);
    assert_eq!(turn.consulted.len(), 3);
    assert_eq!(turn.consulted[0].tools, ["write"]);
    assert!(turn.trace.iter().any(|event| matches!(
        event,
        RunEvent::Approval {
            branch: Some(0),
            allowed: true,
            remember: false,
            ..
        }
    )));
    assert!(
        turn.consulted
            .iter()
            .all(|c| c.status == BranchStatus::Completed)
    );
    let agents = studio.host.root.join("agents");
    assert_eq!(
        fs::read_to_string(agents.join("writer/workspace/plan.md")).unwrap(),
        "方案正文"
    );
    assert!(!agents.join("main/workspace/plan.md").exists());
    assert_eq!(studio.host.lock().unwrap().saved.data.rooms.len(), 1);
}

#[test]
fn old_and_new_settings_enable_automatic_delegation_unless_disabled() {
    for value in [
        json!({}),
        json!({"delegation":"ask"}),
        json!({"delegation":"automatic"}),
    ] {
        let settings: Connections = serde_json::from_value(value).unwrap();
        assert_eq!(settings.delegation, DelegationScope::Automatic);
    }
    let disabled: Connections = serde_json::from_value(json!({"delegation":"off"})).unwrap();
    assert_eq!(disabled.delegation, DelegationScope::Off);
}

#[tokio::test]
async fn mentioned_and_model_selected_peers_run_together_without_approval() {
    let studio = Studio::new().await;
    let room = studio.send("请 @作者 写方案，再找一位同伴检查");
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_none());
    let description = tool(&req, "delegate_tasks").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(description.contains("writer"));
    assert!(!description.contains("reviewer"));
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[
            {"agent":"@<作者>", "task":"写方案"},
            {"agent":"reviewer", "task":"检查"}
        ]}),
    )
    .await;
    let first = studio.next().await;
    let second = studio.next().await;
    assert!(
        studio.host.lock().unwrap().running[&room]
            .progress()
            .approval
            .is_none()
    );
    say(first.0, "完成").await;
    say(second.0, "完成").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["isError"], false);
    assert!(tool(&req, "list_agents").is_some());
    say(lead, "已汇总").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.tools, ["delegate_tasks"]);
    assert_eq!(
        turn.trace
            .iter()
            .filter(|event| matches!(event, RunEvent::Request { .. }))
            .count(),
        2
    );
    assert_eq!(turn.consulted.len(), 2);
    assert!(
        turn.consulted
            .iter()
            .all(|c| c.status == BranchStatus::Completed)
    );
    assert!(
        !turn
            .trace
            .iter()
            .any(|e| matches!(e, RunEvent::Approval { .. }))
    );
}

#[tokio::test]
async fn explicit_mentions_use_exact_names_in_prompt_order_and_recheck_at_dispatch() {
    let studio = Studio::new().await;
    let room = studio.send("请@<复核员>、@writer，检查计划");
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_none());
    let description = tool(&req, "delegate_tasks").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(description.contains(r#"["reviewer","writer"]"#));
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Isolated;
    call(lead, "delegate_tasks", pair()).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    assert!(tool(&req, "list_agents").is_some());
    call(lead, "list_agents", json!({"query":"@作者"})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(
        last(&req)["agents"],
        json!([{"agent":"writer","name":"作者"}])
    );
    say(lead, "复核员已不可用").await;
    assert!(studio.finish(&room).await.consulted.is_empty());
}

#[tokio::test]
async fn uncertain_mentions_keep_discovery_available() {
    let studio = Studio::new().await;
    for question in [
        "抄送 test@writer",
        "请 @作者助理 写方案",
        "请 @作者 和 @不存在 写方案",
        "请 @独立 检查",
        "请 @主助手 检查",
    ] {
        let room = studio.send(question);
        let (lead, req) = studio.next().await;
        assert!(tool(&req, "list_agents").is_some(), "{question}");
        say(lead, "请核对名称").await;
        studio.finish(&room).await;
    }
    studio.host.lock().unwrap().saved.data.agents[2].name = "作者".into();
    let room = studio.send("@作者 写方案");
    let (lead, req) = studio.next().await;
    assert!(tool(&req, "list_agents").is_some());
    call(lead, "list_agents", json!({"query":"@作者"})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["agents"].as_array().unwrap().len(), 2);
    say(lead, "请用英文名指定同伴").await;
    assert!(studio.finish(&room).await.consulted.is_empty());
}

#[tokio::test]
async fn stopping_a_mentioned_peer_blocks_reinvites_until_the_next_user_turn() {
    let studio = Studio::new().await;
    let room = studio.send("@作者 编个故事");
    let story = |agent: &str| json!({"tasks":[{"agent":agent,"task":"编个故事"}]});
    call(studio.next().await.0, "delegate_tasks", story("@作者")).await;
    let (_pending, req) = studio.next().await;
    assert_eq!(req["model"], "peer");
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    assert!(
        !tool(&req, "delegate_tasks").unwrap()["description"]
            .as_str()
            .unwrap()
            .contains("writer")
    );
    // Even if the provider ignores the stop and switches to the English name,
    // the next request must go back to the leader, never to the writer.
    call(lead, "delegate_tasks", story("writer")).await;
    let (lead, retry) = studio.next().await;
    assert_eq!(retry["model"], "lead");
    assert_eq!(last(&retry)["results"][0]["tools"], json!([]));
    for result in [last(&req), last(&retry)] {
        assert_eq!(result["isError"], false);
        assert_eq!(result["results"][0]["status"], "interrupted");
        assert!(
            result["results"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("用户")
        );
    }
    call(lead, "list_agents", json!({})).await;
    let (lead, list) = studio.next().await;
    assert_eq!(
        last(&list)["agents"],
        json!([{"agent":"reviewer","name":"复核员"}])
    );
    say(lead, "已停止作者的协作").await;
    let turn = studio.finish(&room).await;
    assert!(turn.error.is_empty());
    assert_eq!(turn.consulted.len(), 1);
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    let attempts = turn
        .trace
        .iter()
        .filter_map(|event| match event {
            RunEvent::Tool { name, state, .. } if name == "delegate_tasks" => Some(*state),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(attempts, [ToolState::Interrupted, ToolState::Skipped]);

    studio
        .host
        .dispatch(Request::Send {
            room: room.clone(),
            agent: "main".into(),
            mode: PermissionMode::Manual,
            text: "@作者 重新写一个故事".into(),
        })
        .await
        .unwrap();
    call(studio.next().await.0, "delegate_tasks", story("writer")).await;
    let (writer, req) = studio.next().await;
    assert_eq!(req["model"], "peer");
    say(writer, "新故事").await;
    say(studio.next().await.0, "已完成").await;
    assert_eq!(
        studio.finish(&room).await.consulted[0].status,
        BranchStatus::Completed
    );
}

#[tokio::test]
async fn stopping_a_branch_preserves_the_other_reply_and_returns_partial_results() {
    let studio = Studio::new().await;
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    let mut first = studio.next().await;
    let mut second = studio.next().await;
    if last(&first.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut first, &mut second);
    }
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    say(second.0, "已检查").await;
    let (lead, req) = studio.next().await;
    let results = last(&req);
    assert_eq!(results["isError"], false);
    assert_eq!(results["results"][0]["status"], "interrupted");
    assert_eq!(results["results"][1]["reply"], "已检查");
    call(lead, "delegate_tasks", pair()).await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["previous"]["reply"], "已检查");
    say(reviewer, "复查完成").await;
    let (lead, req) = studio.next().await;
    assert_eq!(req["model"], "lead");
    assert_eq!(last(&req)["results"][0]["status"], "interrupted");
    assert_eq!(last(&req)["results"][1]["reply"], "复查完成");
    say(lead, "作者已停止，复核完成").await;
    let turn = studio.finish(&room).await;
    assert!(!turn.retry_team);
    assert_eq!(turn.consulted.len(), 3);
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
    assert_eq!(turn.consulted[2].peer, "b:p");
}

#[tokio::test]
async fn a_failed_peer_can_still_be_retried() {
    let studio = Studio::new().await;
    let room = studio.start();
    let task = json!({"tasks":[{"agent":"writer","task":"撰写方案"}]});
    call(studio.next().await.0, "delegate_tasks", task.clone()).await;
    say(studio.next().await.0, "").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["isError"], true);
    assert_eq!(last(&req)["results"][0]["status"], "failed");
    call(lead, "delegate_tasks", task).await;
    let (writer, req) = studio.next().await;
    assert_eq!(req["model"], "peer");
    say(writer, "方案").await;
    say(studio.next().await.0, "已完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].status, BranchStatus::Failed);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
}

#[tokio::test]
async fn directory_is_limited_to_private_interactive_leaders_and_rechecks_grants() {
    let studio = Studio::new().await;
    let data = studio.host.lock().unwrap().saved.data.clone();
    let plan = Plan::default();
    let bind = |id: usize, origin, plan: &Plan| {
        Delegation::bind(&studio.host, &data.agents[id], &data, &origin, plan)
    };
    for origin in [
        Origin::Scheduled("m".into(), "job".into()),
        Origin::Vision("image".into(), Default::default()),
        Origin::Incoming("m".into(), "channel".into(), "event".into()),
        Origin::Retry("m".into(), 0),
    ] {
        assert!(bind(0, origin, &plan).is_none());
    }
    assert!(bind(2, Origin::Chat(Default::default()), &plan).is_none());
    assert!(bind(3, Origin::Chat(Default::default()), &plan).is_none());
    let manual = || Origin::Manual("m".into());
    assert!(
        bind(
            0,
            manual(),
            &Plan {
                peers: vec!["a:p".into()],
                ..Default::default()
            }
        )
        .is_none()
    );
    assert!(
        bind(
            0,
            manual(),
            &Plan {
                deliver: true,
                ..Default::default()
            }
        )
        .is_none()
    );
    let directory = bind(0, manual(), &plan).unwrap();
    assert!(directory.resolve(&["main"]).is_err());
    assert!(directory.resolve(&["writer", "@作者"]).is_err());
    assert!(directory.resolve(&["@<writer>"]).is_ok());
    assert!(directory.resolve(&["writer", "solo"]).is_err());
    assert_eq!(
        directory.list("复核").unwrap()["agents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .delegation = DelegationScope::Off;
    assert!(directory.resolve(&["writer"]).is_err());
    assert!(directory.list("").is_err());
}

#[tokio::test]
async fn a_recreated_agent_requires_a_new_delete_approval_in_the_same_chat() {
    let studio = Studio::new().await;
    let room = studio.start();
    let path = "agents/writer";
    call(studio.next().await.0, "delete", json!({"path":path})).await;
    studio.decide(&room, "文件操作 · delete", true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["deleted"], path);
    call(lead, "create", json!({"path":path, "kind":"directory"})).await;
    studio.decide(&room, "文件操作 · create", true, false).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], path);
    call(lead, "delete", json!({"path":path})).await;
    studio
        .decide(&room, "文件操作 · delete", false, false)
        .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "已保留新的智能体").await;
    studio.finish(&room).await;
    let state = studio.host.lock().unwrap();
    assert!(
        state
            .saved
            .data
            .agents
            .iter()
            .any(|a| a.english_name == "writer" && a.id != "a")
    );
}

#[tokio::test]
async fn remembered_agent_creation_initializes_only_agents_created_by_that_grant() {
    let studio = Studio::new().await;
    let room = studio.start();
    let create = |name| json!({"path":format!("agents/{name}"),"kind":"directory"});
    call(studio.next().await.0, "create", create("editor")).await;
    studio.decide(&room, "文件操作 · create", true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], "agents/editor");
    call(
        lead,
        "write",
        json!({"path":"agents/editor/agent.json","content":r#"{"name":"编辑"}"#}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req).get("error").is_none());
    call(
        lead,
        "write",
        json!({"root":"agents","path":"editor/AGENTS.md","content":"规则"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(
        lead,
        "write",
        json!({"root":"agent:editor","path":"IDENTITY.md","content":"身份"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "已创建").await;
    let turn = studio.finish(&room).await;
    assert_eq!(
        turn.trace
            .iter()
            .filter(|e| matches!(e, RunEvent::Approval { .. }))
            .count(),
        1
    );

    studio
        .host
        .dispatch(Request::Send {
            room: room.clone(),
            agent: "main".into(),
            text: "再建一位".into(),
            mode: PermissionMode::Manual,
        })
        .await
        .unwrap();
    call(
        studio.next().await.0,
        "create",
        json!({"root":"agents","path":"artist","kind":"directory"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], "agents/artist");
    call(
        lead,
        "write",
        json!({"path":"agents/artist/AGENTS.md","content":"新规则"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    // A duplicate create cannot authorize writes to a pre-existing agent.
    call(lead, "create", create("writer")).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "write",
        json!({"path":"agents/writer/AGENTS.md","content":"禁止"}),
    )
    .await;
    studio.decide(&room, "文件操作 · write", false, false).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "已保留原文件").await;
    studio.finish(&room).await;
}

#[tokio::test]
async fn newly_created_agent_can_join_the_same_turn_and_stops_with_the_leader() {
    let studio = Studio::new().await;
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .chat_files = ChatFileScope::All;
    let room = studio.start();
    call(
        studio.next().await.0,
        "create",
        json!({"path":"agents/editor","kind":"directory"}),
    )
    .await;
    studio.decide(&room, "文件操作 · create", true, false).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["created"], "agents/editor");
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"editor","task":"校对"}]}),
    )
    .await;
    let (_pending, req) = studio.next().await;
    assert_eq!(last(&req), json!({"assignment":"校对"}));
    assert!(!req.to_string().contains("delegate_tasks"));
    studio
        .host
        .dispatch(Request::Stop { room: room.clone() })
        .await
        .unwrap();
    let turn = studio.finish(&room).await;
    assert_eq!(turn.error, "已停止");
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    assert!(turn.approval.is_none() && !turn.retry_team);
}

#[tokio::test]
async fn invalid_batches_fail_before_any_branch_is_launched() {
    let studio = Studio::new().await;
    let room = studio.start();
    let (mut lead, _) = studio.next().await;
    for args in [
        json!({"tasks":[]}),
        json!({"tasks":[{"agent":"writer","task":"first"},{"agent":"writer","task":"second"}]}),
        json!({"tasks":[{"agent":"writer","task":"valid"},{"agent":"solo","task":"isolated"}]}),
        json!({"tasks":[{"agent":"writer","task":"x".repeat(4097)}]}),
        json!({"tasks":[{"agent":"writer","task":"test","model":"m"}]}),
    ] {
        call(lead, "delegate_tasks", args).await;
        let (next, req) = studio.next().await;
        assert_eq!(req["model"], "lead");
        assert!(last(&req)["error"].is_string());
        lead = next;
    }
    say(lead, "没有派发").await;
    let turn = studio.finish(&room).await;
    assert!(turn.consulted.is_empty() && turn.error.is_empty());
}

#[tokio::test]
async fn planning_keeps_leader_and_recruited_agents_read_only_even_with_write_grants() {
    let studio = Studio::new().await;
    studio
        .host
        .lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .chat_files = ChatFileScope::All;
    let bootstrap = studio.host.root.join("agents/main/BOOTSTRAP.md");
    fs::write(&bootstrap, "首次问候").unwrap();
    let room = studio
        .host
        .dispatch(Request::Send {
            agent: "main".into(),
            room: String::new(),
            mode: PermissionMode::Plan,
            text: "请 @作者 拟定计划".into(),
        })
        .await
        .unwrap();
    let room = room.as_str().unwrap();
    let forbidden = json!({"path":"workspace/plan.md","content":"未经授权的写入"});
    let (lead, req) = studio.next().await;
    let check_read_only = |req: &Value| {
        let system = req["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("Plan 模式"));
        assert!(!system.contains("首次问候"));
        let names = req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(names.contains(&"read"));
        assert!(names.iter().all(|n| matches!(
            *n,
            "list" | "read" | "search" | "delegate_tasks" | "list_agents"
        )));
    };
    check_read_only(&req);
    call(lead, "write", forbidden.clone()).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "delegate_tasks",
        json!({"tasks":[{"agent":"writer","task":"列出步骤"}]}),
    )
    .await;
    let (writer, req) = studio.next().await;
    check_read_only(&req);
    call(writer, "write", forbidden).await;
    let (writer, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(writer, "建议先核对需求").await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["results"][0]["reply"], "建议先核对需求");
    say(lead, "核对需求后再写文件").await;
    let turn = studio.finish(room).await;
    assert_eq!(turn.mode, PermissionMode::Plan);
    assert_eq!(turn.consulted[0].status, BranchStatus::Completed);
    for actor in ["main", "writer"] {
        assert!(
            !studio
                .host
                .root
                .join(format!("agents/{actor}/workspace/plan.md"))
                .exists()
        );
    }
    assert_eq!(fs::read_to_string(bootstrap).unwrap(), "首次问候");
}

#[tokio::test]
async fn auto_allows_workspace_changes_and_blocks_other_writes_without_waiting() {
    let studio = Studio::new().await;
    let room = studio
        .host
        .dispatch(Request::Send {
            agent: "main".into(),
            room: String::new(),
            mode: PermissionMode::Auto,
            text: "处理文档".into(),
        })
        .await
        .unwrap();
    let (lead, req) = studio.next().await;
    assert!(
        !req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "delete")
    );
    let path = "workspace/notes.md";
    call(lead, "write", json!({"path":path,"content":"original"})).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "move", json!({"path":path,"destination":"new.md"})).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(lead, "delete", json!({"path":path})).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "write",
        json!({"root":"agent:writer","path":path,"content":"outside"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "只写入了工作区").await;
    let turn = studio.finish(room.as_str().unwrap()).await;
    assert_eq!(turn.mode, PermissionMode::Auto);
    assert!(turn.approval.is_none() && turn.error.is_empty());
    assert_eq!(
        fs::read_to_string(studio.host.root.join("agents/main").join(path)).unwrap(),
        "original"
    );
    assert!(!studio.host.root.join("agents/writer").join(path).exists());
}

#[tokio::test]
async fn manual_reads_run_without_a_prompt() {
    let studio = Studio::new().await;
    let room = studio.start();
    let path = studio.host.root.join("agents/main/workspace");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("readme.txt"), "fixture").unwrap();
    for (name, args) in [
        ("list", json!({"path":"workspace"})),
        ("read", json!({"path":"workspace/readme.txt"})),
        ("read", json!({"path":"agent.json"})),
        ("search", json!({"path":"workspace","query":"fixture"})),
    ] {
        call(studio.next().await.0, name, args).await;
    }
    let (lead, req) = studio.next().await;
    assert!(last(&req).to_string().contains("readme.txt"));
    say(lead, "已读取").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.tools, ["list", "read", "read", "search"]);
    assert!(turn.trace.iter().all(|event| match event {
        RunEvent::Approval { .. } => false,
        RunEvent::Tool { state, .. } => *state == ToolState::Completed,
        _ => true,
    }));
}

#[tokio::test]
async fn remembered_file_changes_cover_a_mixed_batch_and_the_next_instruction() {
    let studio = Studio::new().await;
    let room = studio.start();
    let path = "workspace/draft.txt";
    let calls = [
        ("create", json!({"path":path})),
        (
            "write",
            json!({"root":"self","path":path,"content":"first"}),
        ),
        (
            "edit",
            json!({"path":path,"old_text":"first","content":"second"}),
        ),
    ]
    .into_iter()
    .map(|(name, args)| {
        json!({
            "id":name,"type":"function","function":{"name":name,"arguments":args.to_string()}
        })
    })
    .collect::<Vec<_>>();
    respond(
        studio.next().await.0,
        json!({"role":"assistant","content":"","tool_calls":calls}),
    )
    .await;
    studio.decide(&room, "文件操作 · create", true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "第一条指令完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.tools, ["create", "write", "edit"]);
    let file = studio.host.root.join("agents/main").join(path);
    assert_eq!(fs::read_to_string(&file).unwrap(), "second");

    studio
        .host
        .dispatch(Request::Send {
            agent: "main".into(),
            room: room.clone(),
            text: "继续修改草稿".into(),
            mode: PermissionMode::Manual,
        })
        .await
        .unwrap();
    call(
        studio.next().await.0,
        "edit",
        json!({"path":path,"old_text":"second","content":"third"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(
        lead,
        "write",
        json!({"path":"agents/main/workspace/draft.txt","append":true,"content":"!"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "第二条指令完成").await;
    studio.finish(&room).await;
    assert_eq!(fs::read_to_string(file).unwrap(), "third!");
}

#[tokio::test]
async fn manual_grants_follow_the_operation_across_arguments_and_turns_in_one_chat() {
    let studio = Studio::new().await;
    let first = studio.start();
    let path = "workspace/approved.md";
    let file = studio.host.root.join("agents/main").join(path);
    let write = |text: &str| json!({"path":path,"append":true,"content":text});
    let label = "文件操作 · write";
    call(studio.next().await.0, "write", write("A")).await;
    studio.decide(&first, label, true, false).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "write", write("A")).await;
    studio.decide(&first, label, true, true).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "write", write("B")).await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    call(lead, "delete", json!({"path":path})).await;
    studio
        .decide(&first, "文件操作 · delete", false, false)
        .await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    call(
        lead,
        "write",
        json!({"path":"agents/writer/AGENTS.md","content":"outside"}),
    )
    .await;
    studio.decide(&first, label, false, false).await;
    let (lead, req) = studio.next().await;
    assert!(last(&req)["error"].is_string());
    say(lead, "处理完毕").await;
    let turn = studio.finish(&first).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "AAB");
    assert!(!serde_json::to_string(&turn).unwrap().contains(path));

    let send = |room: &str, mode| Request::Send {
        agent: "main".into(),
        room: room.into(),
        text: "重复请求".into(),
        mode,
    };
    studio
        .host
        .dispatch(send(&first, PermissionMode::Manual))
        .await
        .unwrap();
    call(
        studio.next().await.0,
        "write",
        json!({"root":"self","content":"C","path":"workspace/another.md"}),
    )
    .await;
    let (lead, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(lead, "已重复").await;
    let turn = studio.finish(&first).await;
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            reused_approval: true,
            state: ToolState::Completed,
            ..
        }
    )));

    let second = studio.start();
    call(studio.next().await.0, "write", write("A")).await;
    studio.decide(&second, label, false, false).await;
    say(studio.next().await.0, "已拒绝").await;
    studio.finish(&second).await;
    studio
        .host
        .dispatch(send(&first, PermissionMode::Plan))
        .await
        .unwrap();
    say(studio.next().await.0, "计划").await;
    studio.finish(&first).await;
    studio
        .host
        .dispatch(send(&first, PermissionMode::Manual))
        .await
        .unwrap();
    call(studio.next().await.0, "write", write("A")).await;
    studio.decide(&first, label, false, false).await;
    say(studio.next().await.0, "已拒绝").await;
    studio.finish(&first).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "AAB");
    assert_eq!(
        fs::read_to_string(file.with_file_name("another.md")).unwrap(),
        "C"
    );
}

#[tokio::test]
async fn manual_team_only_offers_stop_for_cancellable_branches() {
    for execute_peers in [true, false] {
        let studio = Studio::new().await;
        let room = studio
            .host
            .start(
                "main".into(),
                String::new(),
                Plan {
                    text: "请协作撰写".into(),
                    peers: vec!["a:p".into()],
                    execute_peers,
                    ..Default::default()
                },
                Origin::Manual("m".into()),
            )
            .unwrap();
        let room = room.as_str().unwrap();
        say(studio.next().await.0, r#"["撰写方案"]"#).await;
        let (writer, _) = studio.next().await;
        let live = studio.host.lock().unwrap().running[room].progress();
        assert_eq!(live.consulted[0].status, BranchStatus::Running);
        assert_eq!(live.consulted[0].stoppable, !execute_peers);
        say(writer, "方案").await;
        say(studio.next().await.0, "已汇总").await;
        let turn = studio.finish(room).await;
        assert!(!turn.consulted[0].stoppable);
    }
}

#[tokio::test]
async fn approved_writes_remain_visible_when_a_peer_fails_or_is_stopped() {
    for stop in [false, true] {
        let studio = Studio::new().await;
        let room = studio.start();
        let task = json!({"tasks":[{"agent":"writer","task":"撰写方案"}]});
        call(studio.next().await.0, "delegate_tasks", task).await;
        let write = |path| json!({"path":path,"content":"私有文件内容"});
        call(studio.next().await.0, "write", write("workspace/first.md")).await;
        studio
            .decide(&room, "作者 (@writer) · 文件操作 · write", true, true)
            .await;
        let (writer, req) = studio.next().await;
        assert_eq!(last(&req)["saved"], true);
        call(writer, "write", write("workspace/second.md")).await;
        let (writer, req) = studio.next().await;
        assert_eq!(last(&req)["saved"], true);
        let live = studio.host.lock().unwrap().running[&room].progress();
        assert!(live.consulted[0].stoppable);
        assert_eq!(live.consulted[0].tools, ["write", "write"]);
        if stop {
            studio
                .host
                .dispatch(Request::StopBranch {
                    room: room.clone(),
                    peer: "a:p".into(),
                })
                .await
                .unwrap();
        } else {
            say(writer, "").await;
        }
        let (lead, request) = studio.next().await;
        let result = &last(&request)["results"][0];
        assert_eq!(result["tools"], json!(["write", "write"]));
        assert_eq!(
            result["status"],
            if stop { "interrupted" } else { "failed" }
        );
        say(lead, "已结束").await;
        let turn = studio.finish(&room).await;
        assert!(!turn.consulted[0].stoppable);
        assert_eq!(
            turn.consulted[0].status,
            if stop {
                BranchStatus::Interrupted
            } else {
                BranchStatus::Failed
            }
        );
        assert_eq!(turn.consulted[0].tools, ["write", "write"]);
        assert_eq!(turn.tools, ["delegate_tasks"]);
        for record in [&live, &turn] {
            assert!(record.trace.iter().any(|e| matches!(
                e,
                RunEvent::Approval {
                    branch: Some(0),
                    allowed: true,
                    remember: true,
                    ..
                }
            )));
            let completed = record
                .trace
                .iter()
                .filter_map(|e| match e {
                    RunEvent::Tool {
                        branch: Some(0),
                        name,
                        state: ToolState::Completed,
                        reused_approval,
                        ..
                    } if name == "write" => Some(*reused_approval),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(completed, [false, true]);
            let trace = serde_json::to_string(&record.trace).unwrap();
            assert!(!trace.contains("私有文件内容") && !trace.contains("second.md"));
        }
    }
}

#[tokio::test]
async fn parallel_manual_requests_queue_and_cancelling_a_peer_invalidates_its_prompt() {
    let studio = Studio::new().await;
    studio.host.lock().unwrap().saved.data.agents[2].scene = Scene::Standard;
    let room = studio.start();
    call(studio.next().await.0, "delegate_tasks", pair()).await;
    let mut writer = studio.next().await;
    let mut reviewer = studio.next().await;
    if last(&writer.1)["assignment"] != "撰写方案" {
        std::mem::swap(&mut writer, &mut reviewer);
    }
    let args = json!({"path":"workspace/same.txt","content":"ok"});
    call(writer.0, "write", args.clone()).await;
    let old = studio.prompt(&room).await;
    assert!(old.name.contains("@writer"));
    call(reviewer.0, "write", args).await;
    studio
        .host
        .dispatch(Request::StopBranch {
            room: room.clone(),
            peer: "a:p".into(),
        })
        .await
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while studio.prompt(&room).await.id == old.id {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        studio
            .host
            .dispatch(Request::DecideMcp {
                room: room.clone(),
                id: old.id,
                allow: true,
                remember: true
            })
            .await
            .is_err()
    );
    studio
        .decide(&room, "复核员 (@reviewer) · 文件操作 · write", true, true)
        .await;
    let (reviewer, req) = studio.next().await;
    assert_eq!(last(&req)["saved"], true);
    say(reviewer, "已完成").await;
    say(studio.next().await.0, "部分完成").await;
    let turn = studio.finish(&room).await;
    assert_eq!(turn.consulted[0].status, BranchStatus::Interrupted);
    assert_eq!(turn.consulted[1].status, BranchStatus::Completed);
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            branch: Some(0),
            state: ToolState::Cancelled,
            ..
        }
    )));
    assert!(turn.trace.iter().any(|e| matches!(
        e,
        RunEvent::Tool {
            branch: Some(1),
            state: ToolState::Completed,
            ..
        }
    )));
    assert!(
        !studio
            .host
            .root
            .join("agents/writer/workspace/same.txt")
            .exists()
    );
}
