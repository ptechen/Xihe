//! 配置绑定、验收仲裁和系统命令实际隔离。
#![cfg(feature = "tasks")]
use serde_json::json;
use xihe_ecs_agent::{agent_llm::ToolCall, agent_tasks::*, *};

fn task() -> TaskSpec {
    serde_json::from_value(json!({"id":"config","object":"case","template":"test","family":"ops","split":"discovery","question":"inspect","files":{"input":"x"},"writable":["output"],"tools":["read_file","check","write_file"]})).unwrap()
}

#[test]
fn targets_create_independent_checks_and_preserve_unknowns() {
    let spec = task();
    let w = Workspace::new(&spec).unwrap();
    let target: Target=serde_json::from_value(json!({
        "files":{"output":"done"},"exits":{"check":0},
        "voters":[{"op":"text","expected":"42"},{"op":"number","expected":42,"tolerance":0.1},{"op":"receipt","tool":"second","expected":true}]
    })).unwrap();
    let c = target.compile(&spec).unwrap();
    w.write("output", "done").unwrap();
    assert_eq!(
        c.assess("42", &w.evidence().unwrap()).unwrap().verdict,
        Verdict::Pending
    );
    w.record("check", json!({"exit":0}));
    assert_eq!(
        c.assess("42", &w.evidence().unwrap()).unwrap().verdict,
        Verdict::Pass
    );
    assert_eq!(
        c.assess("40", &w.evidence().unwrap()).unwrap().verdict,
        Verdict::Fail
    );
    w.write("output", "wrong").unwrap();
    assert_eq!(
        c.assess("42", &w.evidence().unwrap()).unwrap().verdict,
        Verdict::Fail
    );
    assert!(Target::default().compile(&spec).is_err());
}

#[test]
fn nested_rules_must_reference_declared_files_before_execution() {
    let spec = task();
    for group in ["required", "voters"] {
        for (rule, valid) in [
            (json!({"op":"file","path":"input","expected":"x"}), true),
            (json!({"op":"file","path":"outpt","expected":"x"}), false),
            (json!({"op":"json","file":"output","expected":1}), true),
            (json!({"op":"json","file":"missing","expected":1}), false),
            (json!({"op":"json","expected":1}), true),
            (json!({"op":"changed","paths":["output"]}), true),
            (json!({"op":"changed","paths":["input","output"]}), false),
            (json!({"op":"changed","paths":["unknown"]}), false),
        ] {
            let nested = json!({"op":"all","checks":[{"op":"any","checks":[
                {"op":"text","expected":"ok"},rule
            ]}]});
            for check in [rule, nested] {
                let target: Target = serde_json::from_value(json!({(group):[check]})).unwrap();
                assert_eq!(target.compile(&spec).is_ok(), valid, "{group}: {check}");
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn sandbox_cannot_read_host_data() {
    let spec = task();
    let w = Workspace::new(&spec).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("private");
    std::fs::write(&private, "must not read").unwrap();
    let cfg: TaskProfile = serde_json::from_value(json!({
        "allow":["read_file","check"],
        "external":{"check":{"kind":"command","program":"/bin/sh","description":"test",
        "args":["-c", "printf ready; if /bin/cat \"$1\"; then exit 5; fi; exit 0","probe",private]}}
    }))
    .unwrap();
    let prepared = cfg.prepare(&spec, &w).await.unwrap();
    assert!(!prepared.tools.contains("write_file"));
    assert!(prepared.tools.requires_approval("check"));
    let ctx = ToolContext::new(Entity::from_raw(1, 1));
    let result = prepared
        .tools
        .execute(&ctx, &ToolCall::new("1", "check", json!({})))
        .await
        .unwrap();
    assert_eq!(result.payload, json!({"exit":0,"stdout":"ready"}));
}

#[tokio::test]
#[ignore = "requires host supplied Playwright, Chrome and Node"]
async fn browser_submits_approved_input_and_follows_a_local_link() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut data = [0; 2048];
                let n = c.read(&mut data).await.unwrap();
                let page = if data[..n].starts_with(b"GET /next ") {
                    "<h1>complete</h1>"
                } else {
                    r#"<input id="kw"><button onclick="document.querySelector('p').innerText=document.querySelector('input').value.toUpperCase()">Run</button><p></p><a href="/next">next</a>"#
                };
                let res = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{page}"
                );
                let _ = c.write_all(res.as_bytes()).await;
            });
        }
    });
    let config:TaskProfile=serde_json::from_value(json!({"allow":["check"],"external":{"check":{
      "kind":"browser","node":std::env::var("XIHE_NODE").unwrap(),"recipe":{
      "module":std::env::var("XIHE_PLAYWRIGHT").unwrap(),"chrome":std::env::var("XIHE_CHROME").unwrap(),
      "url":url,"pages":[format!("{url}next")],"actions":[
      {"op":"fill","selector":"#kw"},{"op":"click","selector":"button"},{"op":"read","selector":"p"},
      {"op":"follow","selector":"a"},{"op":"read","selector":"h1"}]}}}})).unwrap();
    let spec = task();
    let w = Workspace::new(&spec).unwrap();
    let p = config.prepare(&spec, &w).await.unwrap();
    let ctx = ToolContext::new(Entity::from_raw(1, 1));
    let r = p
        .tools
        .execute(&ctx, &ToolCall::new("t", "check", json!({"value":"xihe"})))
        .await
        .unwrap();
    assert_eq!(
        r.payload["results"],
        json!(["XIHE", "complete"]),
        "{}",
        r.text
    );
}

