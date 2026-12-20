//! 独立评测、技能组合与版本切换。
use serde_json::json;
use xihe_ecs_agent::{agent_llm::ToolDescriptor, *};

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
async fn comparison_requires_both_runs_to_finish() {
    let suite = Benchmark::new("solve", vec![lookup("a")]).unwrap();
    let exhausted = suite
        .run(None, |_| {
            LlmService::from_provider(MockProvider::with_script(
                (0..8).map(|_| Reply::tool("lookup", json!({"key":"a"}))),
            ))
        })
        .await
        .unwrap();
    let mut success = suite.run(None, correct).await.unwrap();
    assert!(!exhausted.samples[0].finished);
    assert!(!success.improves(&exhausted));

    let wrong = suite
        .run(None, |_| {
            LlmService::from_provider(MockProvider::text("wrong"))
        })
        .await
        .unwrap();
    assert!(success.improves(&wrong));
    success.samples[0].finished = false;
    assert!(!success.improves(&wrong));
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

#[tokio::test]
async fn matching_aliases_cannot_hide_a_model_change_between_or_within_cases() {
    use xihe_ecs_agent::agent_llm::GenerationResponse;
    let suite = Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
    let skill = Skill::sequence(["lookup"]).unwrap();
    for (base, first, last, eligible) in [
        ("A", "B", "B", false),
        ("A", "B", "A", false),
        ("A", "A", "B", false),
        (" ", " ", " ", false),
        ("A", "A", "A", true),
    ] {
        let mut calls = 0;
        let comparison = Learning::new()
            .compete([skill.clone()])
            .run(&suite, |id| {
                calls += 1;
                let script = if calls <= 2 {
                    vec![Reply::Response(
                        GenerationResponse::text("wrong").with_model(base),
                    )]
                } else {
                    vec![
                        Reply::Response(
                            Reply::tool("lookup", json!({"key":id}))
                                .response()
                                .unwrap()
                                .with_model(first),
                        ),
                        Reply::Response(GenerationResponse::text("A").with_model(last)),
                    ]
                };
                LlmService::from_provider(MockProvider::with_script(script).with_model("alias"))
            })
            .await
            .unwrap();
        assert_eq!(comparison.reports()[1].passed(), 2);
        let sample = &comparison.reports()[1].samples[0];
        assert_eq!(sample.model, "alias");
        assert_eq!(sample.response_models, [first, last]);
        assert_eq!(
            comparison.winner().is_some(),
            eligible,
            "baseline {base}, candidate {first}, {last}"
        );
    }
}

#[tokio::test]
async fn failed_benchmarks_require_relevant_evidence_or_explicit_renomination() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut app = App::new();
    let mut tools = ToolRegistry::new();
    tools.register(LookupTool::new([("red", "A")]));
    let lookup_turn = || Reply::tool("lookup", json!({"term":"red"}));
    app.insert_resource(tools)
        .insert_resource(LlmService::from_provider(MockProvider::with_script([
            lookup_turn(),
            Reply::text("A"),
            lookup_turn(),
            Reply::text("A"),
            Reply::text("unrelated"),
            lookup_turn(),
            Reply::text("A"),
            Reply::text("unrelated"),
        ])));
    app.add(ReactPlugin::new(4)).await.unwrap();
    app.add(LearningSystem::new().with_evaluator(|_, _, _| Some(Feedback::Accepted)))
        .await
        .unwrap();
    let id = app.world_mut().spawn_with((
        ReactAgent::new("one", ""),
        Learning::new().require_benchmark(),
    ));
    let suite = Benchmark::new("solve", vec![lookup("blue"), lookup("green")]).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let system = EvolutionSystem::new(id, suite, move |_| {
        count.fetch_add(1, Ordering::Relaxed);
        LlmService::from_provider(MockProvider::text("incorrect"))
    });
    app.add_system(SystemSpec::new("validate", system));
    for expected in [0, 4, 4, 8, 8] {
        app.world_mut()
            .get_mut::<ReactAgent>(id)
            .unwrap()
            .push_question("next");
        app.run(4).await.unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), expected);
        #[cfg(feature = "persist")]
        if expected == 4 {
            // 恢复后 Learning 的运行期身份改变，已评测的证据仍然不能触发重复调用。
            let learning = app.world_mut().get_mut::<Learning>(id).unwrap();
            *learning = serde_json::from_slice(&serde_json::to_vec(&*learning).unwrap()).unwrap();
        }
    }
    let learning = app.world_mut().get_mut::<Learning>(id).unwrap();
    assert!(learning.propose(Skill::sequence(["lookup"]).unwrap()));
    app.run(1).await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 12);
    let learning = app.world_mut().get_mut::<Learning>(id).unwrap();
    assert!(learning.propose(Skill::sequence(["not_in_suite"]).unwrap()));
    app.run(1).await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 12);
}

