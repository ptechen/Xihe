use super::*;

#[test]
fn exclusive_workspace_ownership_survives_library_replacement() {
    const PROBE: &str = "XIHE_TEST_OWNERSHIP_DIR";
    if let Some(path) = std::env::var_os(PROBE) {
        let result = Workspace::open(path.into());
        assert!(matches!(result, Err(ref e) if e.contains("占用")));
        println!("lock observed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let host = open(&dir);
    host.store(&host.lock().unwrap().saved).unwrap();
    host.store(&host.lock().unwrap().saved).unwrap();
    // The test harness omits the crate name from an exact test filter.
    let (_, module) = module_path!().split_once("::").unwrap();
    let probe = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("{module}::exclusive_workspace_ownership_survives_library_replacement"),
            "--nocapture",
        ])
        .env(PROBE, dir.path())
        .output()
        .unwrap();
    assert!(probe.status.success(), "{probe:?}");
    assert!(String::from_utf8_lossy(&probe.stdout).contains("lock observed"));
    let other = tempfile::tempdir().unwrap();
    let _independent = open(&other);
    // A concurrent tool process may still have the descriptor between fork and exec.
    #[cfg(unix)]
    let _inherited = host._ownership.0.try_clone().unwrap();
    drop(host);
    let _reopened = open(&dir);
}

#[test]
fn legacy_rules_are_imported_once_without_overwriting_existing_markdown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    let root = dir.path().join("agents/main");
    fs::create_dir_all(&root).unwrap();
    let original = "审核证据\n独立复核";
    let rules = "## 交付\n记录版本号\n";
    let legacy = json!({"agents":[
        {"id":"main","name":"编辑","prompt":original},
        {"id":"peer","name":"协作","prompt":""}
    ]})
    .to_string();
    fs::write(&path, &legacy).unwrap();
    fs::write(root.join("AGENTS.md"), rules).unwrap();
    fs::write(root.join("SOUL.md"), "说话简短").unwrap();
    fs::write(
        root.join("IDENTITY.md"),
        "# 身份\n名称：{{name}}\n负责交付\n简介：{{name}}先核对版本\n正文细节",
    )
    .unwrap();
    let merged = format!("{original}\n\n{rules}");
    for expected in ["编辑先核对版本", "校对员先核对版本"] {
        // Once installed, SQLite wins over a stale manifest, including later renames.
        fs::write(&path, &legacy).unwrap();
        let host = open(&dir);
        let snapshot = host.snapshot().unwrap();
        assert_eq!(snapshot["identities"]["main"], expected);
        assert!(!snapshot.to_string().contains("正文细节"));
        let saved: Value = host.persisted();
        for agent in saved["agents"].as_array().unwrap() {
            assert!(agent.get("prompt").is_none());
        }
        assert_eq!(
            host.read_document("main", "AGENTS.md").unwrap().body,
            merged
        );
        assert_eq!(
            host.read_document("main", "SOUL.md").unwrap().body,
            "说话简短"
        );
        let mut agent = host.lock().unwrap().saved.data.agents[0].clone();
        let system = host.role(&agent).unwrap();
        assert_eq!(system.matches(original).count(), 1);
        assert!(system.contains("正文细节"));
        agent.name = "校对员".into();
        host.change(Request::SaveAgent { agent }).unwrap();
        assert_eq!(
            host.snapshot().unwrap()["identities"]["main"],
            "校对员先核对版本"
        );
    }
    let host = open(&dir);
    host.save_document("main", "AGENTS.md", &merged, "新规则")
        .unwrap();
    drop(host);
    let host = open(&dir);
    assert_eq!(
        host.read_document("main", "AGENTS.md").unwrap().body,
        "新规则"
    );
    let agent = host.lock().unwrap().saved.data.agents[0].clone();
    assert!(!host.role(&agent).unwrap().contains(original));
}

#[test]
fn migration_accepts_the_full_old_budgets_and_keeps_the_library_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    let rules = dir.path().join("agents/main/AGENTS.md");
    fs::create_dir_all(rules.parent().unwrap()).unwrap();
    let prompt = "x".repeat(32768);
    let original = json!({"agents":[{"id":"main","name":"助手","prompt":prompt}]}).to_string();
    fs::write(&path, &original).unwrap();
    fs::write(&rules, [0xff]).unwrap();
    assert!(Workspace::open(dir.path().into()).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(fs::read(&rules).unwrap(), [0xff]);
    let old = "y".repeat(16384);
    fs::write(&rules, &old).unwrap();
    let host = open(&dir);
    assert_eq!(
        host.read_document("main", "AGENTS.md").unwrap().body,
        format!("{prompt}\n\n{old}")
    );
    assert_eq!(host.snapshot().unwrap()["identities"], json!({}));
}

