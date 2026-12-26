use super::*;
use crate::workspace::skills::tests::{install, setup, skill, toggle};
use xihe_ecs_agent::agent_llm::ToolCall;

fn snapshot(host: &Workspace) -> Snapshot {
    serde_json::from_value(host.snapshot().unwrap()).unwrap()
}

fn another_agent(host: &Workspace) -> String {
    host.change(Request::SaveAgent {
        agent: Agent {
            name: "RustCoder".into(),
            english_name: "rustcoder".into(),
            model: "m".into(),
            ..Default::default()
        },
    })
    .unwrap();
    snapshot(host)
        .data
        .agents
        .into_iter()
        .find(|a| a.english_name == "rustcoder")
        .unwrap()
        .id
}

#[tokio::test]
async fn local_skill_follows_its_folder_and_reads_only_public_references() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let other = another_agent(&host);
    let folder = host.root.join("agents/main/skills/rust-dev");
    skill(&folder, "rust-dev", "", "Rust 规范");
    fs::create_dir(folder.join("references")).unwrap();
    fs::write(folder.join("references/example.md"), "example").unwrap();
    fs::write(folder.join("private.txt"), "private").unwrap();
    fs::write(folder.join("references/id_rsa"), "secret").unwrap();
    let poll = host
        .dispatch(Request::Changes {
            revision: host.version(),
        })
        .await
        .unwrap();
    assert_eq!(poll["skill_menu"]["main"][0]["name"], "rust-dev");
    let s = snapshot(&host);
    assert!(s.data.addons.is_empty());
    assert_eq!(s.skill_menu["main"][0].name, "rust-dev");
    assert!(s.skill_menu[&other].is_empty());
    let addon = {
        let state = host.skill_state().unwrap();
        state.packages(&state.saved.data.agents[0]).remove(0).0
    };
    let mut tools = Toolbox::default();
    let body = tools
        .activate(&host.market, &addon, &addon.index[0], true, true)
        .unwrap();
    assert!(body.contains("Rust 规范"));
    let read = |path: &str| {
        ToolCall::new(
            "id",
            "read_skill_file",
            json!({"skill":"rust-dev","path":path}),
        )
    };
    assert_eq!(
        tools.execute(&read("references/example.md")).await.unwrap(),
        "example"
    );
    assert!(tools.execute(&read("private.txt")).await.is_err());
    assert!(tools.execute(&read("references/id_rsa")).await.is_err());
    skill(&folder, "rust-dev", "", "updated");
    assert!(
        tools
            .activate(&host.market, &addon, &addon.index[0], true, true)
            .is_err()
    );
    let toggle = |enable| Request::ToggleWorkspaceSkill {
        agent: "main".into(),
        folder: "skills/rust-dev".into(),
        enable,
    };
    host.dispatch(toggle(false)).await.unwrap();
    assert!(folder.join(DISABLED).is_file());
    assert!(snapshot(&host).skill_menu["main"].is_empty());
    {
        let s = host.skill_state().unwrap();
        let agent = &s.saved.data.agents[0];
        assert!(
            s.saved
                .check_name(
                    agent,
                    &Desk::default(),
                    &s.packages(agent),
                    "rust-dev",
                    false
                )
                .is_err()
        );
    }
    host.dispatch(toggle(true)).await.unwrap();
    assert!(!folder.join(DISABLED).exists());
    let moved = host.root.join("agents/rustcoder/skills/moved");
    fs::rename(&folder, &moved).unwrap();
    let s = snapshot(&host);
    assert_eq!(s.skill_menu[&other][0].name, "rust-dev");
    assert!(s.skill_menu["main"].is_empty());
    fs::remove_dir_all(moved).unwrap();
    assert!(snapshot(&host).skill_menu[&other].is_empty());
}

#[tokio::test]
async fn migration_is_once_only_and_markers_win_over_legacy_switches() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let addon = install(&host, skill(&temp.path().join("one"), "one", "", "body")).await;
    let paused = install(&host, skill(&temp.path().join("two"), "two", "", "two")).await;
    let mut legacy = snapshot(&host).data;
    legacy.agents[0].addons.push(addon.id.clone());
    let mut settings = BindingSettings::default();
    settings.skills.entry("two".into()).or_default().disabled = true;
    legacy.agents[0].bindings.insert(
        paused.id.clone(),
        AddonBinding {
            version: paused.version_id().into(),
            settings,
            ..Default::default()
        },
    );
    let root = host.root.clone();
    drop(host);
    fs::write(
        root.join("library.json"),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    let host = Workspace::open(root.clone()).unwrap();
    let first = root.join("agents/main/skills/one");
    let second = root.join("agents/main/skills/two");
    assert_eq!(reference(&first).unwrap().id, addon.id);
    assert!(second.join(DISABLED).is_file());
    assert_eq!(
        reference(&second).unwrap().disabled_skills,
        BTreeSet::from(["two".into()])
    );
    let stored: Value =
        serde_json::from_slice(&fs::read(root.join("library.json")).unwrap()).unwrap();
    assert!(stored["agents"][0]["bindings"].is_null());
    assert!(!stored["extension_grants"].to_string().contains("disabled"));
    assert_eq!(snapshot(&host).skill_menu["main"][0].name, "one");
    fs::write(first.join(DISABLED), "").unwrap();
    fs::remove_file(second.join(DISABLED)).unwrap();
    assert!(snapshot(&host).skill_menu["main"].is_empty());
    fs::write(
        second.join(SOURCE),
        json!({"id":paused.id,"version":paused.version_id()}).to_string(),
    )
    .unwrap();
    assert_eq!(snapshot(&host).skill_menu["main"][0].name, "two");
    fs::remove_dir_all(&second).unwrap();
    drop(host);
    let host = Workspace::open(root).unwrap();
    let snap = snapshot(&host);
    assert!(snap.skill_menu["main"].is_empty());
    assert!(snap.data.agents[0].bindings.contains_key(&addon.id));
    assert!(!snap.data.agents[0].bindings.contains_key(&paused.id));
    assert!(!second.exists());
}

