//! 宿主工作流的权限、版本和分支。
use serde_json::json;
use xihe_ecs_agent::{agent_skill::workflow::*, *};

fn step() -> SkillStep {
    let mut step = SkillStep::new("echo", Route::Passed);
    step.arguments
        .insert("text".into(), Argument::Input("/value".into()));
    step.expected = Some(("/ok".into(), json!(true)));
    step
}

#[test]
fn workflow_checks_inputs_freezes_versions_and_stops_denied_calls() {
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    let first = SkillWorkflow::new(vec![step()])
        .unwrap()
        .requires("/mode", json!("read"));
    let mut history = WorkflowHistory::default();
    history.publish(first.clone().then(first.clone()).unwrap(), 2);
    let input = json!({"value":"hello","mode":"read"});
    assert!(
        history
            .start("request", &json!({"mode":"read"}), &tools)
            .is_none()
    );
    assert!(
        history
            .start("request", &json!({"value":"hello"}), &tools)
            .is_none()
    );
    assert!(
        history
            .start("request", &input, &ToolRegistry::new())
            .is_none()
    );
    let mut run = history.start("request", &input, &tools).unwrap();
    history.publish(first, 2);
    assert_eq!(run.version(), 1);
    let a = run.proposal().unwrap().clone();
    assert_eq!(a.arguments, json!({"text":"hello"}));
    assert!(!run.observe(&a, &ToolOutcome::awaiting_approval("pending")));
    let passed = ToolOutcome::ok(json!({"ok":true}), "ok");
    assert!(run.observe(&a, &passed));
    assert!(!run.observe(&a, &passed));
    let b = run.proposal().unwrap().clone();
    assert!(run.observe(&b, &passed));
    assert_eq!(run.candidate().unwrap().tools(), ["echo", "echo"]);
    history.rollback();
    let mut run = history.start("another", &input, &tools).unwrap();
    assert_eq!(run.version(), 1);
    let call = run.proposal().unwrap().clone();
    assert!(run.observe(&call, &ToolOutcome::refused("no")));
    assert_eq!(run.route(), Route::Failed);
}

#[test]
fn recovery_is_readonly_and_cannot_create_false_evidence() {
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    let mut first = step();
    first.recovery = Route::Step(0);
    assert!(SkillWorkflow::new(vec![first.clone()]).is_none());
    first.recovery = Route::Step(1);
    let mut history = WorkflowHistory::default();
    history.publish(SkillWorkflow::new(vec![first, step()]).unwrap(), 2);
    let mut run = history
        .start("r", &json!({"value":"hello"}), &tools)
        .unwrap();
    for ok in [false, true] {
        let call = run.proposal().unwrap().clone();
        assert!(run.observe(&call, &ToolOutcome::ok(json!({"ok":ok}), "test")));
    }
    assert_eq!(run.route(), Route::Passed);
    assert!(run.candidate().is_none());
}

#[test]
fn checked_publication_requires_recovery_coverage_and_matching_arguments() {
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    let mut first = step();
    first.recovery = Route::Step(1);
    let flow = SkillWorkflow::new(vec![first, step()]).unwrap();
    let fixture = |id: &str, recover: bool| {
        let mut expected = vec![];
        if recover {
            expected.push((
                "echo".into(),
                json!({"text":id}),
                ToolOutcome::error("unavailable"),
            ));
        }
        expected.push((
            "echo".into(),
            json!({"text":id}),
            ToolOutcome::ok(json!({"ok":true}), "ok"),
        ));
        WorkflowCase {
            id: id.into(),
            inputs: json!({"value":id}),
            expected,
        }
    };
    let mut history = WorkflowHistory::default();
    assert!(
        history
            .publish_checked(
                flow.clone(),
                &registry,
                &[fixture("a", false), fixture("b", false)],
                2
            )
            .is_none()
    );
    assert_eq!(
        history.publish_checked(
            flow,
            &registry,
            &[fixture("a", false), fixture("b", true)],
            2
        ),
        Some(1)
    );
}
