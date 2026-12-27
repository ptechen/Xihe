use super::*;

#[tokio::test]
async fn fixed_script_needs_a_direct_interactive_request_and_a_matching_pin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let source = root.join("run");
    let request = skill(&source, "run", "allowed-tools: check\n", "调用 check");
    fs::create_dir(source.join("scripts")).unwrap();
    fs::write(source.join("scripts/check.sh"), "printf ready").unwrap();
    let addon = install(&host, request).await;
    let mut tools = Toolbox::default();
    let info = &addon.index[0];
    assert_eq!(info.scripts, ["check"]);
    assert!(
        tools
            .activate(&host.market, &addon, info, false, true)
            .is_err()
    );
    assert!(
        tools
            .activate(&host.market, &addon, info, true, false)
            .is_err()
    );
    tools
        .activate(&host.market, &addon, info, true, true)
        .unwrap();
    assert!(
        tools
            .execute(&ToolCall::new("id", "check", json!({})))
            .await
            .unwrap_err()
            .contains("审批")
    );
    assert!(
        tools
            .execute_approved(&ToolCall::new("id", "check", json!({"input":"other"})))
            .await
            .is_err()
    );
    let file = root
        .join("app/packages")
        .join(&addon.id)
        .join("content/scripts/check.sh");
    fs::write(file, "printf changed").unwrap();
    assert!(
        Toolbox::default()
            .activate(&host.market, &addon, info, true, true)
            .unwrap_err()
            .contains("已变更")
    );
    assert_eq!(tools.script("check"), Some("printf ready"));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn interactive_approval_runs_only_the_previewed_script_and_cannot_be_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = setup(root, listener.local_addr().unwrap().port());
    let source = root.join("run");
    let req = skill(&source, "run", "allowed-tools: check\n", "调用 check");
    fs::create_dir(source.join("scripts")).unwrap();
    fs::write(source.join("scripts/check.sh"), "printf reviewed").unwrap();
    let addon = install(&host, req).await;
    host.dispatch(toggle(&addon.id, true)).await.unwrap();
    let server = tokio::spawn(async move {
        for round in 0..4 {
            let (mut conn, _) =
                tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
            let input = read_request(&mut conn).await;
            if round == 2 {
                let system = input["messages"][0]["content"].as_str().unwrap();
                assert!(system.contains("Respect denied calls"));
                assert!(!system.contains("Check tool arguments"));
            }
            let message = if round % 2 == 0 {
                assert!(input["tools"].to_string().contains("check"));
                json!({"role":"assistant","content":"","tool_calls":[{"id":"c","type":"function","function":{"name":"check","arguments":"{}"}}]})
            } else {
                let result = input["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap();
                if round == 1 {
                    assert!(result.contains("未批准"), "{result}")
                } else {
                    assert!(result.contains("reviewed"), "{result}")
                }
                json!({"role":"assistant","content":"收到"})
            };
            let body=json!({"model":"demo","choices":[{"index":0,"message":message,"finish_reason":if round%2==0{"tool_calls"}else{"stop"}}]}).to_string();
            conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
    });
    for allow in [false, true] {
        let worker = host.clone();
        let task = tokio::spawn(async move { send_and_wait(&worker, "main", "/run").await });
        let (room, approval) = tokio::time::timeout(std::time::Duration::from_secs(4), async {
            loop {
                let approval = host
                    .lock()
                    .unwrap()
                    .running
                    .iter()
                    .find_map(|(room, s)| s.progress().approval.map(|a| (room.clone(), a)));
                if let Some(pair) = approval {
                    break pair;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(approval.arguments.contains("printf reviewed"));
        let decision = Request::DecideMcp {
            remember: false,
            room,
            id: approval.id,
            allow,
        };
        host.dispatch(decision.clone()).await.unwrap();
        assert!(host.dispatch(decision).await.is_err());
        task.await.unwrap();
        let snapshot = host.snapshot().unwrap();
        let entry = &snapshot["learning"]["main"]["entries"][0];
        assert_eq!(entry["denied"], usize::from(!allow));
        assert_eq!(entry["tool_errors"], 0);
        let trace = &snapshot["data"]["rooms"][0]["turns"][0]["trace"];
        assert!(!trace.to_string().contains("printf reviewed"));
        assert!(
            trace.as_array().unwrap().iter().any(|e| e["kind"] == "tool"
                && e["state"] == if allow { "completed" } else { "refused" })
        );
    }
    server.await.unwrap();
    assert!(
        !host
            .snapshot()
            .unwrap()
            .to_string()
            .contains("printf reviewed")
    );
}
