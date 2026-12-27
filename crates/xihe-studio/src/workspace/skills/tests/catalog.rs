use super::*;

#[tokio::test]
async fn catalog_bounds_prompts_and_pages_large_utf8_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let body = "甲".repeat(18000);
    let a = install(&host, skill(&root.join("one"), "one", "", &body)).await;
    let b = install(
        &host,
        skill(&root.join("two"), "two", "", &"乙".repeat(18000)),
    )
    .await;
    let catalog = |q: &'static str| SkillCatalog::build(Desk::default(), [&a, &b], q).unwrap();
    let mut tools = Toolbox::default();
    let mut turn = Turn::default();
    let prompt = catalog("你好")
        .resolve(
            "你好",
            &mut turn,
            &HashMap::new(),
            &host.market,
            &mut tools,
            true,
        )
        .unwrap();
    assert!(prompt.contains("整理财务发票") && !prompt.contains(['甲', '乙']));
    assert!(turn.recalled.is_empty() && tools.descriptors.is_empty());
    let q = "/one 整理票据\n第二条";
    let c = catalog(q);
    let p = c
        .resolve(
            q,
            &mut turn,
            &HashMap::new(),
            &host.market,
            &mut tools,
            true,
        )
        .unwrap();
    assert!(p.len() < 17000 && p.contains('甲') && !p.contains('乙') && p.contains("15999"));
    assert_eq!(turn.recalled, ["one"]);
    assert!(turn.procedures.is_empty());
    let user: Value = serde_json::from_str(&c.user_message(q)).unwrap();
    assert_eq!(user["arguments"], "整理票据\n第二条");
    let read = |name: &str, o: usize| {
        ToolCall::new(
            "id",
            "read_skill_file",
            json!({"skill":name,"path":"SKILL.md","offset":o}),
        )
    };
    assert!(tools.execute(&read("two", 0)).await.is_err());
    assert!(tools.execute(&read("one", 1)).await.is_err());
    assert_eq!(
        tools.execute(&read("one", 15999)).await.unwrap()["next_offset"],
        30999
    );
    let auto = "请整理财务发票";
    let mut hit = Turn::default();
    catalog(auto)
        .resolve(
            auto,
            &mut hit,
            &HashMap::new(),
            &host.market,
            &mut Toolbox::default(),
            true,
        )
        .unwrap();
    assert!(
        hit.recalled.is_empty(),
        "identical descriptions should abstain"
    );
    assert!(hit.skill_log[0].contains("匹配接近"));
    let mut unique = Turn::default();
    SkillCatalog::build(Desk::default(), [&a], auto)
        .unwrap()
        .resolve(
            auto,
            &mut unique,
            &HashMap::new(),
            &host.market,
            &mut Toolbox::default(),
            true,
        )
        .unwrap();
    assert_eq!(unique.recalled, ["one"]);
}

#[tokio::test]
async fn conflicts_are_checked_on_both_writes_and_legacy_data_does_not_break_chat() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let a = install(&host, skill(&root.join("first"), "report", "", "first")).await;
    let b = install(&host, skill(&root.join("second"), "report", "", "second")).await;
    host.dispatch(toggle(&a.id, true)).await.unwrap();
    assert!(
        host.dispatch(toggle(&b.id, true))
            .await
            .unwrap_err()
            .contains("同名")
    );
    assert!(
        host.dispatch(local("report"))
            .await
            .unwrap_err()
            .contains("重名")
    );
    host.dispatch(toggle(&a.id, false)).await.unwrap();
    host.dispatch(local("report")).await.unwrap();
    assert!(host.dispatch(toggle(&b.id, true)).await.is_err());
    let desk = host.lock().unwrap().saved.data.desks[0].clone();
    let legacy = SkillCatalog::build(desk.clone(), [&a, &b], "你好").unwrap();
    assert_eq!(legacy.warnings.len(), 1);
    assert!(legacy.desk.entries.is_empty());
    assert!(SkillCatalog::build(desk, [&a, &b], "/report").is_err());
    assert!(
        host.dispatch(skill(
            &root.join("bad"),
            "not callable",
            "disable-model-invocation: true\n",
            "test"
        ))
        .await
        .is_err()
    );
}

