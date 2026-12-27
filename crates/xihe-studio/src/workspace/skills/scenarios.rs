use super::{
    tests::{install, setup, skill, toggle},
    *,
};
use crate::tests::{read_request, send_and_wait};
use tokio::io::AsyncWriteExt;
#[cfg(target_os = "macos")]
use xihe_ecs_agent::agent_llm::ToolCall;
use xihe_ecs_agent::agent_llm::ToolDescriptor;

async fn builtin(host: &Arc<Workspace>, name: &str) -> Addon {
    let a = install(
        host,
        Request::Install {
            source: format!("xihe:{name}"),
            plugin: name == "clock",
            trusted: true,
            icon: None,
        },
    )
    .await;
    host.dispatch(toggle(&a.id, true)).await.unwrap();
    a
}

#[tokio::test]
async fn automatic_matching_respects_intent_boundaries_and_tool_availability() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let a = builtin(&host, "review").await;
    let b = builtin(&host, "minutes").await;
    for (query, expected) in [
        ("preview 是什么意思", None),
        ("打开 Xcode Preview 前，查一下东京现在几点", None),
        ("把 90 minutes 换算成小时", None),
        ("翻译单词 review", None),
        ("请不要做方案评审，只翻译原文", None),
        ("do not review this report", None),
        ("我有个问题", None),
        ("I need a few minutes", None),
        ("三十 minutes 是多长时间", None),
        ("如何把 minutes 转为小时", None),
        ("请只提取标题\n/ review 会议纪要", None),
        ("Review the following design", Some("review")),
        ("不要 review，只整理会议纪要", Some("minutes")),
        ("请看看这份上线计划有什么漏洞", Some("review")),
        ("请检查方案中的风险和遗漏", Some("review")),
        ("请整理会议记录和待办", Some("minutes")),
        ("帮我评审这份技术设计", Some("review")),
        ("请从讨论里提取行动项", Some("minutes")),
        ("请写会议纪要", Some("minutes")),
        ("请整理会议纪要，再做方案评审", None),
        ("/review 不要修改原文", Some("review")),
    ] {
        let c = SkillCatalog::build(Desk::default(), [&a, &b], query).unwrap();
        let mut tools = Toolbox::default();
        tools
            .descriptors
            .push(ToolDescriptor::new("world_clock", "clock"));
        let mut turn = Turn::default();
        c.resolve(
            query,
            &mut turn,
            &HashMap::new(),
            &host.market,
            &mut tools,
            true,
        )
        .unwrap();
        assert_eq!(
            turn.skill_uses.first().map(|s| s.name.as_str()),
            expected,
            "{query}"
        );
        assert_eq!(tools.descriptors.is_empty(), expected.is_some(), "{query}");
    }
    let query = "替我把会上的安排记下来";
    let c = SkillCatalog::build(Desk::default(), [&a, &b], query).unwrap();
    let scores = HashMap::from([(format!("addon:{}:minutes", b.id), 0.95)]);
    let mut turn = Turn::default();
    c.resolve(
        query,
        &mut turn,
        &scores,
        &host.market,
        &mut Toolbox::default(),
        true,
    )
    .unwrap();
    assert_eq!(turn.recalled, ["minutes"]);
}

#[test]
fn sequences_are_bounded_and_never_parse_material_as_commands() {
    for text in ["/one+", "/+two", "/a+b+c+d+e", "/a+b+a", "/a+../other"] {
        assert!(SkillSequence::parse(text).is_err(), "{text}");
    }
    assert_eq!(
        SkillSequence::parse("/a+b 原文  a+b\n/x+y")
            .unwrap()
            .queries,
        ["/a 原文  a+b\n/x+y", "/b 原文  a+b\n/x+y"]
    );
    assert_eq!(
        SkillSequence::parse("文本 /a+b test")
            .unwrap()
            .queries
            .len(),
        1
    );
}

