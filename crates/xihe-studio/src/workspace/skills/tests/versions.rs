use super::*;

#[tokio::test]
async fn updates_preserve_pinned_bindings_and_are_reversible_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let src = root.join("source");
    let req = skill(&src, "report", "version: '1'\n", "old");
    fs::write(src.join("ref.txt"), "public").unwrap();
    fs::write(src.join(".private"), "hidden").unwrap();
    let a = install(&host, req).await;
    host.dispatch(toggle(&a.id, true)).await.unwrap();
    skill(&src, "report", "version: '2'\n", "new");
    let inspect = |id: &str, rollback| Request::CheckUpdate {
        id: id.into(),
        rollback,
    };
    let apply = |id: &str, token: &str| Request::ApplyUpdate {
        id: id.into(),
        token: token.into(),
    };
    let preview: UpdatePreview =
        serde_json::from_value(host.dispatch(inspect(&a.id, false)).await.unwrap()).unwrap();
    assert_eq!(preview.changes, ["修改  SKILL.md"]);
    assert_eq!(preview.next.info.version, "2");
    assert!(host.dispatch(apply(&a.id, "stale")).await.is_err());
    assert_eq!(host.lock().unwrap().saved.data.addons[0], a);
    let result = host.dispatch(apply(&a.id, &preview.token)).await.unwrap();
    assert_eq!(result["data"]["agents"][0]["addons"], json!([a.id]));
    let new_id = preview.next.id.clone();
    drop(host);
    let host = Arc::new(Workspace::open(root.join("app")).unwrap());
    let rollback: UpdatePreview =
        serde_json::from_value(host.dispatch(inspect(&new_id, true)).await.unwrap()).unwrap();
    let result = host
        .dispatch(apply(&new_id, &rollback.token))
        .await
        .unwrap();
    assert_eq!(result["data"]["addons"][0]["digest"], a.digest);
    let destination = root.join("export");
    let export = Request::ExportSkill {
        source: SkillSource::Package {
            id: a.id.clone(),
            name: "report".into(),
        },
        destination: destination.display().to_string(),
    };
    host.dispatch(export.clone()).await.unwrap();
    assert!(
        fs::read_to_string(destination.join("SKILL.md"))
            .unwrap()
            .contains("old")
    );
    assert_eq!(
        fs::read_to_string(destination.join("ref.txt")).unwrap(),
        "public"
    );
    assert!(!destination.join(".private").exists());
    assert!(host.dispatch(export).await.is_err());
    fs::write(
        root.join("app/packages")
            .join(&a.id)
            .join("content/ref.txt"),
        "tampered",
    )
    .unwrap();
    let mut tools = Toolbox::default();
    tools
        .activate(&host.market, &a, &a.index[0], true, true)
        .unwrap();
    assert!(
        tools
            .execute(&ToolCall::new(
                "id",
                "read_skill_file",
                json!({"skill":"report","path":"ref.txt"})
            ))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn desk_export_is_portable_and_excludes_feedback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    host.dispatch(local("审核")).await.unwrap();
    let id = host.lock().unwrap().saved.data.desks[0].entries[0]
        .id
        .clone();
    let dest = root.join("portable").display().to_string();
    host.dispatch(Request::ExportSkill {
        source: SkillSource::Desk {
            agent: "main".into(),
            model: "m".into(),
            id,
        },
        destination: dest.clone(),
    })
    .await
    .unwrap();
    let a = install(
        &host,
        Request::Install {
            source: dest,
            plugin: false,
            icon: None,
            trusted: true,
        },
    )
    .await;
    assert_eq!(a.index[0].name, "审核");
    assert_eq!(a.index[0].allowed, ["inspect"]);
}

#[tokio::test]
async fn permission_edits_are_versioned_and_legacy_history_restores_text_only() {
    let dir = tempfile::tempdir().unwrap();
    let host = setup(dir.path(), 1);
    let snapshot = host.dispatch(local("review")).await.unwrap();
    assert!(
        snapshot["skill_menu"]["main"][0]["issue"]
            .as_str()
            .unwrap()
            .contains("inspect")
    );
    let mut desk = host.lock().unwrap().saved.data.desks[0].clone();
    let id = desk.entries[0].id.clone();
    desk.apply(DeskAction::Write {
        id: id.clone(),
        title: "review".into(),
        body: desk.entries[0].body.clone(),
        skill: true,
        allowed: vec!["other".into()],
        pinned: false,
    })
    .unwrap();
    let undo = DeskAction::Update {
        id,
        action: Change::Rollback,
    };
    desk.apply(undo.clone()).unwrap();
    assert_eq!(desk.entries[0].allowed, ["inspect"]);
    desk.entries[0].history = serde_json::from_value(json!(["旧版"])).unwrap();
    desk.apply(undo).unwrap();
    assert_eq!(desk.entries[0].body, "旧版");
    assert!(desk.entries[0].allowed.is_empty());
}

