use super::*;

#[tokio::test]
async fn agents_pin_different_snapshots_and_remove_bindings_independently() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let other = second_agent(&host).await;
    let src = root.join("local");
    let req = skill(
        &src,
        "audit",
        "version: '1'\nallowed-tools: [inspect]\n",
        "first version",
    );
    fs::write(src.join("guide.txt"), "public data").unwrap();
    let old = install(&host, req).await;
    let id = &old.id;
    let mut settings = BindingSettings::default();
    settings.skills.insert(
        "audit".into(),
        SkillAccess {
            manual: true,
            block_files: true,
            blocked_tools: vec!["inspect".into()],
            instructions: "仅主助手".into(),
            ..Default::default()
        },
    );
    let initial = host
        .dispatch(set("main", &old, settings.clone()))
        .await
        .unwrap();
    assert_eq!(initial["skill_menu"]["main"], json!([]));
    assert!(
        serde_json::from_value::<Agent>(initial["data"]["agents"][1].clone())
            .unwrap()
            .bindings
            .is_empty()
    );
    host.dispatch(toggle(id, true)).await.unwrap();
    host.dispatch(Request::EnableVersion {
        agent: other.clone(),
        id: id.clone(),
        version: old.version_id().into(),
    })
    .await
    .unwrap();
    {
        let state = host.lock().unwrap();
        let data = &state.saved.data;
        let first = data.active_packages(&data.agents[0]);
        let second = data.active_packages(&data.agents[1]);
        assert_eq!(second[0].index, old.index);
        assert!(
            SkillCatalog::build(Desk::default(), &first, "整理财务发票")
                .unwrap()
                .desk
                .entries
                .is_empty()
        );
        let mut tools = Toolbox::default();
        tools.descriptors.push(ToolDescriptor::new("inspect", "ok"));
        let body = tools
            .activate(&host.market, &first[0], &first[0].index[0], true, true)
            .unwrap();
        assert!(body.contains("仅主助手") && tools.descriptors.is_empty());
        tools.descriptors.push(ToolDescriptor::new("inspect", "ok"));
        let body = tools
            .activate(&host.market, &second[0], &second[0].index[0], true, true)
            .unwrap();
        assert!(!body.contains("仅主助手") && tools.descriptors.len() == 2);
    }
    settings.skills.get_mut("audit").unwrap().disabled = true;
    let snapshot = host.dispatch(set("main", &old, settings)).await.unwrap();
    assert_eq!(snapshot["skill_menu"]["main"], json!([]));
    assert_eq!(snapshot["skill_menu"][&other][0]["name"], "audit");
    let denied = Request::Send {
        mode: Default::default(),
        agent: "main".into(),
        room: String::new(),
        text: "/audit private".into(),
    };
    assert!(
        host.dispatch(denied.clone())
            .await
            .unwrap_err()
            .contains("未启用")
    );
    skill(&src, "audit", "version: '2'\n", "second version");
    let preview: UpdatePreview = serde_json::from_value(
        host.dispatch(Request::CheckUpdate {
            id: id.clone(),
            rollback: false,
        })
        .await
        .unwrap(),
    )
    .unwrap();
    let next = preview.next;
    host.dispatch(Request::ApplyUpdate {
        id: id.clone(),
        token: preview.token,
    })
    .await
    .unwrap();
    let result = host
        .dispatch(set("main", &next, BindingSettings::default()))
        .await
        .unwrap();
    assert_eq!(result["data"]["agents"][0]["addons"], json!([]));
    assert_eq!(result["data"]["agents"][1]["addons"], json!([id]));
    assert!(
        host.dispatch(Request::EnableVersion {
            agent: "main".into(),
            id: id.clone(),
            version: old.version_id().into()
        })
        .await
        .is_err()
    );
    host.dispatch(toggle(id, true)).await.unwrap();
    drop(host);
    let host = Arc::new(Workspace::open(root.join("app")).unwrap());
    {
        let s = host.lock().unwrap();
        for (agent, version) in s.saved.data.agents.iter().zip([&next, &old]) {
            let a = &s.packages(agent)[0].0;
            assert_eq!(a.version_id(), version.version_id());
            assert_eq!(a.info.version, version.info.version);
        }
    }
    let paused = host.dispatch(toggle(id, false)).await.unwrap();
    assert_eq!(
        paused["data"]["agents"][0]["bindings"][id]["version"],
        next.version_id()
    );
    let detached = host
        .dispatch(Request::Unbind {
            agent: "main".into(),
            id: id.clone(),
        })
        .await
        .unwrap();
    assert!(
        serde_json::from_value::<Agent>(detached["data"]["agents"][0].clone())
            .unwrap()
            .bindings
            .is_empty()
    );
    assert_eq!(detached["skill_menu"][&other][0]["name"], "audit");
    assert!(host.dispatch(denied).await.unwrap_err().contains("未启用"));
    assert_eq!(detached["data"]["addons"][0]["id"], *id);
    host.dispatch(set("main", &old, BindingSettings::default()))
        .await
        .unwrap();
    let removed: Snapshot = serde_json::from_value(
        host.dispatch(Request::Delete {
            kind: "addon".into(),
            id: id.clone(),
        })
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(
        removed
            .data
            .agents
            .iter()
            .all(|a| a.addons.is_empty() && a.bindings.is_empty())
    );
    assert!(removed.data.versions.is_empty() && removed.data.addons.is_empty());
    assert_eq!(fs::read_dir(root.join("app/packages")).unwrap().count(), 0);
    assert!(src.join("SKILL.md").is_file());
}

#[tokio::test]
async fn hermes_public_options_stay_local_to_the_binding() {
    let dir = tempfile::tempdir().unwrap();
    let host = setup(dir.path(), 1);
    let other = second_agent(&host).await;
    let meta = "metadata:\n  hermes:\n    config:\n      - key: report.locale\n        prompt: language\n        default: en\n      - key: api_key\n        default: sensitive\n";
    let a = install(
        &host,
        skill(&dir.path().join("source"), "report", meta, "hello"),
    )
    .await;
    assert_eq!(a.index[0].options.len(), 1);
    let mut settings = BindingSettings::default();
    settings
        .skills
        .entry("report".into())
        .or_default()
        .options
        .insert("report.locale".into(), "zh".into());
    host.dispatch(set("main", &a, settings.clone()))
        .await
        .unwrap();
    settings
        .skills
        .entry("report".into())
        .or_default()
        .options
        .insert("api_key".into(), "test".into());
    assert!(host.dispatch(set("main", &a, settings)).await.is_err());
    for agent in ["main", &other] {
        host.dispatch(Request::Toggle {
            agent: agent.into(),
            id: a.id.clone(),
            enable: true,
        })
        .await
        .unwrap();
    }
    let s = host.lock().unwrap();
    for (agent, lang) in s.saved.data.agents.iter().zip(["zh", "en"]) {
        let active = &s.packages(agent)[0].0;
        let body = Toolbox::default()
            .activate(&host.market, active, &active.index[0], true, true)
            .unwrap();
        assert!(body.contains(&json!({"report.locale":lang}).to_string()));
        assert!(!body.contains("sensitive"));
    }
}