#[tokio::test]
async fn copying_a_plugin_reference_does_not_copy_trust() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let other = another_agent(&host);
    let bundle = temp.path().join("pack");
    skill(&bundle.join("skills/one"), "one", "", "body");
    fs::write(
        bundle.join("plugin.json"),
        r#"{"name":"bundle","skills":"skills"}"#,
    )
    .unwrap();
    let addon = install(
        &host,
        Request::Install {
            source: bundle.display().to_string(),
            plugin: true,
            trusted: true,
            icon: None,
        },
    )
    .await;
    host.dispatch(toggle(&addon.id, true)).await.unwrap();
    let original = host.root.join("agents/main/plugins/bundle");
    let copy = host.root.join("agents/rustcoder/plugins/bundle");
    fs::create_dir(&copy).unwrap();
    fs::copy(original.join(SOURCE), copy.join(SOURCE)).unwrap();
    let s = snapshot(&host);
    assert!(s.skill_menu[&other].is_empty());
    assert!(s.skill_folders[&other][0].issue.contains("确认启用"));
    host.enable(other.clone(), addon.id.clone(), None)
        .await
        .unwrap();
    assert_eq!(snapshot(&host).skill_menu[&other][0].name, "one");
    fs::write(copy.join("notes.txt"), "keep").unwrap();
    host.detach(other.clone(), addon.id.clone(), true).unwrap();
    assert!(copy.join("notes.txt").is_file() && !copy.join(SOURCE).exists());
    assert!(original.join(SOURCE).exists());
    assert!(snapshot(&host).skill_menu[&other].is_empty());
}

#[test]
fn local_folders_reject_unsafe_declarations_and_report_duplicate_commands() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let root = host.root.join("agents/main/skills");
    skill(&root.join("a"), "same", "", "one");
    skill(&root.join("b"), "same", "", "two");
    skill(
        &root.join("tool"),
        "other",
        "allowed-tools: [shell]\n",
        "no",
    );
    #[cfg(unix)]
    {
        fs::create_dir(root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("a/SKILL.md"), root.join("link/SKILL.md")).unwrap();
    }
    let snap = snapshot(&host);
    assert_eq!(snap.skill_menu["main"].len(), 1);
    assert!(snap.skill_menu["main"][0].issue.contains("重名"));
    assert!(
        snap.skill_folders["main"]
            .iter()
            .filter(|f| f.name != "same")
            .all(|f| !f.enabled && !f.issue.is_empty())
    );
    fs::write(root.join("b/disabled"), "").unwrap();
    assert!(snapshot(&host).skill_menu["main"][0].issue.is_empty());
}

#[tokio::test]
async fn restore_disables_both_local_and_referenced_skills() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let root = host.root.clone();
    let addon = install(&host, skill(&temp.path().join("one"), "one", "", "body")).await;
    host.dispatch(toggle(&addon.id, true)).await.unwrap();
    skill(&root.join("agents/main/skills/mine"), "mine", "", "local");
    assert_eq!(snapshot(&host).skill_menu["main"].len(), 2);
    drop(host);
    let new = root.join("agents/newcomer");
    skill(
        &new.join("skills/offline"),
        "offline",
        "",
        "added before next startup",
    );
    fs::write(new.join("agent.json"), "{}").unwrap();
    let backup = temp.path().join("backup");
    let target = temp.path().join("restored");
    maintenance::maintain(root, backup.clone(), false).unwrap();
    maintenance::maintain(backup, target.clone(), true).unwrap();
    let restored = Workspace::open(target).unwrap();
    let s = snapshot(&restored);
    assert_eq!(s.skill_folders["main"].len(), 2);
    assert_eq!(s.data.agents.len(), 2);
    assert!(s.skill_menu.values().all(Vec::is_empty));
}

#[tokio::test]
async fn failed_store_rolls_back_reference_and_marker() {
    let temp = tempfile::tempdir().unwrap();
    let host = setup(temp.path(), 1);
    let addon = install(&host, skill(&temp.path().join("one"), "one", "", "body")).await;
    host.dispatch(toggle(&addon.id, true)).await.unwrap();
    let dir = host.root.join("agents/main/skills/one");
    let source = fs::read(dir.join(SOURCE)).unwrap();
    let manifest = host.root.join("library.json");
    fs::rename(&manifest, host.root.join("saved.json")).unwrap();
    fs::create_dir(manifest).unwrap();
    for forget in [false, true] {
        assert!(
            host.detach("main".into(), addon.id.clone(), forget)
                .is_err()
        );
        assert_eq!(fs::read(dir.join(SOURCE)).unwrap(), source);
        assert!(!dir.join(DISABLED).exists());
        assert_eq!(snapshot(&host).skill_menu["main"][0].name, "one");
    }
}
