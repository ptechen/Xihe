//! 独立评测、技能组合与版本切换。
use serde_json::json;
use xihe::{agent_llm::ToolDescriptor, *};

fn lookup(id: &str) -> Case {
    Case::exact(id, format!("find {id}"), "A").fixture(
        ToolDescriptor::new("lookup", "find").with_required_string("key", "id"),
        vec![(json!({"key":id}), "A".into())],
    )
}

fn correct(id: &str) -> LlmService {
    LlmService::from_provider(MockProvider::with_script([
        Reply::tool("lookup", json!({"key":id})),
        Reply::text("A"),
    ]))
}

#[tokio::test]
async fn evaluation_uses_paired_cases_without_replaying_or_leaking_answers() {
    assert!(Benchmark::new("", vec![lookup("a"), lookup("a")]).is_err());
    let suite = Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
    let base = suite
        .run(None, |_| {
            LlmService::from_provider(MockProvider::text("wrong"))
        })
        .await
        .unwrap();
    let skill = Skill::sequence(["lookup"]).unwrap();
    let report = suite.run(Some(&skill), correct).await.unwrap();
    assert_eq!(report.passed(), 2);
    assert_eq!(report.samples[0].trace, ["lookup"]);
    assert_eq!(report.costs()[2], 2);
    assert!(report.improves(&base));
    assert!(!base.improves(&report));
    assert!(!report.improves(&report));
    assert!(
        suite
            .run(None, |_| LlmService::from_provider(ReplayProvider::new(
                Journal::new()
            )))
            .await
            .is_err()
    );
    let other = Benchmark::new("", vec![lookup("a"), lookup("c")])
        .unwrap()
        .run(None, correct)
        .await
        .unwrap();
    assert!(!other.improves(&base));
}

#[tokio::test]
async fn bad_fixture_calls_and_invalid_grades_are_detected() {
    let suite = Benchmark::new("", vec![lookup("a")]).unwrap();
    let report = suite.run(None, |_| correct("different")).await.unwrap();
    assert_eq!(report.costs()[0], 1);
    assert!(report.samples[0].trace.is_empty());
    let invalid = Benchmark::new("", vec![Case::graded("a", "task", |_| 101)]).unwrap();
    assert!(
        invalid
            .run(None, |_| LlmService::from_provider(MockProvider::text("x")))
            .await
            .is_err()
    );
}

#[test]
fn templates_require_known_parameters_and_preserve_composition() {
    let step = |s| SkillPlan::Steps(Skill::sequence([s]).unwrap());
    let plan = SkillPlan::Chain(vec![
        step("find"),
        SkillPlan::Choose {
            parameter: "mode".into(),
            branches: [
                ("fast".into(), step("read")),
                ("deep".into(), step("verify")),
            ]
            .into(),
        },
    ]);
    assert!(plan.resolve(&Default::default()).is_none());
    assert_eq!(
        plan.resolve(&[("mode".into(), "deep".into())].into())
            .unwrap()
            .tools(),
        ["find", "verify"]
    );
    assert!(Skill::sequence(["bad name"]).is_none());
    assert!(Skill::sequence(["x"; 17]).is_none());
}