#[tokio::test]
#[ignore = "requires Node and @modelcontextprotocol/server-filesystem"]
async fn external_filesystem_mcp_has_only_the_selected_alias() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("version.txt");
    std::fs::write(&data, "version-173").unwrap();
    let profile: TaskProfile = serde_json::from_value(json!({
       "allow":["check"],"external":{"check":{"kind":"mcp",
       "program":std::env::var("XIHE_NODE").unwrap(),
       "args":[std::env::var("XIHE_MCP_FILESYSTEM").unwrap(),dir.path()],
       "remote":"read_text_file"}}
    }))
    .unwrap();
    let spec = task();
    let w = Workspace::new(&spec).unwrap();
    let p = profile.prepare(&spec, &w).await.unwrap();
    assert_eq!(p.tools.names(), ["check"]);
    assert!(p.tools.requires_approval("check"));
    let r = p
        .tools
        .execute(
            &ToolContext::new(Entity::from_raw(1, 1)),
            &ToolCall::new("1", "check", json!({"path":data})),
        )
        .await
        .unwrap();
    assert!(r.ok && r.text.contains("version-173"), "{}", r.text);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn skill_script_requires_separate_pin_and_tool_permission() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("probe");
    std::fs::create_dir_all(path.join("scripts")).unwrap();
    std::fs::write(
        path.join("SKILL.md"),
        "---\nname: probe\ndescription: health test\nallowed-tools: check\n---\nUse check.",
    )
    .unwrap();
    let code = "printf healthy";
    let script = path.join("scripts/check.sh");
    std::fs::write(&script, code).unwrap();
    let skill = SkillDirectory::open(&path).unwrap();
    let profile: TaskProfile = serde_json::from_value(json!({
      "allow":["check"],"skill":{"path":path,"version":skill.version()},
      "external":{"check":{"kind":"script","relative":"scripts/check.sh",
      "sha256":format!("{:x}",Sha256::digest(code.as_bytes())),"description":"health check"}}
    }))
    .unwrap();
    let spec = task();
    let w = Workspace::new(&spec).unwrap();
    let p = profile.prepare(&spec, &w).await.unwrap();
    assert!(p.tools.requires_approval("check"));
    std::fs::write(script, "printf changed").unwrap();
    assert!(profile.prepare(&spec, &w).await.is_err());
    let r = p
        .tools
        .execute(
            &ToolContext::new(Entity::from_raw(1, 1)),
            &ToolCall::new("t", "check", json!({})),
        )
        .await
        .unwrap();
    assert_eq!(r.payload["stdout"], "healthy");
}

#[tokio::test]
async fn profile_mcp_only_grants_the_named_resource() {
    let profile:TaskProfile=serde_json::from_value(json!({
        "allow":["check"],"external":{"check":{"kind":"mcp","program":env!("CARGO_BIN_EXE_xihe-mcp"),
        "modern":true,"item":"resource","remote":"xihe://planning/guide"},
        "unlisted":{"kind":"mcp_http","url":"https://unused.invalid/mcp","remote":"unused"}}
    })).unwrap();
    let spec = task();
    let tools = profile
        .prepare(&spec, &Workspace::new(&spec).unwrap())
        .await
        .unwrap()
        .tools;
    assert_eq!(tools.names(), ["check"]);
    assert!(tools.requires_approval("check"));
    let result = tools
        .execute(
            &ToolContext::new(Entity::from_raw(1, 1)),
            &ToolCall::new("1", "check", json!({})),
        )
        .await
        .unwrap();
    assert!(result.ok && result.text.contains("xihe_validate_graph"));
}