#[tokio::test]
async fn legacy_installations_are_indexed_once_and_modified_files_are_not_reapproved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = root.join("app");
    let host = setup(root, 1);
    let a = install(&host, skill(&root.join("src"), "report", "", "original")).await;
    host.dispatch(toggle(&a.id, true)).await.unwrap();
    let mut json = host.persisted();
    drop(host);
    Workspace::stage_legacy(&app);
    let library = app.join("library.json");
    json["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("bindings");
    let row = json["addons"][0].as_object_mut().unwrap();
    for field in ["index", "digest", "previous", "executable"] {
        row.remove(field);
    }
    fs::write(&library, json.to_string()).unwrap();
    let package = app.join("packages").join(&a.id);
    fs::remove_file(package.join("inventory.json")).unwrap();
    let opened = Workspace::open(app.clone()).unwrap();
    let data = opened.snapshot().unwrap();
    assert_eq!(data["skill_menu"]["main"][0]["name"], "report");
    assert_eq!(data["data"]["addons"][0]["digest"], a.digest);
    drop(opened);
    fs::write(
        package.join("content/SKILL.md"),
        "---\nname: report\ndescription: modified\n---\nchanged",
    )
    .unwrap();
    let reopened = Workspace::open(app).unwrap();
    let state = reopened.snapshot().unwrap();
    assert_eq!(state["data"]["addons"][0]["digest"], a.digest);
    assert!(
        state["skill_menu"]["main"][0]["issue"]
            .as_str()
            .unwrap()
            .contains("已变更")
    );
}

#[tokio::test]
async fn desk_publication_is_explicit_and_preserves_other_agents_pins() {
    let dir = tempfile::tempdir().unwrap();
    let host = setup(dir.path(), 1);
    let other = second_agent(&host).await;
    host.dispatch(local("审核")).await.unwrap();
    let id = {
        let mut state = host.lock().unwrap();
        let entry = &mut state.saved.data.desks[0].entries[0];
        entry.pending = "未审核的修订".into();
        entry.id.clone()
    };
    let publish = |revision| Request::PublishSkill {
        agent: "main".into(),
        model: "m".into(),
        id: id.clone(),
        revision,
    };
    host.dispatch(publish(0)).await.unwrap();
    let first: Snapshot = serde_json::from_value(host.dispatch(publish(0)).await.unwrap()).unwrap();
    assert_eq!(first.data.addons.len(), 1);
    let addon = &first.data.addons[0];
    assert_eq!(addon.index[0].allowed, ["inspect"]);
    assert!(!json!(addon).to_string().contains("未审核"));
    assert!(first.data.agents.iter().all(|a| a.bindings.is_empty()));
    assert!(host.dispatch(toggle(&addon.id, true)).await.is_err());
    host.dispatch(Request::Toggle {
        agent: other.clone(),
        id: addon.id.clone(),
        enable: true,
    })
    .await
    .unwrap();
    host.dispatch(Request::Desk {
        agent: "main".into(),
        model: "m".into(),
        action: DeskAction::Write {
            id: id.clone(),
            title: "审核".into(),
            body: "人工确认的新版本".into(),
            allowed: vec![],
            skill: true,
            pinned: false,
        },
    })
    .await
    .unwrap();
    assert!(host.dispatch(publish(0)).await.is_err());
    let next: Snapshot = serde_json::from_value(host.dispatch(publish(1)).await.unwrap()).unwrap();
    assert_eq!(next.data.addons.len(), 1);
    assert_eq!(next.data.addons[0].id, addon.id);
    assert_eq!(next.data.addons[0].info.version, "2");
    assert_eq!(next.data.versions_of(&addon.id).count(), 2);
    assert_eq!(
        next.data.active_packages(&next.data.agents[1])[0].digest,
        addon.digest
    );
}