#[tokio::test]
async fn promotion_needs_fresh_matched_independent_evidence() {
    let mut learning = Learning::new().require_benchmark();
    let skill = Skill::sequence(["lookup"]).unwrap();
    let suite = Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
    let run = |l: &Learning| {
        let mut i = 0;
        l.compete([
            Skill::sequence(["ignored"]).unwrap(),
            skill.clone(),
            skill.clone(),
        ])
        .run(&suite, move |id| {
            i += 1;
            if i <= 2 {
                LlmService::from_provider(MockProvider::text("wrong"))
            } else {
                correct(id)
            }
        })
    };
    let result = run(&learning).await.unwrap();
    assert_eq!(result.reports().len(), 2);
    assert_eq!(result.winner(), Some(&skill));
    assert!(!learning.clone().promote(result));
    let stale = run(&learning).await.unwrap();
    learning.propose(skill.clone());
    assert!(!learning.promote(stale));
    let result = run(&learning).await.unwrap();
    assert!(learning.promote(result));
    assert_eq!(learning.evolution().active().unwrap().skill, skill);
    let missing = Benchmark::new(
        "solve",
        vec![
            Case::exact("one", "first", "A"),
            Case::exact("two", "second", "A"),
        ],
    )
    .unwrap();
    assert!(
        learning
            .compete([])
            .run(&missing, |_| panic!("invalid baseline must not run"))
            .await
            .is_err()
    );
    assert!(learning.rollback());
    assert!(learning.evolution().active().is_none());
    let insufficient = Benchmark::new("", vec![lookup("a")]).unwrap();
    assert!(
        learning
            .compete([skill])
            .run(&insufficient, correct)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn automatic_evolution_validates_offline_only_after_verified_discovery() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut app = App::new();
    let mut tools = ToolRegistry::new();
    tools.register(LookupTool::new([("red", "A")]));
    let model = MockProvider::with_script((0..2).flat_map(|_| {
        [
            Reply::tool("lookup", json!({"term":"red"})),
            Reply::text("A"),
        ]
    }));
    app.insert_resource(tools)
        .insert_resource(LlmService::from_provider(model));
    app.add(ReactPlugin::new(4)).await.unwrap();
    app.add(
        LearningSystem::new()
            .with_evaluator(|_, _, answer| (answer == "A").then_some(Feedback::Accepted)),
    )
    .await
    .unwrap();
    let id = app.world_mut().spawn_with((
        ReactAgent::new("one", ""),
        Learning::new().require_benchmark(),
    ));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let suite = Benchmark::new("solve", vec![lookup("blue"), lookup("green")]).unwrap();
    let system = EvolutionSystem::new(id, suite, move |case| {
        if count.fetch_add(1, Ordering::Relaxed) < 2 {
            LlmService::from_provider(MockProvider::text("wrong"))
        } else {
            correct(case)
        }
    })
    .on_report(|reports, installed| {
        assert_eq!(reports.len(), 2);
        assert!(installed)
    });
    app.add_system(SystemSpec::new("validate", system));
    for n in 0..2 {
        app.world_mut()
            .get_mut::<ReactAgent>(id)
            .unwrap()
            .push_question("find red");
        app.run(3).await.unwrap();
        assert_eq!(
            app.world()
                .get::<Learning>(id)
                .unwrap()
                .evolution()
                .active()
                .is_some(),
            n == 1
        );
    }
    app.run(1).await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[tokio::test]
async fn competing_strategies_require_quality_before_call_savings() {
    let suite = Benchmark::new(
        "solve",
        ["a", "b"]
            .map(|id| {
                lookup(id).fixture(
                    ToolDescriptor::new("verify", "verify result"),
                    vec![(json!({}), "verified".into())],
                )
            })
            .into(),
    )
    .unwrap();
    let short = Skill::sequence(["lookup"]).unwrap();
    let long = Skill::sequence(["lookup", "verify"]).unwrap();
    for (simple_answer, winner) in [("wrong", &long), ("A", &short)] {
        let learning = Learning::new().require_benchmark();
        let mut calls = 0;
        let comparison = learning
            .compete([long.clone(), short.clone()])
            .run(&suite, |id| {
                let strategy = calls / 2;
                calls += 1;
                let read = Reply::tool("lookup", json!({"key":id}));
                LlmService::from_provider(match strategy {
                    0 => MockProvider::text("wrong"),
                    1 => MockProvider::with_script([
                        read,
                        Reply::tool("verify", json!({})),
                        Reply::text("A"),
                    ]),
                    _ => MockProvider::with_script([read, Reply::text(simple_answer)]),
                })
            })
            .await
            .unwrap();
        assert_eq!(comparison.reports().len(), 3);
        assert_eq!(comparison.reports()[1].costs()[2], 4);
        assert_eq!(comparison.reports()[2].costs()[2], 2);
        assert_eq!(comparison.winner(), Some(winner));
    }
}
