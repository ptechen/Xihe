//! 组合运行时、并行目标与受控技能的端到端测试。
use serde_json::json;
use xihe::agent_skill::workflow::{SkillCompiler, WorkflowCase};
use xihe::*;
fn tools() -> ToolRegistry {
    let mut t = ToolRegistry::new();
    t.register(EchoTool);
    t.register(LookupTool::new([("key", "42")]));
    t
}
fn profile() -> WorkerProfile {
    WorkerProfile::default().offer("qa", 1, &[], "read")
}
fn model(answer: &str) -> LlmService {
    LlmService::from_provider(MockProvider::echo(answer))
}
#[tokio::test]
async fn managed_reflection_and_bounded_discovery() {
    let critic = MockProvider::with_script([
        Reply::text(r#"{"cause":"arguments","steps":["echo"]}"#),
        Reply::text(r#"{"cause":"verification","steps":["lookup"]}"#),
    ]);
    let mut builder = AgentRuntime::configure(model("wrong"), tools());
    let id = builder
        .register(
            ReactAgent::new("alice", ""),
            Learning::new().require_benchmark(),
            profile(),
        )
        .unwrap();
    let mut rt = builder
        .learning(LearningSystem::new().with_evaluator(|_, _, _| Some(Feedback::Rejected)))
        .reflection(
            ReflectionSystem::new(
                id,
                LlmService::from_provider(critic.clone()),
                ["lookup", "echo"],
            )
            .with_rounds(2),
        )
        .build()
        .await
        .unwrap();
    rt.submit(id, "redacted question").unwrap();
    assert!(rt.submit(id, "do not replace").is_err());
    rt.run(5).await.unwrap();
    let world = rt.app().world();
    let d = world.get::<Learning>(id).unwrap().diagnosis().unwrap();
    assert_eq!(critic.call_count(), 2);
    assert_eq!(d.alternatives.len(), 1);
    assert!(!format!("{:?}", critic.last_request()).contains("redacted question"));
    let planner = Planner::new(
        model(r#"{"target":"qa","request":"check"}"#),
        "verify response",
        ["qa"],
    );
    let mut agenda = Agenda::default();
    assert!(
        agenda
            .discover_goal(world, "alice", &planner, 1, |_| false)
            .await
            .is_err()
    );
    assert_eq!(
        agenda
            .discover_goal(world, "alice", &planner, 1, |g| g.request == "check")
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        agenda
            .discover_goal(world, "alice", &planner, 1, |_| true)
            .await
            .unwrap(),
        None
    );
}
async fn lane(name: &str) -> AgentRuntime {
    let mut b = AgentRuntime::configure(model("42"), tools());
    b.register(ReactAgent::new(name, ""), Learning::new(), profile())
        .unwrap();
    b.lane(GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap()
}
#[tokio::test]
async fn isolated_parallel_goals_wait_for_both_dependencies() {
    let mut lanes = [lane("a").await, lane("b").await];
    let mut a = Agenda::default();
    let goal = |q: &str| Goal {
        first: SubGoal::new("qa", q),
        revisions: 0,
    };
    let x = a.enqueue(goal("x"), 1, &[]).unwrap();
    let y = a.enqueue(goal("y"), 2, &[]).unwrap();
    let z = a.enqueue(goal("z"), 3, &[x, y]).unwrap();
    a.run_parallel(&mut lanes, 1).await.unwrap();
    assert!(matches!(a.state(x), Some(GoalState::Running)));
    assert!(matches!(a.state(y), Some(GoalState::Running)));
    assert_eq!(a.state(z), Some(&GoalState::Pending));
    lanes.swap(0, 1);
    assert!(a.run_parallel(&mut lanes, 1).await.is_err());
    lanes.swap(0, 1);
    let mut a: Agenda = serde_json::from_slice(&serde_json::to_vec(&a).unwrap()).unwrap();
    for _ in 0..8 {
        a.run_parallel(&mut lanes, 4).await.unwrap();
    }
    for id in [x, y, z] {
        assert_eq!(a.state(id), Some(&GoalState::Done(Ok(()))));
    }
}
#[tokio::test]
async fn generated_program_requires_independent_sandbox_cases() {
    let tools = tools();
    let compiler = SkillCompiler::new(&tools, ["echo"]);
    let source = r#"[{"tool":"echo","inputs":{"text":"/value"}}]"#;
    let program = compiler
        .synthesize(&model(source), "echo an input")
        .await
        .unwrap();
    assert!(
        compiler
            .compile(&source.replace("echo", "lookup"))
            .is_none()
    );
    assert!(
        compiler
            .compile(r#"[{"tool":"echo","inputs":{},"recover":0}]"#)
            .is_none()
    );
    assert!(
        compiler
            .compile(r#"[{"tool":"echo","inputs":{},"shell":"id"}]"#)
            .is_none()
    );
    let cases = ["a", "b"].map(|k| WorkflowCase {
        id: k.into(),
        inputs: json!({"value":k}),
        expected: vec![("echo".into(), json!({"text":k}), ToolOutcome::text(k))],
    });
    let mut l = Learning::new();
    assert!(
        l.publish_program(program.clone(), &tools, &cases[..1])
            .is_none()
    );
    assert!(l.publish_program(program, &tools, &cases).is_some());
    assert!(l.withdraw_workflow());
    assert_eq!(l.workflow_version(), None);
}

#[tokio::test]
async fn adapt_and_capture_only_reviewed_training_questions() {
    let corpus = std::sync::Arc::new(std::sync::Mutex::new(Corpus::default()));
    let sys = LearningSystem::new()
        .with_evaluator(|_, _, a| {
            Some(if a == "bad" {
                Feedback::Rejected
            } else {
                Feedback::Accepted
            })
        })
        .with_training_corpus(corpus.clone(), |_, q, a| Some((q.to_owned(), a.to_owned())));
    let mut b = AgentRuntime::configure(model("bad"), tools());
    let id = b
        .register(
            ReactAgent::new("trainer", ""),
            Learning::new().with_adaptive_policy(4),
            profile(),
        )
        .unwrap();
    let mut r = b.learning(sys).build().await.unwrap();
    for _ in 0..4 {
        r.submit(id, "private").unwrap();
        r.run(3).await.unwrap();
    }
    assert_eq!(corpus.lock().unwrap().counts(), (0, 0));
    let l = r.app().world().get::<Learning>(id).unwrap();
    assert_eq!(l.stats().thresholds, [3, 2]);
    #[cfg(feature = "persist")]
    {
        let copy: Learning = serde_json::from_slice(&serde_json::to_vec(l).unwrap()).unwrap();
        assert_eq!(copy.stats().adaptive_windows, Some(1));
        r.app_mut().world_mut().insert(id, copy);
    }
    r.app_mut().insert_resource(model("good"));
    let sample = |group| {
        (0..100)
            .map(|n| format!("q{n}"))
            .find(|q| Corpus::partition(q) == group)
            .unwrap()
    };
    for group in [
        Partition::Holdout,
        Partition::Train,
        Partition::Train,
        Partition::Train,
    ] {
        r.submit(id, &sample(group)).unwrap();
        r.run(3).await.unwrap();
    }
    let stats = r.app().world().get::<Learning>(id).unwrap().stats();
    assert_eq!(stats.thresholds, [2, 1]);
    assert_eq!(stats.adaptive_windows, Some(2));
    assert_eq!(corpus.lock().unwrap().counts(), (1, 0));
}

#[tokio::test]
async fn runtime_discovers_a_single_authorized_remediation() {
    let planning = MockProvider::echo(r#"{"target":"qa","request":"fix"}"#);
    let llm = MockProvider::with_script([Reply::text("bad"), Reply::text("good")]);
    let mut b = AgentRuntime::configure(LlmService::from_provider(llm.clone()), tools());
    let id = b
        .register(ReactAgent::new("qa-worker", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = b
        .learning(LearningSystem::new().with_evaluator(|_, _, a| {
            Some(if a == "bad" {
                Feedback::Rejected
            } else {
                Feedback::Accepted
            })
        }))
        .discovery(GoalDiscovery::new(
            id,
            Planner::new(
                LlmService::from_provider(planning.clone()),
                "repair",
                ["qa"],
            ),
            1,
            |g| g.request == "fix",
        ))
        .agenda(Agenda::new(3), GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    rt.submit(id, "original").unwrap();
    for _ in 0..8 {
        rt.run(4).await.unwrap();
    }
    assert_eq!(planning.call_count(), 1);
    assert_eq!(llm.call_count(), 2);
    assert_eq!(
        rt.app().world().resource::<Agenda>().unwrap().state(1),
        Some(&GoalState::Done(Ok(())))
    );
}
#[tokio::test]
async fn workflow_author_runs_after_evidence_and_uses_a_bounded_budget() {
    let author = MockProvider::echo(r#"[{"tool":"echo","inputs":{"text":"/value"}}]"#);
    let cases = ["a", "b"].map(|k| WorkflowCase {
        id: k.into(),
        inputs: json!({"value":k}),
        expected: vec![("echo".into(), json!({"text":k}), ToolOutcome::text(k))],
    });
    let mut b = AgentRuntime::configure(model("good"), tools());
    let id = b
        .register(ReactAgent::new("qa-worker", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = b
        .learning(LearningSystem::new().with_evaluator(|_, _, _| Some(Feedback::Accepted)))
        .workflow(WorkflowSystem::new(id, 2, cases.into()).with_author(
            LlmService::from_provider(author.clone()),
            "echo value",
            ["echo"],
            1,
        ))
        .build()
        .await
        .unwrap();
    for q in ["one", "two", "three", "four"] {
        rt.submit(id, q).unwrap();
        rt.run(2).await.unwrap();
    }
    assert_eq!(author.call_count(), 1);
    assert!(
        rt.app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .workflow_version()
            .is_some()
    );
}

#[tokio::test]
async fn policy_search_explores_then_prefers_the_higher_review_rate() {
    let mut b = AgentRuntime::configure(model("answer"), tools());
    let id = b
        .register(
            ReactAgent::new("meta", ""),
            Learning::new().require_benchmark().with_policy_search(4),
            profile(),
        )
        .unwrap();
    let mut rt = b.build().await.unwrap();
    for n in 0..96 {
        rt.submit(id, "test").unwrap();
        rt.run(3).await.unwrap();
        let l = rt.app().world().get::<Learning>(id).unwrap();
        let thresholds = l.stats().thresholds;
        assert!(thresholds[0] >= 2 && thresholds[1] >= 1);
        let verdict = if thresholds == [3, 2] {
            Feedback::Accepted
        } else {
            Feedback::Rejected
        };
        let key = l.experiences().back().unwrap().key();
        assert!(rt.review(id, key, verdict));
        #[cfg(feature = "persist")]
        if n == 48 {
            let l = rt.app().world().get::<Learning>(id).unwrap();
            let restored: Learning =
                serde_json::from_slice(&serde_json::to_vec(l).unwrap()).unwrap();
            rt.app_mut().world_mut().insert(id, restored);
        }
        let _ = n;
    }
    let l = rt.app_mut().world_mut().get_mut::<Learning>(id).unwrap();
    let trials = l.stats().policy_trials.unwrap();
    assert!(trials[0] > 0 && trials[2] > 0 && trials[1] > trials[0] + trials[2]);
    assert_eq!(trials.iter().sum::<u64>(), 24);
    assert!(l.evolution().active().is_none());
    l.set_adaptive_policy(None);
    assert_eq!(l.stats().thresholds, [2, 1]);
}
