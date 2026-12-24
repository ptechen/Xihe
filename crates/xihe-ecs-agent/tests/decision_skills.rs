//! 条件与参数的隔离、外部说明版本和权限控制。
#![cfg(feature = "tasks")]
use serde_json::json;
use std::{collections::BTreeMap, fs};
use xihe_ecs_agent::{agent_llm::ToolCall, agent_tasks::*, *};

#[test]
fn imported_skills_are_data_and_cannot_expand_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("read-note");
    fs::create_dir_all(path.join("references")).unwrap();
    fs::write(path.join("references/note"), "sample").unwrap();
    fs::write(path.join("SKILL.md"),"---\nname: read-note\ndescription: Load a note\nallowed-tools: echo\ncompatibility: local\n---\nread references/note").unwrap();
    let mut skills = SkillDirectory::discover(dir.path()).unwrap();
    let s = skills.first_mut().unwrap();
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    let limits = Guardrails::new().allow_tools(["echo", "other"]);
    assert!(s.activate(&limits, &registry, |_| true).is_err());
    let version = s.version().to_string();
    s.enable(Some(&version));
    assert!(s.activate(&limits, &registry, |_| false).is_err());
    assert!(s.activate(&limits, &ToolRegistry::new(), |_| true).is_err());
    assert!(
        s.activate(&Guardrails::new().allow_tools(["other"]), &registry, |_| {
            true
        })
        .is_err()
    );
    let approved = s.activate(&limits, &registry, |s| s == "local").unwrap();
    assert!(approved.limits.check_tool("other").is_err());
    assert_eq!(s.resource("references/note").unwrap(), "sample");
    assert!(s.resource("references/../SKILL.md").is_err());
    assert!(s.resource("scripts/run.sh").is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../SKILL.md", path.join("references/link")).unwrap();
        assert!(s.resource("references/link").is_err());
    }
    fs::write(path.join("SKILL.md"), "changed").unwrap();
    assert!(s.activate(&limits, &registry, |_| true).is_err());
}

#[tokio::test]
async fn same_tool_binds_different_fields_and_abstains_on_conflict() {
    let mut memory = SemanticMemory::default();
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    let ctx = |value: &str| BTreeMap::from([("kind".to_owned(), value.to_owned())]);
    let fields = json!({"title":"new title","body":"new body"});
    for (i, kind) in ["title", "title", "body", "body", "title", "title"]
        .iter()
        .enumerate()
    {
        let inputs = json!({"title":format!("title-{i}"),"body":format!("body-{i}")});
        let args = json!({"text":inputs[*kind]});
        let mut builder = AgentRuntime::configure(
            LlmService::from_provider(MockProvider::with_script([
                Reply::tool("echo", args.clone()),
                Reply::text("ok"),
            ])),
            registry.clone(),
        );
        let id = builder
            .register(
                ReactAgent::new("worker", ""),
                Learning::new(),
                WorkerProfile::default(),
            )
            .unwrap();
        let mut rt = builder.build().await.unwrap();
        rt.submit(id, "summarize").unwrap();
        rt.run(4).await.unwrap();
        let key = rt
            .app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .experiences()
            .back()
            .unwrap()
            .key();
        assert!(rt.review(
            id,
            key,
            if i == 4 {
                Feedback::Rejected
            } else {
                Feedback::Accepted
            }
        ));
        let e = rt
            .app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .experiences()
            .back()
            .unwrap();
        let call = ToolCall::new("1", "echo", args);
        let kind = if i == 5 { "body" } else { kind };
        assert!(memory.observe(e, &ctx(kind), &inputs, &call));
        assert!(!memory.observe(e, &ctx(kind), &inputs, &call));
        let suggest =
            |kind: &str| memory.suggest(&ctx(kind), &fields, &registry, &Guardrails::new());
        assert!(suggest("unknown").is_none());
        if i == 3 {
            for k in ["title", "body"] {
                let advice = suggest(k).unwrap();
                assert_eq!(advice.call.arguments["text"], fields[k]);
                assert_eq!(advice.support, 2);
                assert!(!advice.reason.contains("new title"));
            }
            assert!(
                memory
                    .suggest(
                        &ctx(kind),
                        &fields,
                        &registry,
                        &Guardrails::new().allow_tools(["other"])
                    )
                    .is_none()
            );
        }
        if i >= 4 {
            assert!(suggest(kind).is_none());
        }
    }
}
