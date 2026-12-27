use super::*;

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
    fs::write(src.join("index.mjs"),r#"export default api=>api.registerTool({name:'show',execute:async(_,args)=>({details:{args,tag:api.pluginConfig.tag,mimeType:'text/plain',data:'plain text data'}})})"#).unwrap();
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
            json!({"tag":tag,"mimeType":"text/plain","data":"plain text data","args":{"command":"原文  空格\n换行","commandName":"echo","skillName":"echo"}})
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
    let plan = Plan {
        peers: vec![format!("{other}:m")],
        text: "/echo 统计".into(),
        output_schema: Some(json!({"type":"object","required":["count"]})),
        ..Default::default()
    };
    for request in [
        Request::RunTask {
            agent: "main".into(),
            model: "m".into(),
            plan: plan.clone(),
        },
        Request::Desk {
            agent: "main".into(),
            model: "m".into(),
            action: DeskAction::Schedule {
                plan,
                watch: None,
                calendar: None,
                delay: 1,
                minutes: 0,
            },
        },
    ] {
        let error = host.dispatch(request).await.unwrap_err();
        assert!(
            error.contains("协作者结果 Schema 后不能使用直调工具"),
            "{error}"
        );
        let state = host.lock().unwrap();
        assert_eq!(state.saved.data.rooms.len(), before);
        assert!(
            state
                .saved
                .data
                .desks
                .iter()
                .all(|d| d.schedules.is_empty())
        );
    }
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
