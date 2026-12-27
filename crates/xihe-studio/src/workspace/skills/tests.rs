use super::*;
#[cfg(target_os = "macos")]
use crate::tests::read_request;
use crate::tests::send_and_wait;
use std::path::Path;
#[cfg(target_os = "macos")]
use tokio::io::AsyncWriteExt;
use xihe_ecs_agent::agent_llm::{ToolCall, ToolDescriptor};

pub(super) fn skill(dir: &Path, name: &str, metadata: &str, body: &str) -> Request {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: 整理财务发票\n{metadata}---\n{body}"),
    )
    .unwrap();
    Request::Install {
        source: dir.display().to_string(),
        plugin: false,
        trusted: true,
        icon: None,
    }
}

pub(super) fn toggle(id: &str, enable: bool) -> Request {
    Request::Toggle {
        agent: "main".into(),
        id: id.into(),
        enable,
    }
}

pub(super) async fn install(host: &Arc<Workspace>, req: Request) -> Addon {
    let snap: Snapshot = serde_json::from_value(host.dispatch(req).await.unwrap()).unwrap();
    snap.data.addons.last().unwrap().clone()
}

fn local(name: &str) -> Request {
    Request::Desk {
        agent: "main".into(),
        model: "m".into(),
        action: DeskAction::Write {
            id: String::new(),
            title: name.into(),
            body: "先核对，再发布。".into(),
            skill: true,
            pinned: false,
            allowed: vec!["inspect".into()],
        },
    }
}

pub(super) fn setup(root: &Path, port: u16) -> Arc<Workspace> {
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("library.json"),
        json!({
            "models":[{"id":"m","name":"demo","base":format!("http://127.0.0.1:{port}/v1")}],
            "agents":[{"id":"main","name":"助手","model":"m"}]
        })
        .to_string(),
    )
    .unwrap();
    Arc::new(Workspace::open(app).unwrap())
}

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

async fn second_agent(host: &Arc<Workspace>) -> String {
    let snapshot = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "另一助手".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    snapshot["data"]["agents"][1]["id"].as_str().unwrap().into()
}

fn set(agent: &str, addon: &Addon, settings: BindingSettings) -> Request {
    Request::SetBinding {
        agent: agent.into(),
        id: addon.id.clone(),
        version: addon.version_id().into(),
        settings,
    }
}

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
async fn direct_dispatch_uses_only_the_callers_plugin_config_and_grants() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = setup(root, 1);
    let other = second_agent(&host).await;
    let src = root.join("plugin");
    skill(
        &src.join("skills/echo"),
        "echo",
        "command-dispatch: tool\ncommand-tool: show\ncommand-arg-mode: raw\ndisable-model-invocation: true\n",
        "call",
    );
    fs::write(
        src.join("openclaw.plugin.json"),
        r#"{"id":"demo","skills":["skills"],"configSchema":{}}"#,
    )
    .unwrap();
    fs::write(
        src.join("package.json"),
        r#"{"openclaw":{"extensions":["index.mjs"]}}"#,
    )
    .unwrap();
    fs::write(src.join("index.mjs"),r#"export default api=>api.registerTool({name:'show',execute:async(_,args)=>({details:{args,tag:api.pluginConfig.tag}})})"#).unwrap();
    let a = install(
        &host,
        Request::Install {
            source: src.display().to_string(),
            plugin: true,
            trusted: true,
            icon: None,
        },
    )
    .await;
    for (agent, tag) in [("main", "one"), (&other[..], "two")] {
        let config = Request::Configure {
            agent: agent.into(),
            id: a.id.clone(),
            version: a.version_id().into(),
            config: json!({"tag":tag,"token":"private-token"}).to_string(),
        };
        assert!(host.dispatch(config.clone()).await.is_err());
        host.dispatch(set(agent, &a, BindingSettings::default()))
            .await
            .unwrap();
        host.dispatch(config).await.unwrap();
        let result = host
            .dispatch(Request::Toggle {
                agent: agent.into(),
                id: a.id.clone(),
                enable: true,
            })
            .await
            .unwrap();
        assert!(!result.to_string().contains("private-token"));
        let room =
            crate::tests::send_with_approvals(&host, agent, "/echo 原文  空格\n换行", &["show"])
                .await;
        let state = host.lock().unwrap();
        let turn = &state
            .saved
            .data
            .rooms
            .iter()
            .find(|r| r.id == room)
            .unwrap()
            .turns[0];
        assert_eq!(turn.error, "");
        assert_eq!(turn.tools, ["show"]);
        let response: Value = serde_json::from_str(&turn.answer).unwrap();
        assert_eq!(
            response,
            json!({"tag":tag,"args":{"command":"原文  空格\n换行","commandName":"echo","skillName":"echo"}})
        );
    }
    let saved = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "复核".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let reviewer = saved["data"]["agents"][2]["id"].as_str().unwrap();
    let before = host.lock().unwrap().saved.data.rooms.len();
    let error = host
        .dispatch(Request::RunTask {
            agent: "main".into(),
            model: "m".into(),
            plan: Plan {
                review_last: true,
                peers: vec![format!("{other}:m"), format!("{reviewer}:m")],
                text: "/echo 待复核".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap_err();
    assert!(error.contains("顺序复核不能使用直调工具"), "{error}");
    assert_eq!(host.lock().unwrap().saved.data.rooms.len(), before);
    let mut settings = BindingSettings::default();
    settings
        .skills
        .entry("echo".into())
        .or_default()
        .blocked_tools
        .push("show".into());
    host.dispatch(set("main", &a, settings)).await.unwrap();
    let room = send_and_wait(&host, "main", "/echo blocked").await;
    {
        let state = host.lock().unwrap();
        let turn = &state
            .saved
            .data
            .rooms
            .iter()
            .find(|r| r.id == room)
            .unwrap()
            .turns[0];
        assert!(turn.error.contains("直调工具") && turn.tools.is_empty());
    }
    let denied = BindingSettings {
        blocked_tools: vec!["show".into()],
        ..Default::default()
    };
    host.dispatch(set("main", &a, denied)).await.unwrap();
    let snapshot = host.snapshot().unwrap();
    assert!(
        snapshot["skill_menu"]["main"][0]["issue"]
            .as_str()
            .unwrap()
            .contains("show")
    );
    assert_eq!(snapshot["skill_menu"][&other][0]["issue"], "");
    host.dispatch(toggle(&a.id, false)).await.unwrap();
    assert_eq!(host.lock().unwrap().config.len(), 2);
    host.dispatch(Request::Unbind {
        agent: "main".into(),
        id: a.id,
    })
    .await
    .unwrap();
    assert_eq!(host.lock().unwrap().config.len(), 1);
    let packages = {
        let s = host.lock().unwrap();
        s.packages(&s.saved.data.agents[1])
    };
    fs::write(
        root.join("app/packages")
            .join(packages[0].0.version_id())
            .join("content/index.mjs"),
        "changed",
    )
    .unwrap();
    assert!(
        Toolbox::load(&host.market, &packages, &other)
            .await
            .is_err()
    );
    assert!(!host.persisted().to_string().contains("private-token"));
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