#[test]
fn english_folders_preserve_legacy_documents_and_recover_interrupted_moves() {
    let dir = tempfile::tempdir().unwrap();
    let folders = dir.path().join("agents");
    let id = Uuid::new_v4().to_string();
    let legacy = folders.join(&id);
    fs::create_dir_all(legacy.join("memory")).unwrap();
    fs::write(legacy.join("memory/2025-03-01.md"), "旧日志").unwrap();
    fs::create_dir_all(folders.join("content-editor")).unwrap();
    fs::write(folders.join("content-editor/AGENTS.md"), "保留原目录").unwrap();
    let path = dir.path().join("library.json");
    let old = json!({"agents":[{"id":"main","name":"羲和助手"},{"id":id,"name":"Content Editor"}],
        "rooms":[{"agent":id,"id":"old-room","title":"会话","turns":[]}]})
    .to_string();
    // Repeat with a stale manifest as if the app stopped right after rename.
    for _ in 0..2 {
        fs::write(&path, &old).unwrap();
        let host = open(&dir);
        let doc = host.read_document(&id, "memory/2025-03-01.md").unwrap();
        assert!(doc.directory.ends_with("content-editor-2"));
        assert_eq!(doc.body, "旧日志");
        assert!(!legacy.exists());
        assert_eq!(host.lock().unwrap().saved.data.rooms[0].agent, id);
        assert_eq!(
            fs::read_to_string(folders.join("content-editor/AGENTS.md")).unwrap(),
            "保留原目录"
        );
    }
    let host = open(&dir);
    let mut agent = host.lock().unwrap().saved.data.agents[1].clone();
    agent.name = "内容编辑".into();
    agent.english_name.clear(); // A client that only edits the display name.
    host.change(Request::SaveAgent {
        agent: agent.clone(),
    })
    .unwrap();
    assert!(folders.join("content-editor-2").is_dir());
    for bad in ["main", "../outside", "a/b", "LPT1", "content-editor"] {
        agent.english_name = bad.into();
        assert!(
            host.change(Request::SaveAgent {
                agent: agent.clone()
            })
            .is_err()
        );
    }
    agent.english_name = "News Editor".into();
    host.change(Request::SaveAgent { agent }).unwrap();
    assert!(!folders.join("content-editor-2").exists());
    drop(host);
    let host = open(&dir);
    let doc = host.read_document(&id, "memory/2025-03-01.md").unwrap();
    assert!(doc.directory.ends_with("news-editor"));
    assert_eq!(doc.body, "旧日志");
    assert_eq!(doc.name, "内容编辑");
    assert_eq!(host.lock().unwrap().saved.data.rooms[0].agent, id);
}

#[test]
fn duplicate_english_names_and_swapped_directories_never_share_files() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(&dir);
    let add = |name: &str, english: &str| {
        host.change(Request::SaveAgent {
            agent: Agent {
                name: name.into(),
                english_name: english.into(),
                ..Default::default()
            },
        })
    };
    add("校稿", "Proofreader").unwrap();
    assert!(add("校对", "proofreader").is_err());
    add("Proofreader", "").unwrap();
    let agents = host.lock().unwrap().saved.data.agents.clone();
    assert_eq!(agents[2].english_name, "proofreader-2");
    host.save_document(&agents[1].id, "MEMORY.md", "", "专属记忆")
        .unwrap();
    let folders = dir.path().join("agents");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::metadata(folders.join("proofreader"))
            .unwrap()
            .permissions();
        assert_eq!(permissions.mode() & 0o077, 0);
    }
    fs::rename(folders.join("proofreader-2"), folders.join("backup")).unwrap();
    fs::rename(folders.join("proofreader"), folders.join("proofreader-2")).unwrap();
    assert!(host.read_document(&agents[2].id, "MEMORY.md").is_err());
    assert!(
        host.save_document(&agents[1].id, "MEMORY.md", "", "误写")
            .is_err()
    );
    assert!(!folders.join("proofreader").exists());
    drop(host);
    assert!(Workspace::open(dir.path().into()).is_err());
}