// 不经过 MockProvider 的自动 token 估算，直接模拟网关缺报某轮 usage。
struct UsageProvider {
    usage: serde_json::Value,
    answer: &'static str,
    tool: &'static str,
}

#[async_trait::async_trait]
impl xihe_ecs_agent::agent_llm::Provider for UsageProvider {
    fn id(&self) -> &str {
        "usage"
    }
    fn default_model(&self) -> &str {
        "fixed"
    }
    async fn generate(
        &self,
        request: &xihe_ecs_agent::agent_llm::GenerationRequest,
    ) -> Result<xihe_ecs_agent::agent_llm::GenerationResponse, xihe_ecs_agent::agent_llm::LlmError>
    {
        use xihe_ecs_agent::agent_llm::*;
        if request.messages.last().unwrap().role != Role::Tool {
            return Ok(GenerationResponse::text("")
                .with_model("fixed")
                .with_usage(TokenUsage::new(10, 5))
                .with_tool_calls(vec![ToolCall::new("test", self.tool, json!({"key":"a"}))]));
        }
        parse_completion(json!({
            "model": "fixed",
            "choices":[{"message":{"content": self.answer}}],
            "usage": self.usage,
        }))
    }
}

#[tokio::test]
async fn one_missing_turn_cannot_win_on_token_cost() {
    let suite = Benchmark::new("solve", vec![lookup("a")]).unwrap();
    let run = |usage: serde_json::Value, answer| {
        suite.run(None, move |_| {
            LlmService::from_provider(UsageProvider {
                usage: usage.clone(),
                answer,
                tool: "lookup",
            })
        })
    };
    let base = run(json!({"prompt_tokens":30,"completion_tokens":5}), "A")
        .await
        .unwrap();
    let lower = run(json!({"prompt_tokens":20,"completion_tokens":5}), "A")
        .await
        .unwrap();
    assert!(lower.has_complete_usage());
    assert!(lower.improves(&base));
    for missing in [
        json!(null),
        json!({"prompt_tokens": 1}),
        json!({"completion_tokens": 1}),
    ] {
        let incomplete = run(missing, "A").await.unwrap();
        assert_eq!(incomplete.samples[0].spend.turns, 2);
        assert_eq!(incomplete.samples[0].usage_complete, [true, false]);
        assert!(!incomplete.has_complete_usage());
        assert!(!incomplete.improves(&base));
    }
    let partial_base = run(json!({"prompt_tokens":40}), "A").await.unwrap();
    assert!(!lower.improves(&partial_base));
    let wrong = run(json!(null), "wrong").await.unwrap();
    assert!(lower.improves(&wrong));
}

#[tokio::test]
async fn incomplete_usage_does_not_break_a_tie_between_qualified_skills() {
    let case = |id| {
        ["first", "second"]
            .into_iter()
            .fold(Case::exact(id, id, "A"), |case, tool| {
                case.fixture(
                    ToolDescriptor::new(tool, "lookup").with_required_string("key", "id"),
                    vec![(json!({"key":"a"}), "A".into())],
                )
            })
    };
    let suite = Benchmark::new("solve", vec![case("one"), case("two")]).unwrap();
    let first = Skill::sequence(["first"]).unwrap();
    let second = Skill::sequence(["second"]).unwrap();
    let mut calls = 0;
    let comparison = Learning::new()
        .compete([first.clone(), second])
        .run(&suite, |_| {
            let round = calls / 2;
            calls += 1;
            LlmService::from_provider(UsageProvider {
                tool: if round == 2 { "second" } else { "first" },
                answer: if round == 0 { "wrong" } else { "A" },
                usage: if round == 2 {
                    json!(null)
                } else {
                    json!({"prompt_tokens": 10, "completion_tokens": 5})
                },
            })
        })
        .await
        .unwrap();
    assert_eq!(comparison.reports()[2].passed(), 2);
    assert_eq!(comparison.winner(), Some(&first));
}

