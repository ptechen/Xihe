use super::*;
use xihe_ecs_agent::agent_llm::ToolCall;

fn host() -> (tempfile::TempDir, Arc<Workspace>) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("library.json"),json!({"models":[{"id":"m","name":"demo","base":"http://localhost/v1"}],"agents":[{"id":"main","name":"羲和助手","model":"m"}]}).to_string()).unwrap();
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    (dir, host)
}

fn bind(host: &Arc<Workspace>, interactive: bool) -> FileTools {
    let s = host.lock().unwrap();
    let data = &s.saved.data;
    FileTools::bind(host, data, &data.agents[0], interactive).unwrap()
}

fn call(manager: &FileTools, name: &str, args: Value) -> FileResult<Value> {
    manager.execute(name, &ToolCall::new("test", name, args), true)
}

#[test]
fn basic_operations_work_without_a_desk_or_administrator() {
    let (dir, host) = host();
    let tools = bind(&host, true);
    let run = |name, args| call(&tools, name, args);
    let file = "workspace/文档/report.md";
    run(
        "create",
        json!({"path":"workspace/文档","kind":"directory"}),
    )
    .unwrap();
    run("create", json!({"path":file,"content":"one"})).unwrap();
    assert!(run("create", json!({"path":file})).is_err());
    run(
        "write",
        json!({"path":file,"content":"\ntwo","append":true}),
    )
    .unwrap();
    run(
        "edit",
        json!({"path":file,"old_text":"two","content":"three"}),
    )
    .unwrap();
    assert_eq!(
        run("read", json!({"path":file})).unwrap()["content"],
        "one\nthree"
    );
    assert!(run("edit", json!({"path":file,"old_text":"e","content":"x"})).is_err());
    let found = run("search", json!({"query":"three"})).unwrap();
    assert_eq!(found["entries"][0]["line"], 2);
    let copy = "workspace/文档/copy.md";
    run("write", json!({"path":copy,"content":"do not replace"})).unwrap();
    assert!(run("move", json!({"path":file,"destination":copy})).is_err());
    run(
        "move",
        json!({"path":file,"destination":"workspace/文档/final.md"}),
    )
    .unwrap();
    run(
        "move",
        json!({"path":"workspace/文档","destination":"workspace/docs"}),
    )
    .unwrap();
    let list = run("list", json!({"path":"workspace/docs"})).unwrap();
    assert_eq!(list["entries"].as_array().unwrap().len(), 2);
    let removed = run("delete", json!({"path":"workspace/docs"})).unwrap();
    assert!(run("read", json!({"path":"workspace/docs/final.md"})).is_err());
    let backup = removed["trash"].as_str().unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("agents/main").join(backup).join("final.md")).unwrap(),
        "one\nthree"
    );
    assert!(run("list", json!({"path":backup})).is_err());
    run("write", json!({"path":"MEMORY.md","content":"新内容"})).unwrap();
    assert_eq!(
        host.read_document("main", "MEMORY.md").unwrap().body,
        "新内容"
    );
    run("delete", json!({"path":"MEMORY.md"})).unwrap();
    assert_eq!(host.read_document("main", "MEMORY.md").unwrap().body, "");
}

#[test]
fn boundaries_hold_for_links_private_files_and_role_limits() {
    let (dir, host) = host();
    let tools = bind(&host, true);
    let outside = dir.path().join("secret.txt");
    fs::write(&outside, "outside").unwrap();
    let root = dir.path().join("agents/main");
    fs::create_dir(root.join("workspace/project")).unwrap();
    fs::write(root.join("workspace/project/.env"), "outside").unwrap();
    assert!(call(&tools, "delete", json!({"path":"workspace/project"})).is_err());
    fs::hard_link(&outside, root.join("shared")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path(), root.join("exit")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("file-link")).unwrap();
    }
    for path in [
        "",
        "/tmp/out",
        "../main/USER.md",
        "workspace/../../library.json",
        "C:\\test",
        "workspace/.env",
        ".xihe-id",
        "id_ed25519",
        "shared",
        "workspace//x",
    ] {
        for (name, args) in [
            ("read", json!({"path":path})),
            ("delete", json!({"path":path})),
            ("write", json!({"path":path,"content":"bad"})),
        ] {
            assert!(call(&tools, name, args).is_err(), "{name} {path}");
        }
    }
    #[cfg(unix)]
    for path in ["exit/secret.txt", "file-link"] {
        assert!(call(&tools, "read", json!({"path":path})).is_err());
        assert!(call(&tools, "write", json!({"path":path,"content":"bad"})).is_err());
    }
    for path in ["IDENTITY.md", "identity.md", "memory/2026-01-01.md"] {
        assert!(
            call(
                &tools,
                "write",
                json!({"path":path,"content":"x".repeat(5000)})
            )
            .is_err()
        );
    }
    assert!(
        call(&tools, "search", json!({"query":"outside"})).unwrap()["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
    assert!(
        call(
            &tools,
            "move",
            json!({"path":"AGENTS.md","destination":"../rules.md"})
        )
        .is_err()
    );
    assert!(call(&tools, "read", json!({"path":"USER.md","root":"dir:0"})).is_err());
}

#[tokio::test]
async fn explicit_directory_grants_are_scoped_persisted_and_revocable() {
    let (dir, host) = host();
    let outside = tempfile::Builder::new()
        .prefix("xihe-test")
        .tempdir()
        .unwrap();
    for path in [
        dir.path(),
        &dir.path().join("agents"),
        &std::env::home_dir().unwrap(),
        std::path::Path::new("/"),
    ] {
        assert!(validate_grants(dir.path(), &mut [path.display().to_string()]).is_err());
    }
    let task = |paths| DeskAction::Connect {
        connections: Connections {
            file_roots: paths,
            ..Default::default()
        },
    };
    host.configure(
        "main",
        "m",
        task(vec![outside.path().display().to_string()]),
    )
    .await
    .unwrap();
    drop(host);
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let tools = bind(&host, true);
    let args = json!({"root":"dir:1","path":"output.txt"});
    assert_eq!(
        call(&tools, "list", json!({})).unwrap()["roots"][1]["root"],
        "dir:1"
    );
    call(
        &tools,
        "write",
        json!({"root":"dir:1","path":"output.txt","content":"ready"}),
    )
    .unwrap();
    assert_eq!(
        call(&bind(&host, false), "read", args.clone()).unwrap()["content"],
        "ready"
    );
    host.configure("main", "m", task(vec![])).await.unwrap();
    assert!(call(&tools, "delete", args.clone()).is_err());
    assert!(call(&bind(&host, true), "read", args).is_err());
    assert_eq!(
        fs::read_to_string(outside.path().join("output.txt")).unwrap(),
        "ready"
    );
}
