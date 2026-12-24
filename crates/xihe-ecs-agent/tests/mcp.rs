//! 通过真实标准输入输出验证 MCP 握手、错误隔离和离线规划。
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn stdio_negotiation_errors_do_not_poison_later_calls() {
    let dir = tempfile::tempdir().unwrap();
    let mut monitor = xihe_ecs_agent::RuntimeMonitor::new(std::time::Duration::from_secs(1), 5);
    monitor
        .observe(Default::default(), std::time::Duration::from_secs(2), false)
        .publish(dir.path())
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_xihe-mcp"))
        .env("XIHE_METRICS_DIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "malformed").unwrap();
    for msg in [
        json!({"id":1,"method":"tools/list"}),
        json!({"id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"method":"notifications/initialized"}),
        json!({"id":3,"method":"tools/call","params":{"name":"exec","arguments":{}}}),
        json!({"id":4,"method":"tools/call","params":{"name":"xihe_validate_graph","arguments":{"nodes":[{"id":"root","after":["root"]}]}}}),
        json!({"id":5,"method":"tools/call","params":{"name":"xihe_plan","arguments":{"target":"test","offers":[{"worker":"worker","capability":"test","cost":1}]}}}),
        json!({"id":6,"method":"tools/call","params":{"name":"xihe_metrics"}}),
    ] {
        let mut v = msg;
        v["jsonrpc"] = json!("2.0");
        writeln!(input, "{v}").unwrap();
    }
    drop(input);
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    let replies: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 7);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1]["error"]["code"], -32002);
    assert_eq!(replies[2]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[4]["result"]["isError"], true);
    assert_eq!(replies[5]["result"]["isError"], false);
    let health: xihe_ecs_agent::RuntimeHealth =
        serde_json::from_str(replies[6]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(health.alert);
    assert_eq!(health.tasks, 1);
}

// 调用真实二进制文件，保证进程退出后再打开下一次会话。
fn calls(args: &[&str], tool: &str, actions: &[Value]) -> Vec<Result<Value, String>> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_xihe-mcp"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let hello = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
    let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    writeln!(input, "{hello}\n{ready}").unwrap();
    for (i, arguments) in actions.iter().enumerate() {
        let request = json!({"jsonrpc":"2.0","id":i+1,"method":"tools/call",
            "params":{"name":tool,"arguments":arguments}});
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let output = String::from_utf8(out.stdout).unwrap();
    assert_eq!(output.lines().count(), actions.len() + 1);
    output
        .lines()
        .skip(1)
        .enumerate()
        .map(|(index, line)| {
            let reply: Value = serde_json::from_str(line).unwrap();
            assert_eq!(reply["id"], index + 1);
            let result = &reply["result"];
            let text = result["content"][0]["text"].as_str().unwrap();
            if result["isError"].as_bool().unwrap() {
                Err(text.to_owned())
            } else {
                Ok(serde_json::from_str(text).unwrap())
            }
        })
        .collect()
}

#[test]
fn runtime_rejects_duplicate_feedback_and_out_of_order_actions() {
    let responses = calls(
        &["--runtime-demo"],
        "xihe_runtime",
        &[
            json!({"action":"submit","question":"你好"}),
            json!({"action":"submit","question":"busy"}),
            json!({"action":"run","frames":33}),
            json!({"action":"run","frames":8}),
            json!({"action":"feedback","task":1,"accepted":true}),
            json!({"action":"feedback","task":1,"accepted":true}),
            json!({"action":"submit","question":"stop"}),
            json!({"action":"cancel","task":2}),
            json!({"action":"reset"}),
            json!({"action":"feedback","task":1,"accepted":false}),
        ],
    );
    assert_eq!(responses[0].as_ref().unwrap()["task"], 1);
    for index in [1, 2, 5, 9] {
        assert!(responses[index].is_err());
    }
    assert_eq!(responses[3].as_ref().unwrap()["answer"], "ok");
    assert_eq!(responses[4].as_ref().unwrap()["learning"]["accepted"], 1);
    assert_eq!(responses[7].as_ref().unwrap()["status"], "failed");
    assert!(responses[8].as_ref().unwrap()["task"].is_null());
}

#[cfg(feature = "persist")]
#[test]
fn runtime_restores_only_the_saved_sequence_in_a_fresh_process() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("session.db");
    let args = ["--runtime-demo", "--session-db", db.to_str().unwrap()];
    let slot = "ab".repeat(16);
    let saved = calls(
        &args,
        "xihe_runtime",
        &[
            json!({"action":"submit","question":"one"}),
            json!({"action":"save","slot":slot}),
            json!({"action":"run","frames":8}),
            json!({"action":"feedback","task":1,"accepted":true}),
            json!({"action":"save","slot":slot}),
        ],
    );
    assert!(saved[1].is_err());
    assert_eq!(saved[4].as_ref().unwrap()["sequence"], 1);
    let restored = calls(
        &args,
        "xihe_runtime",
        &[
            json!({"action":"restore","slot":slot,"sequence":2}),
            json!({"action":"restore","slot":slot,"sequence":1}),
            json!({"action":"submit","question":"two"}),
            json!({"action":"restore","slot":slot,"sequence":1}),
        ],
    );
    assert!(restored[0].is_err() && restored[3].is_err());
    assert_eq!(restored[1].as_ref().unwrap()["learning"]["accepted"], 1);
    assert_eq!(restored[2].as_ref().unwrap()["task"], 2);
}