#[tokio::test(start_paused = true)]
async fn background_evaluation_wakes_idle_runtime_and_rechecks_identity() {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    for invalidate in [false, true] {
        let mut app = App::new();
        let mut learning = Learning::new().require_benchmark();
        learning.propose(Skill::sequence(["lookup"]).unwrap());
        let id = app.world_mut().spawn_with((learning,));
        let suite = Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let evolution = EvolutionSystem::new(id, suite, move |case| {
            if seen.fetch_add(1, Ordering::Relaxed) < 2 {
                LlmService::from_provider(
                    MockProvider::text("wrong").with_latency(Duration::from_secs(10)),
                )
            } else {
                correct(case)
            }
        })
        .background(&app, 2, 4);
        app.add_system(SystemSpec::new("evolve", evolution));
        let start = tokio::time::Instant::now();
        app.run(1).await.unwrap();
        app.commands().insert(id, 42u32);
        app.run_events(1).await.unwrap();
        assert_eq!(app.world().get::<u32>(id), Some(&42));
        assert!(start.elapsed() < Duration::from_secs(1));
        if invalidate {
            app.world_mut()
                .get_mut::<Learning>(id)
                .unwrap()
                .propose(Skill::sequence(["new"]).unwrap());
        }
        tokio::time::timeout(Duration::from_secs(30), app.run_events(1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 4);
        let stats = app.world().get::<Learning>(id).unwrap().stats();
        assert_eq!(stats.promotions, u64::from(!invalidate));
        assert_eq!(stats.quality_gain, (!invalidate).then_some(100.0));
        assert_eq!(
            app.world()
                .get::<Learning>(id)
                .unwrap()
                .evolution()
                .active()
                .is_some(),
            !invalidate
        );
    }
}

#[tokio::test(start_paused = true)]
async fn bounded_competition_checks_budget_and_runs_candidates_concurrently() {
    use std::time::Duration;
    let suite = Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
    let plan = || {
        Learning::new().compete([
            Skill::sequence(["lookup"]).unwrap(),
            Skill::sequence(["lookup", "lookup"]).unwrap(),
        ])
    };
    assert!(
        plan()
            .run_bounded(&suite, |_| panic!("must refuse before spending"), 2, 5)
            .await
            .is_err()
    );
    let start = tokio::time::Instant::now();
    let result = plan()
        .run_bounded(
            &suite,
            |_| {
                LlmService::from_provider(
                    MockProvider::text("wrong").with_latency(Duration::from_secs(1)),
                )
            },
            2,
            6,
        )
        .await
        .unwrap();
    assert_eq!(result.reports().len(), 3);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn interrupted_evaluation_restarts_only_unconsumed_evidence() {
    use std::time::Duration;
    let mut app = App::new();
    let mut learning = Learning::new().require_benchmark();
    learning.propose(Skill::sequence(["lookup"]).unwrap());
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("one", ""), learning));
    let suite = || Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
    let model = MockProvider::text("wrong").with_latency(Duration::from_secs(10));
    let slow = model.clone();
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let job = EvolutionSystem::new(id, suite(), move |_| {
        signal.notify_one();
        LlmService::from_provider(slow.clone())
    })
    .background(&app, 1, 4);
    app.add_system(SystemSpec::new("validate", job));
    app.run(1).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    let cp = SqliteCheckpoint::open(":memory:", "trials").unwrap();
    cp.save(app.world()).await.unwrap();
    app.stop_token().stop("cancel");
    drop(app);
    let mut restored = App::new();
    let named = cp.restore(restored.world_mut()).await.unwrap();
    let id = named["one"];
    let job = EvolutionSystem::new(id, suite(), correct).background(&restored, 1, 4);
    restored.add_system(SystemSpec::new("validate", job));
    restored.run(1).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), restored.run_events(1))
        .await
        .unwrap()
        .unwrap();
    let state = restored.world().get::<Learning>(id).unwrap();
    assert_eq!(state.stats().comparisons, 1);
    assert_eq!(state.stats().promotions, 0);
    assert!(state.evolution().candidate().is_none());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::task::yield_now().await;
    assert_eq!(model.call_count(), 0);
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn continuous_checkpoints_resume_only_the_matching_experiment() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    for version in ["r1", "r2"] {
        let mut app = App::new();
        let mut learning = Learning::new().with_canary(3, 2);
        learning.propose(Skill::sequence(["lookup"]).unwrap());
        let id = app
            .world_mut()
            .spawn_with((ReactAgent::new("worker", ""), learning));
        let suite = || Benchmark::new("solve", vec![lookup("a"), lookup("b")]).unwrap();
        let signal = Arc::new(tokio::sync::Notify::new());
        let notify = signal.clone();
        let job = EvolutionSystem::new(id, suite(), move |case| {
            if case == "b" {
                notify.notify_one();
                return LlmService::from_provider(
                    MockProvider::text("wrong").with_latency(std::time::Duration::from_secs(20)),
                );
            }
            LlmService::from_provider(MockProvider::text("wrong"))
        })
        .background(&app, 1, 4)
        .continuous("r1");
        app.add_system(SystemSpec::new("validate", job));
        app.run(1).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), signal.notified())
            .await
            .unwrap();
        assert_eq!(
            app.world().get::<Learning>(id).unwrap().evaluated_samples(),
            1
        );
        let cp = SqliteCheckpoint::open(":memory:", "resume").unwrap();
        cp.save(app.world()).await.unwrap();
        drop(app);
        let mut app = App::new();
        let id = cp.restore(app.world_mut()).await.unwrap()["worker"];
        let n = Arc::new(AtomicUsize::new(0));
        let calls = n.clone();
        let remaining = if version == "r1" { 1 } else { 2 };
        let job = EvolutionSystem::new(id, suite(), move |case| {
            if calls.fetch_add(1, Ordering::Relaxed) < remaining {
                LlmService::from_provider(MockProvider::text("wrong"))
            } else {
                correct(case)
            }
        })
        .background(&app, 1, 4)
        .continuous(version);
        app.add_system(SystemSpec::new("validate", job));
        app.run(1).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), app.run_events(1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n.load(Ordering::Relaxed), remaining + 2);
        let state = app.world().get::<Learning>(id).unwrap();
        assert_eq!(state.canary_remaining(), 2);
        assert_eq!(state.evaluated_samples(), 0);
    }
}