async fn serve(listener: &tokio::net::TcpListener, message: Value) -> Value {
    let (mut socket, _) =
        tokio::time::timeout(std::time::Duration::from_secs(6), listener.accept())
            .await
            .unwrap()
            .unwrap();
    let input = read_request(&mut socket).await;
    let reason = if message["tool_calls"].is_array() {
        "tool_calls"
    } else {
        "stop"
    };
    let body =
        json!({"model":"demo","choices":[{"index":0,"message":message,"finish_reason":reason}]})
            .to_string();
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
    input
}

#[tokio::test]
async fn chain_forwards_only_data_resets_files_and_stops_on_tool_errors() {
    let temp = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = setup(temp.path(), listener.local_addr().unwrap().port());
    let dir = temp.path().join("input");
    let req = skill(&dir, "input", "", "first stage body");
    fs::write(dir.join("only-first.txt"), "stage one").unwrap();
    let a = install(&host, req).await;
    host.dispatch(toggle(&a.id, true)).await.unwrap();
    builtin(&host, "review").await;
    let missing = install(
        &host,
        skill(
            &temp.path().join("missing"),
            "missing",
            "allowed-tools: not_present\n",
            "no tool",
        ),
    )
    .await;
    host.dispatch(toggle(&missing.id, true)).await.unwrap();
    let send = |text: &str| Request::Send {
        mode: Default::default(),
        agent: "main".into(),
        room: String::new(),
        text: text.into(),
    };
    assert!(host.dispatch(send("/input+absent dont-run")).await.is_err());
    let room = send_and_wait(&host, "main", "/input+missing dont-run").await;
    let check = host.snapshot().unwrap();
    assert_eq!(check["data"]["rooms"][0]["id"], room);
    assert!(
        check["data"]["rooms"][0]["turns"][0]["error"]
            .as_str()
            .unwrap()
            .contains("not_present")
    );
    let dispatch = install(
        &host,
        skill(
            &temp.path().join("direct"),
            "direct",
            "command-dispatch: tool\ncommand-tool: test_dispatch\n",
            "direct",
        ),
    )
    .await;
    host.dispatch(toggle(&dispatch.id, true)).await.unwrap();
    send_and_wait(&host, "main", "/input+direct do not dispatch").await;
    let denied = host.snapshot().unwrap();
    assert!(
        denied["data"]["rooms"][0]["turns"][0]["error"]
            .as_str()
            .unwrap()
            .contains("单独调用")
    );
    let server = tokio::spawn(async move {
        let first = serve(
            &listener,
            json!({"role":"assistant","content":"/other+command 上一步结果"}),
        )
        .await;
        assert!(first["tools"].to_string().contains("read_skill_file"));
        assert!(
            first["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("first stage body")
        );
        assert!(
            !first["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("待评审内容")
        );
        let second = serve(&listener, json!({"role":"assistant","content":"最终输出"})).await;
        assert!(second["tools"].as_array().is_none_or(|t| t.is_empty()));
        let system = second["messages"][0]["content"].as_str().unwrap();
        assert!(!system.contains("first stage body") && !system.contains("/other+command"));
        let user: Value =
            serde_json::from_str(second["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            user,
            json!({"command":"/review","arguments":"材料  两个空格\n第二行","previous_result":"/other+command 上一步结果"})
        );
        let third=serve(&listener,json!({"role":"assistant","content":"","tool_calls":[{"id":"bad","type":"function","function":{"name":"not_available","arguments":"{}"}}]})).await;
        assert!(
            third["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("first stage body")
        );
    });
    let room = send_and_wait(&host, "main", "/input+review 材料  两个空格\n第二行").await;
    let snap = host.snapshot().unwrap();
    let turn = &snap["data"]["rooms"][0]["turns"][0];
    assert_eq!(turn["answer"], "最终输出");
    assert_eq!(turn["skill_uses"].as_array().unwrap().len(), 2);
    assert!(!snap.to_string().contains("上一步结果"));
    assert!(
        host.dispatch(Request::RateSkill {
            room,
            index: 0,
            matched: false
        })
        .await
        .is_err()
    );
    send_and_wait(&host, "main", "/input+review other").await;
    let snap = host.snapshot().unwrap();
    let turn = &snap["data"]["rooms"][0]["turns"][0];
    assert!(
        turn["error"].as_str().unwrap().contains("第 1 步停止"),
        "{turn}"
    );
    assert_eq!(turn["skill_uses"].as_array().unwrap().len(), 1);
    assert_eq!(turn["skill_uses"][0]["succeeded"], false);
    server.await.unwrap();
}

#[tokio::test]
async fn feedback_follows_exact_versions_and_survives_restart() {
    let temp = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = setup(temp.path(), listener.local_addr().unwrap().port());
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            serve(&listener, json!({"role":"assistant","content":"done"})).await;
        }
    });
    let write = |id: String, body: &str| Request::Desk {
        agent: "main".into(),
        model: "m".into(),
        action: DeskAction::Write {
            id,
            title: "交付检查".into(),
            body: body.into(),
            skill: true,
            pinned: false,
            allowed: vec![],
        },
    };
    let added = host.dispatch(write(String::new(), "first")).await.unwrap();
    let id = added["data"]["desks"][0]["entries"][0]["id"]
        .as_str()
        .unwrap();
    let room = send_and_wait(&host, "main", "请完成交付检查").await;
    host.dispatch(write(id.into(), "second")).await.unwrap();
    let rate = Request::RateSkill {
        room: room.clone(),
        index: 0,
        matched: false,
    };
    host.dispatch(rate.clone()).await.unwrap();
    assert!(host.dispatch(rate).await.is_err());
    host.dispatch(Request::Review {
        room: room.clone(),
        index: 0,
        review: Review::Helpful,
    })
    .await
    .unwrap();
    send_and_wait(&host, "main", "/交付检查").await;
    server.await.unwrap();
    drop(host);
    let host = Arc::new(Workspace::open(temp.path().join("app")).unwrap());
    let stats = host.snapshot().unwrap()["skill_stats"].clone();
    assert_eq!(stats.as_array().unwrap().len(), 2);
    assert_eq!(stats[0]["version"]["revision"], 0);
    assert_eq!(stats[0]["counts"]["mismatched"], 1);
    assert_eq!(stats[0]["counts"]["helpful"], 1);
    assert_eq!(stats[1]["counts"]["automatic"], 0);
    assert_eq!(stats[1]["counts"]["completed"], 1);
    let snap = host
        .dispatch(Request::Delete {
            kind: "room".into(),
            id: room,
        })
        .await
        .unwrap();
    assert_eq!(snap["skill_stats"].as_array().unwrap().len(), 1);
    let cleared = host
        .dispatch(Request::Learning {
            agent: "main".into(),
            action: LearningAction::Clear,
        })
        .await
        .unwrap();
    assert_eq!(cleared["skill_stats"], json!([]));
}

#[tokio::test]
async fn duplicate_script_names_are_rejected_and_missing_modules_are_visible() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let dir = temp.path().join("script");
    let req = skill(
        &dir,
        "script",
        "allowed-tools: inspect\nmetadata: {xihe: {requires: {node: [no_such_xihe_builtin]}}}\n",
        "run",
    );
    fs::create_dir(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/inspect.js"), "console.log('ok')").unwrap();
    fs::write(dir.join("scripts/inspect.py"), "print('ok')").unwrap();
    assert!(
        host.dispatch(req.clone())
            .await
            .unwrap_err()
            .contains("多个脚本")
    );
    fs::remove_file(dir.join("scripts/inspect.py")).unwrap();
    let a = install(&host, req).await;
    assert!(!a.index[0].missing.is_empty());
    #[cfg(target_os = "macos")]
    assert!(
        a.index[0]
            .missing
            .join(" ")
            .contains("no_such_xihe_builtin"),
        "{:?}",
        a.index[0].missing
    );
    assert!(host.dispatch(toggle(&a.id, true)).await.is_err());
    drop(host);
    let restarted = Arc::new(Workspace::open(temp.path().join("app")).unwrap());
    let before = restarted.snapshot().unwrap();
    let checked = restarted
        .dispatch(Request::RefreshAddon { id: a.id.clone() })
        .await
        .unwrap();
    assert_eq!(
        before["data"]["addons"][0]["index"][0]["missing"],
        json!(a.index[0].missing)
    );
    assert_eq!(
        checked["data"]["addons"][0]["index"][0]["missing"],
        json!(a.index[0].missing)
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn sandboxed_python_and_javascript_execute_only_pinned_code() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    for (ext, body, dep) in [
        (
            "py",
            "import json, os\nassert 'USER' not in os.environ\nprint(json.dumps('ok'))",
            "python: [json]",
        ),
        (
            "cjs",
            "console.log(require('node:path').basename('/ok'))",
            "node: [path]",
        ),
        (
            "js",
            "const path=require('node:path'); console.log(path.basename('/ok'))",
            "node: [path]",
        ),
        (
            "mjs",
            "import path from 'node:path'; console.log(path.basename('/ok'))",
            "node: [path]",
        ),
    ] {
        let dir = temp.path().join(ext);
        let req = skill(
            &dir,
            ext,
            &format!("allowed-tools: go\nmetadata: {{xihe: {{requires: {{{dep}}}}}}}\n"),
            "run go",
        );
        fs::create_dir(dir.join("scripts")).unwrap();
        fs::write(dir.join(format!("scripts/go.{ext}")), body).unwrap();
        let a = install(&host, req).await;
        assert!(a.index[0].missing.is_empty(), "{:?}", a.index[0].missing);
        let mut tools = Toolbox::default();
        let info = &a.index[0];
        assert!(tools.activate(&host.market, &a, info, true, false).is_err());
        tools.activate(&host.market, &a, info, true, true).unwrap();
        let call = ToolCall::new("id", "go", json!({}));
        assert!(tools.execute(&call).await.is_err());
        assert_eq!(tools.script("go"), Some(body));
        assert_eq!(
            tools.script_file("go"),
            Some(format!("scripts/go.{ext}").as_str())
        );
        let result = tools.execute_approved(&call).await.unwrap();
        assert_eq!(result["exit"], 0, "{ext} {result}");
        assert!(result["stdout"].as_str().unwrap().contains("ok"));
    }
}

#[tokio::test]
async fn batched_skill_reads_share_a_request_and_bill_every_file() {
    let temp = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = setup(temp.path(), listener.local_addr().unwrap().port());
    let dir = temp.path().join("docs");
    let req = skill(&dir, "docs", "", "请读取两个文件");
    fs::write(dir.join("a.txt"), "第一份资料").unwrap();
    fs::write(dir.join("b.txt"), "第二份资料").unwrap();
    let installed = install(&host, req).await;
    host.dispatch(toggle(&installed.id, true)).await.unwrap();
    let server = tokio::spawn(async move {
        // Compare both routes against exactly the same files and model responses.
        for path in ["a.txt", "b.txt"] {
            let args = json!({"skill":"docs","path":path});
            serve(&listener, json!({"role":"assistant","content":"","tool_calls":[
                {"id":path,"type":"function","function":{"name":"read_skill_file","arguments":args.to_string()}}
            ]})).await;
        }
        let baseline = serve(&listener, json!({"role":"assistant","content":"读完"})).await;
        let individual: Vec<Value> = baseline["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].clone())
            .collect();
        assert_eq!(individual, vec![json!("第一份资料"), json!("第二份资料")]);
        for path in ["b.txt", "../outside", "a.txt"] {
            let args = json!({"skill":"docs","path":"a.txt","additional_paths":[path]});
            let request=serve(&listener,json!({"role":"assistant","content":"","tool_calls":[
                {"id":"batch","type":"function","function":{"name":"read_skill_file","arguments":args.to_string()}}
            ]})).await;
            assert!(request["tools"].to_string().contains("additional_paths"));
            if path == "a.txt" {
                continue;
            }
            let request = serve(&listener, json!({"role":"assistant","content":"读完"})).await;
            let result = request["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(result["tool_call_id"], "batch");
            let text = result["content"].as_str().unwrap();
            if path == "b.txt" {
                assert_eq!(
                    serde_json::from_str::<Value>(text).unwrap(),
                    json!(individual)
                );
            } else {
                assert!(text.contains("error") && !text.contains("第一份资料"));
            }
        }
    });
    let request_count = |t: &Turn| {
        t.trace
            .iter()
            .filter(|e| matches!(e, RunEvent::Request { .. }))
            .count()
    };
    send_and_wait(&host, "main", "/docs 阅读").await;
    let baseline: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let original = &baseline.data.rooms[0].turns[0];
    assert!(original.error.is_empty(), "{}", original.error);
    assert_eq!(request_count(original), 3);
    assert_eq!(original.tools, ["read_skill_file", "read_skill_file"]);
    for i in 0..3 {
        send_and_wait(&host, "main", "/docs 阅读").await;
        let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
        let t = &snapshot.data.rooms[0].turns[0];
        if i == 2 {
            assert!(t.error.contains("重复路径") && t.tools.is_empty());
            continue;
        }
        assert!(t.error.is_empty(), "{:?}", t.error);
        assert_eq!(t.tools, original.tools);
        assert_eq!(request_count(t), 2);
        assert!(t.trace.contains(&RunEvent::Workflow { count: 2 }));
        assert_eq!(snapshot.learning["main"].entries[0].tool_errors, i);
        assert!(
            !serde_json::to_string(&t.trace)
                .unwrap()
                .contains("第一份资料")
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn overflow_reduces_the_request_once_without_replaying_a_tool() {
    let temp = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = setup(temp.path(), listener.local_addr().unwrap().port());
    let dir = temp.path().join("docs");
    let req = skill(&dir, "docs", "", "请读资料");
    fs::write(dir.join("a.txt"), "正文".repeat(700)).unwrap();
    let installed = install(&host, req).await;
    host.dispatch(toggle(&installed.id, true)).await.unwrap();
    let server = tokio::spawn(async move {
        let args = json!({"skill":"docs","path":"a.txt"});
        serve(&listener,json!({"role":"assistant","content":"","tool_calls":[
            {"id":"one","type":"function","function":{"name":"read_skill_file","arguments":args.to_string()}}
        ]})).await;
        let (mut socket, _) = listener.accept().await.unwrap();
        let first = read_request(&mut socket).await;
        let body=json!({"error":{"message":"maximum context length exceeded","code":"context_length_exceeded"}}).to_string();
        socket.write_all(format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        let second = serve(&listener, json!({"role":"assistant","content":"已缩减"})).await;
        for r in [&first, &second] {
            assert_eq!(r["messages"][3]["tool_call_id"], "one");
            assert_eq!(r["messages"][2]["tool_calls"][0]["id"], "one");
        }
        assert!(second.to_string().len() < first.to_string().len());
    });
    send_and_wait(&host, "main", "/docs 阅读").await;
    let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let t = &snapshot.data.rooms[0].turns[0];
    assert_eq!(t.answer, "已缩减", "{}", t.error);
    assert_eq!(t.tools, ["read_skill_file"]);
    assert!(t.trace.contains(&RunEvent::Overflow));
    assert_eq!(
        t.trace
            .iter()
            .filter(|e| matches!(e, RunEvent::Request { .. }))
            .count(),
        3
    );
    server.await.unwrap();
}