#[cfg(feature = "cluster")]
#[test]
fn cluster_grants_are_independent_and_events_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.db");
    rusqlite::Connection::open(&path).unwrap().execute_batch(
        "CREATE TABLE xihe_jobs(id TEXT PRIMARY KEY, capability TEXT, prompt TEXT, attempts INTEGER,
        state TEXT, attempt INTEGER DEFAULT 0, worker TEXT, deadline INTEGER, output TEXT)"
    ).unwrap();
    let invoke = |flags: &[&str], actions: &[Value]| {
        let mut args = vec!["--cluster", path.to_str().unwrap(), "qa"];
        args.extend_from_slice(flags);
        calls(&args, "xihe_cluster", actions)
    };
    let submit = json!({"action":"submit","id":"one","prompt":"test"});
    let monitor = json!({"action":"monitor","after":0});
    let cancel = json!({"action":"cancel","id":"one"});
    let retry = json!({"action":"retry","id":"one","new_id":"two"});
    assert!(
        invoke(&[], &[submit.clone(), monitor.clone()])
            .iter()
            .all(Result::is_err)
    );
    let replies = invoke(
        &["--allow-submit", "--allow-monitor"],
        &[
            monitor.clone(),
            submit.clone(),
            submit,
            json!({"action":"capacity"}),
            json!({"action":"status","id":"one","capability":"other"}),
            cancel.clone(),
        ],
    );
    assert_eq!(replies[0].as_ref().unwrap()["cursor"], 0);
    assert_eq!(replies[1].as_ref().unwrap()["inserted"], true);
    assert_eq!(replies[2].as_ref().unwrap()["inserted"], false);
    assert_eq!(replies[3].as_ref().unwrap()["pending"], 1);
    assert!(replies[4].is_err() && replies[5].is_err());
    let replies = invoke(&["--allow-cancel"], &[cancel.clone(), retry.clone()]);
    assert_eq!(replies[0].as_ref().unwrap()["cancelled"], true);
    assert!(replies[1].is_err());
    let replies = invoke(
        &["--allow-retry", "--allow-monitor"],
        &[
            cancel,
            retry.clone(),
            retry,
            monitor,
            json!({"action":"monitor","after":999}),
        ],
    );
    assert!(replies[0].is_err());
    assert_eq!(replies[1].as_ref().unwrap()["inserted"], true);
    assert_eq!(replies[2].as_ref().unwrap()["inserted"], false);
    let events = replies[3].as_ref().unwrap()["events"].as_array().unwrap();
    let states: Vec<_> = events
        .iter()
        .map(|e| e["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["queued", "failed", "queued"]);
    assert_eq!(replies[4].as_ref().unwrap()["gap"], true);
}
