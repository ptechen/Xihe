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