#[tokio::test]
async fn corpus_separates_holdout_and_versions_content_and_fixtures() {
    let sample = |partition| {
        (0..100)
            .map(|n| format!("Check {n}"))
            .find(|q| Corpus::partition(q) == partition)
            .unwrap()
    };
    let train = sample(Partition::Train);
    let holdout = sample(Partition::Holdout);
    let mut c = Corpus::default();
    c.add_reviewed(&train, "train answer").unwrap();
    assert!(c.experiment("instruction", "model").is_err());
    c.add_reviewed(&holdout, "holdout answer").unwrap();
    assert!(
        c.add_reviewed(&format!("  {} ", holdout.to_uppercase()), "wrong")
            .is_err()
    );
    assert_eq!(c.counts(), (1, 1));
    let mut bytes = Vec::new();
    assert_eq!(c.export_training(&mut bytes).unwrap(), 1);
    let data = String::from_utf8(bytes).unwrap();
    assert!(data.contains("train answer") && !data.contains("holdout answer"));
    let experiment = c.experiment("instruction", "model").unwrap();
    let report = experiment
        .benchmark()
        .run(None, |_| {
            LlmService::from_provider(MockProvider::echo("holdout answer"))
        })
        .await
        .unwrap();
    assert_eq!(report.passed(), 1);
    assert!(!serde_json::to_string(&report).unwrap().contains(&holdout));
    let version = experiment.version();
    assert_eq!(
        version,
        c.experiment("instruction", "model").unwrap().version()
    );
    assert_ne!(
        version,
        c.experiment("instruction", "other").unwrap().version()
    );
    c.fixture(
        ToolDescriptor::new("check", "check"),
        vec![(json!({}), "yes".into())],
    );
    let next = c.experiment("instruction", "model").unwrap();
    assert_ne!(version, next.version());
    assert!(c.remove(&holdout));
    c.add_reviewed(&holdout, "changed").unwrap();
    assert_ne!(
        next.version(),
        c.experiment("instruction", "model").unwrap().version()
    );
}