#[tokio::test]
async fn partial_bundles_surface_missing_requirements_and_restrict_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let bundle = root.join("bundle");
    skill(
        &bundle.join("skills/blocked"),
        "blocked",
        "metadata: {openclaw: {requires: {bins: [no-such-binary-xihe-196]}}}\n",
        "not available",
    );
    skill(
        &bundle.join("skills/ready"),
        "ready",
        "allowed-tools: [inspect]\n",
        "ready body",
    );
    fs::write(
        bundle.join("plugin.json"),
        r#"{"name":"pack","skills":"skills"}"#,
    )
    .unwrap();
    let addon = install(
        &host,
        Request::Install {
            source: bundle.display().to_string(),
            plugin: true,
            icon: None,
            trusted: true,
        },
    )
    .await;
    assert!(addon.missing.is_empty());
    assert_eq!(addon.index[0].missing, ["no-such-binary-xihe-196"]);
    host.dispatch(toggle(&addon.id, true)).await.unwrap();
    assert!(
        matches!(SkillCatalog::build(Desk::default(),[&addon],"/blocked"),Err(e) if e.contains("no-such-binary"))
    );
    let mut tools = Toolbox::default();
    let c = SkillCatalog::build(Desk::default(), [&addon], "/ready").unwrap();
    assert!(
        c.resolve(
            "/ready",
            &mut Turn::default(),
            &HashMap::new(),
            &host.market,
            &mut tools,
            true
        )
        .is_err()
    );
    tools.descriptors = vec![
        ToolDescriptor::new("inspect", "safe"),
        ToolDescriptor::new("delete", "not allowed"),
    ];
    c.resolve(
        "/ready",
        &mut Turn::default(),
        &HashMap::new(),
        &host.market,
        &mut tools,
        true,
    )
    .unwrap();
    assert_eq!(tools.descriptors.len(), 1);
    assert_eq!(tools.descriptors[0].name, "inspect");
    assert!(
        tools
            .execute(&ToolCall::new("id", "delete", json!({})))
            .await
            .unwrap_err()
            .contains("未授权")
    );
}

#[tokio::test]
async fn openclaw_and_hermes_gate_commands_matching_and_live_toolsets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let hidden=install(&host,skill(&root.join("hidden"),"hidden","user-invocable: false\nmetadata: {openclaw:{always:true,requires:{bins:['missing-xihe-anywhere']}}}\n","automatic")).await;
    assert!(hidden.missing.is_empty());
    let result = host.dispatch(toggle(&hidden.id, true)).await.unwrap();
    assert_eq!(result["skill_menu"]["main"], json!([]));
    assert!(SkillCatalog::build(Desk::default(), [&hidden], "/hidden").is_err());
    assert_eq!(
        SkillCatalog::build(Desk::default(), [&hidden], "整理财务发票")
            .unwrap()
            .desk
            .entries
            .len(),
        1
    );
    let wrong = install(
        &host,
        skill(
            &root.join("wrong"),
            "wrong",
            "metadata: {clawdbot: {always: true, os: [nonexistent]}}\n",
            "no",
        ),
    )
    .await;
    assert!(!wrong.missing.is_empty());
    let dependency = "platforms: [macos, linux, windows]\nmetadata:\n  hermes:\n    tags: [accounting]\n    category: books\n    requires_toolsets: [inspect]\n    fallback_for_toolsets: [web]\n";
    let special = install(
        &host,
        skill(&root.join("hermes"), "special", dependency, "body"),
    )
    .await;
    assert!(special.missing.is_empty());
    let result = host.dispatch(toggle(&special.id, true)).await.unwrap();
    assert_eq!(result["skill_menu"]["main"], json!([]));
    let mut tools = Toolbox::default();
    let build = |tools: &Toolbox| {
        SkillCatalog::with_tools(Desk::default(), [&special], "accounting", tools).unwrap()
    };
    assert!(build(&tools).desk.entries.is_empty());
    tools.descriptors.push(ToolDescriptor::new("inspect", "ok"));
    assert!(
        build(&tools).desk.entries[0]
            .body
            .contains("accounting books")
    );
    tools
        .descriptors
        .push(ToolDescriptor::new("read_page", "web"));
    assert!(build(&tools).desk.entries.is_empty());
    assert!(SkillCatalog::with_tools(Desk::default(), [&special], "/special", &tools).is_err());
}
