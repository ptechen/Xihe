//! 组合运行时、并行目标与受控技能的端到端测试。
use serde_json::json;
use xihe_ecs_agent::agent_skill::workflow::{SkillCompiler, WorkflowCase};
use xihe_ecs_agent::*;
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
    let planning = MockProvider::echo(r#"{"target":"qa","request":"check"}"#);
    let planner = Planner::new(
        LlmService::from_provider(planning.clone()),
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
    let mut agenda: Agenda = serde_json::from_slice(&serde_json::to_vec(&agenda).unwrap()).unwrap();
    assert_eq!(
        agenda
            .discover_goal(world, "alice", &planner, 1, |_| true)
            .await
            .unwrap(),
        None
    );
    assert_eq!(planning.call_count(), 1);
    assert_eq!(
        agenda
            .discover_goal(world, "alice", &planner, 2, |_| true)
            .await
            .unwrap(),
        None
    );
    rt.submit(id, "new feedback").unwrap();
    rt.run(5).await.unwrap();
    assert_eq!(
        agenda
            .discover_goal(rt.app().world(), "alice", &planner, 2, |g| g.request
                == "check")
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(planning.call_count(), 2);
}

#[tokio::test]
async fn external_discovery_counts_failed_planning_attempts() {
    let mut b = AgentRuntime::configure(model("wrong"), tools());
    let id = b
        .register(ReactAgent::new("worker", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = b
        .learning(LearningSystem::new().with_evaluator(|_, _, _| Some(Feedback::Rejected)))
        .build()
        .await
        .unwrap();
    for q in ["one", "two"] {
        rt.submit(id, q).unwrap();
        rt.run(3).await.unwrap();
    }
    let provider = MockProvider::with_script([
        Reply::text("invalid plan"),
        Reply::text(r#"{"target":"qa","request":"retry"}"#),
    ]);
    let planner = Planner::new(LlmService::from_provider(provider.clone()), "fix", ["qa"]);
    let world = rt.app().world();
    let mut agenda = Agenda::default();
    assert!(
        agenda
            .discover_goal(world, "worker", &planner, 1, |_| true)
            .await
            .is_err()
    );
    assert_eq!(
        agenda
            .discover_goal(world, "worker", &planner, 1, |_| true)
            .await
            .unwrap(),
        None
    );
    assert_eq!(provider.call_count(), 1);
    assert_eq!(
        agenda
            .discover_goal(world, "worker", &planner, 2, |_| true)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(provider.call_count(), 2);
}

#[tokio::test]
async fn immediate_resubmission_keeps_cancelled_task_spend() {
    let provider = MockProvider::with_script([
        Reply::tool("echo", json!({"text": "first"})),
        Reply::text("second"),
    ]);
    let mut builder = AgentRuntime::configure(LlmService::from_provider(provider), tools())
        .react(React::new().with_steps(1));
    let id = builder
        .register(ReactAgent::new("worker", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = builder.build().await.unwrap();
    rt.submit(id, "first").unwrap();
    rt.run(1).await.unwrap();
    let spend = rt.app().world().get::<ReactAgent>(id).unwrap().spend();
    assert_eq!(spend.tool_calls, 1);
    assert!(rt.cancel(id));
    rt.submit(id, "next").unwrap();
    rt.run(3).await.unwrap();

    let records = rt.app().world().get::<Learning>(id).unwrap().experiences();
    assert_eq!(records.len(), 2);
    assert!(!records[0].finished);
    assert_eq!(records[0].spend, spend);
    assert!(records[1].finished);
    assert_eq!(records[1].spend.tool_calls, 0);
    assert_eq!(
        rt.app().world().get::<ReactAgent>(id).unwrap().answer(),
        Some("second")
    );
}

#[tokio::test]
async fn submit_waits_for_graph_to_collect_a_finished_answer() {
    let mut b = AgentRuntime::configure(model("answer"), tools());
    let id = b
        .register(ReactAgent::new("worker", ""), Learning::new(), profile())
        .unwrap();
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("step", "worker", "first"))
        .unwrap();
    let mut rt = b.task_graph(graph).build().await.unwrap();
    rt.run(1).await.unwrap();
    assert_eq!(
        rt.app().world().get::<ReactAgent>(id).unwrap().status(),
        AgentStatus::Finished
    );
    assert!(rt.submit(id, "too soon").is_err());
    rt.run(1).await.unwrap();
    assert_eq!(
        rt.app()
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("step"),
        Some(&TaskState::Finished("answer".into()))
    );
    rt.submit(id, "next").unwrap();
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
async fn parallel_wait_expires_during_a_multi_frame_run() {
    let provider = MockProvider::with_script(
        (0..4)
            .map(|_| Reply::tool("echo", json!({"text":"work"})))
            .chain([Reply::text("done")]),
    );
    let mut builder = AgentRuntime::configure(LlmService::from_provider(provider), tools())
        .react(React::new().with_steps(1));
    builder
        .register(ReactAgent::new("slow", ""), Learning::new(), profile())
        .unwrap();
    let mut lanes = [builder
        .lane(GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap()];
    let mut agenda = Agenda::default();
    let goal = || Goal {
        first: SubGoal::new("qa", "work"),
        revisions: 0,
    };
    let running = agenda.enqueue(goal(), 1, &[]).unwrap();
    let waiting = agenda.enqueue(goal(), 0, &[]).unwrap();
    let dependent = agenda.enqueue(goal(), 0, &[waiting]).unwrap();
    assert!(agenda.limit_wait(running, 1));
    assert!(agenda.limit_wait(waiting, 2));
    assert_eq!(agenda.run_parallel(&mut lanes, 8).await.unwrap(), 1);
    assert_eq!(agenda.state(running), Some(&GoalState::Done(Ok(()))));
    assert_eq!(
        agenda.state(waiting),
        Some(&GoalState::Done(Err("goal expired".into())))
    );
    assert_eq!(
        agenda.state(dependent),
        Some(&GoalState::Done(Err("prerequisite failed".into())))
    );
}

#[tokio::test]
async fn parallel_wait_counts_only_elapsed_frames_across_lanes() {
    let mut lanes = [lane("a").await, lane("b").await];
    let mut agenda = Agenda::default();
    let goal = || Goal {
        first: SubGoal::new("qa", "work"),
        revisions: 0,
    };
    let a = agenda.enqueue(goal(), 1, &[]).unwrap();
    let b = agenda.enqueue(goal(), 1, &[]).unwrap();
    let waiting = agenda.enqueue(goal(), 0, &[a, b]).unwrap();
    assert!(agenda.limit_wait(waiting, 3));
    // 两个槽各在两帧内落定。剩余一帧允许下一次派发。
    assert_eq!(agenda.run_parallel(&mut lanes, 8).await.unwrap(), 2);
    assert_eq!(agenda.run_parallel(&mut lanes, 8).await.unwrap(), 1);
    assert_eq!(agenda.state(waiting), Some(&GoalState::Done(Ok(()))));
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
async fn training_sink_receives_only_approved_pairs_and_cannot_veto_agent_feedback() {
    use std::sync::{Arc, Mutex};
    use xihe_ecs_agent::ecs_schedule::SysResult;

    #[derive(Default)]
    struct OfflineQueue(Mutex<Vec<TrainingSample>>);
    impl TrainingSink for OfflineQueue {
        fn record(&self, sample: TrainingSample) -> SysResult {
            self.0.lock().unwrap().push(sample);
            Err("queue unavailable".into())
        }
    }

    let questions: Vec<_> = (0..100).map(|i| format!("sensitive {i}")).collect();
    let train: Vec<_> = questions
        .iter()
        .filter(|q| Corpus::partition(q) == Partition::Train)
        .take(4)
        .collect();
    let holdout = questions
        .iter()
        .find(|q| Corpus::partition(q) == Partition::Holdout)
        .unwrap();
    let filtered = holdout.clone();
    let public = (0..100)
        .map(|i| format!("public {i}"))
        .find(|q| Corpus::partition(q) == Partition::Train)
        .unwrap();
    let sanitized = public.clone();
    let sink = Arc::new(OfflineQueue::default());
    let system = LearningSystem::new()
        .with_evaluator(|_, _, a| {
            Some(if a == "rejected" {
                Feedback::Rejected
            } else {
                Feedback::Accepted
            })
        })
        .with_training_sink(sink.clone(), move |_, q, a| {
            assert_ne!(q, filtered);
            match a {
                "private" => None,
                "remapped" => Some((filtered.clone(), "label".into())),
                "approved" => Some((sanitized.clone(), "label".into())),
                _ => panic!("unapproved answer reached redaction"),
            }
        });
    let provider = MockProvider::with_script(
        ["held", "rejected", "private", "remapped", "approved"].map(Reply::text),
    );
    let mut builder = AgentRuntime::configure(LlmService::from_provider(provider), tools());
    let id = builder
        .register(ReactAgent::new("reader", ""), Learning::new(), profile())
        .unwrap();
    let mut runtime = builder.learning(system).build().await.unwrap();
    for question in std::iter::once(holdout).chain(train) {
        runtime.submit(id, question).unwrap();
        runtime.run(4).await.unwrap();
    }
    let stats = runtime.app().world().get::<Learning>(id).unwrap().stats();
    assert_eq!((stats.reviewed, stats.accepted), (5, 4));
    let received = sink.0.lock().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].question, public);
    assert_eq!(received[0].answer, "label");
}

#[tokio::test]
async fn repaired_answers_are_partitioned_by_the_original_question() {
    let sample = |group| {
        (0..100)
            .map(|i| format!("count {i}"))
            .find(|q| Corpus::partition(q) == group)
            .unwrap()
    };
    let train = sample(Partition::Train);
    let holdout = sample(Partition::Holdout);
    for (question, limit, expected) in [(&holdout, 20, 0), (&train, 20, 1), (&train, 2, 0)] {
        let corpus = std::sync::Arc::new(std::sync::Mutex::new(Corpus::default()));
        let original = question.clone();
        let sys = LearningSystem::new()
            .with_evaluator(|_, _, _| Some(Feedback::Accepted))
            .with_training_corpus(corpus.clone(), move |_, q, a| {
                assert_eq!(q, original);
                assert_eq!(Corpus::partition(q), Partition::Train);
                Some((q.into(), a.into()))
            });
        let mock = MockProvider::with_script([
            Reply::text("sure, here you go"),
            Reply::text(r#"{"answer": 7}"#),
        ]);
        let mut b = AgentRuntime::configure(LlmService::from_provider(mock), tools());
        let id = b
            .register(
                ReactAgent::new("trainer", "")
                    .with_window(ConversationWindow::new().with_max_turns(limit))
                    .with_format(ResponseFormat::json(
                        json!({"type":"object","required":["answer"]}),
                    )),
                Learning::new(),
                profile(),
            )
            .unwrap();
        let mut rt = b.learning(sys).build().await.unwrap();
        rt.submit(id, question).unwrap();
        rt.run(5).await.unwrap();
        let agent = rt.app().world().get::<ReactAgent>(id).unwrap();
        assert_eq!(agent.turns(), 2);
        assert_eq!(agent.structured(), Some(&json!({"answer": 7})));
        assert_eq!(corpus.lock().unwrap().counts(), (expected, 0));
    }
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
    for q in ["one", "two"] {
        rt.submit(id, q).unwrap();
        assert_eq!(rt.run(4).await.unwrap(), StopReason::Settled);
    }
    // 最后一次同步验收已经凑齐证据，无需等下一次外部提交。
    assert_eq!(author.call_count(), 1);
    for q in ["three", "four"] {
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

#[tokio::test]
async fn one_world_parallel_goals_share_workers_without_overwriting_answers() {
    let mut b = AgentRuntime::configure(model("ok"), tools());
    for name in ["a", "b"] {
        b.register(
            ReactAgent::new(name, ""),
            Learning::new(),
            WorkerProfile::default().offer(name, 1, &[], "work"),
        )
        .unwrap();
    }
    let mut a = Agenda::new(5).concurrent();
    let mut goal = |name: &str, deps: &[u64]| {
        a.enqueue(
            Goal {
                first: SubGoal::new(name, "task"),
                revisions: 0,
            },
            0,
            deps,
        )
        .unwrap()
    };
    let x = goal("a", &[]);
    let y = goal("b", &[]);
    let z = goal("a", &[]);
    let last = goal("b", &[x, y, z]);
    let mut rt = b
        .agenda(a, GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    rt.run(1).await.unwrap();
    assert_eq!(
        rt.app()
            .world()
            .resource::<Agenda>()
            .unwrap()
            .running()
            .collect::<Vec<_>>(),
        [x, y, z]
    );
    rt.run(1).await.unwrap();
    for id in [x, y] {
        let graph = rt
            .app()
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .goal_graph(id)
            .unwrap();
        assert_eq!(
            graph.state(if id == x { "a" } else { "b" }),
            Some(&TaskState::Running)
        );
    }
    #[cfg(feature = "persist")]
    {
        let cp = SqliteCheckpoint::open(":memory:", "concurrent").unwrap();
        cp.save(rt.app().world()).await.unwrap();
        let mut app = App::new();
        app.insert_resource(model("ok")).insert_resource(tools());
        cp.restore(app.world_mut()).await.unwrap();
        rt = AgentRuntime::builder(app)
            .agenda(Agenda::default(), GoalDriver::new(|_| Verification::Accept))
            .build()
            .await
            .unwrap();
    }
    rt.run(15).await.unwrap();
    let a = rt.app().world().resource::<Agenda>().unwrap();
    for id in [x, y, z, last] {
        assert_eq!(a.state(id), Some(&GoalState::Done(Ok(()))));
    }
}

#[tokio::test]
async fn proactive_planning_has_a_durable_budget_and_deduplicates() {
    let provider = MockProvider::echo(r#"{"target":"qa","request":"probe"}"#);
    let make = || {
        Initiative::new(
            "coverage",
            Planner::new(
                LlmService::from_provider(provider.clone()),
                "cover qa",
                ["qa"],
            ),
            2,
            1,
            2,
            |g| g.request == "probe",
        )
    };
    let mut b = AgentRuntime::configure(model("ok"), tools());
    b.register(ReactAgent::new("tester", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = b
        .initiative(make())
        .agenda(Agenda::new(4), GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    for _ in 0..6 {
        rt.run(2).await.unwrap();
    }
    let a = rt.app().world().resource::<Agenda>().unwrap();
    assert_eq!(a.state(1), Some(&GoalState::Done(Ok(()))));
    assert_eq!(a.state(2), None);
    assert_eq!(provider.call_count(), 2);
    let saved = serde_json::to_vec(a).unwrap();
    let mut restarted = AgentRuntime::configure(model("ok"), tools())
        .initiative(make())
        .agenda(
            serde_json::from_slice(&saved).unwrap(),
            GoalDriver::new(|_| Verification::Accept),
        )
        .build()
        .await
        .unwrap();
    restarted.run(3).await.unwrap();
    assert_eq!(provider.call_count(), 2);
}

#[tokio::test]
async fn parallel_goals_prefer_free_workers_at_equal_cost() {
    let mut b = AgentRuntime::configure(model("ok"), tools());
    let mut workers = vec![];
    for name in ["a", "b"] {
        workers.push(
            b.register(ReactAgent::new(name, ""), Learning::new(), profile())
                .unwrap(),
        );
    }
    let mut a = Agenda::new(2).concurrent();
    for n in 0..2 {
        a.enqueue(
            Goal {
                first: SubGoal::new("qa", format!("job{n}")),
                revisions: 0,
            },
            n,
            &[],
        )
        .unwrap();
    }
    let mut rt = b
        .agenda(a, GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    rt.run(2).await.unwrap();
    let graph = rt.app().world().resource::<TaskGraph>().unwrap();
    for (id, worker) in [(2, "a"), (1, "b")] {
        let g = graph.goal_graph(id).unwrap();
        assert_eq!(g.worker("qa"), Some(worker));
        assert_eq!(g.state("qa"), Some(&TaskState::Running));
    }
    for &worker in &workers {
        assert!(rt.submit(worker, "too soon").is_err());
    }
    rt.run(4).await.unwrap();
    for worker in workers {
        rt.submit(worker, "available").unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn initiative_wakes_idle_runtime_and_rejects_low_value_proposals() {
    let p = MockProvider::with_script([
        Reply::text(r#"{"target":"qa","request":"discard"}"#),
        Reply::text(r#"{"target":"qa","request":"useful"}"#),
    ]);
    let init = Initiative::new(
        "research",
        Planner::new(LlmService::from_provider(p.clone()), "test", ["qa"]),
        2,
        0,
        0,
        |_| true,
    )
    .every(std::time::Duration::from_secs(5))
    .with_value(8, |g| (g.request == "useful").then_some(5));
    let mut b = AgentRuntime::configure(model("ok"), tools());
    b.register(ReactAgent::new("r", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = b
        .initiative(init)
        .agenda(Agenda::default(), GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    let start = tokio::time::Instant::now();
    tokio::time::timeout(std::time::Duration::from_secs(6), rt.listen(2))
        .await
        .unwrap()
        .unwrap();
    assert!(start.elapsed() >= std::time::Duration::from_secs(5));
    assert_eq!(p.call_count(), 2);
    rt.run(8).await.unwrap();
    assert_eq!(
        rt.app().world().resource::<Agenda>().unwrap().state(1),
        Some(&GoalState::Done(Ok(())))
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(30), rt.listen(1))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn expired_goal_cannot_dispatch_dependents() {
    let mut a = Agenda::default();
    let goal = || Goal {
        first: SubGoal::new("qa", "work"),
        revisions: 0,
    };
    let x = a.enqueue(goal(), 0, &[]).unwrap();
    let y = a.enqueue(goal(), 0, &[x]).unwrap();
    assert!(a.limit_wait(x, 0));
    let mut rt = AgentRuntime::configure(model("ok"), tools())
        .agenda(a, GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    rt.run(1).await.unwrap();
    let a = rt.app().world().resource::<Agenda>().unwrap();
    assert_eq!(
        a.state(x),
        Some(&GoalState::Done(Err("goal expired".into())))
    );
    assert!(matches!(a.state(y), Some(GoalState::Done(Err(_)))));
}

#[tokio::test]
async fn proposed_milestones_are_atomic_and_depend_on_acceptance() {
    let mut b = AgentRuntime::configure(model("ok"), tools());
    b.register(ReactAgent::new("w", ""), Learning::new(), profile())
        .unwrap();
    let p = MockProvider::with_script([
        Reply::text(r#"[{"target":"qa","request":"one"},{"target":"forbidden","request":"leak"}]"#),
        Reply::text(r#"[{"target":"qa","request":"one"},{"target":"qa","request":"two"}]"#),
    ]);
    let init = Initiative::new(
        "research",
        Planner::new(LlmService::from_provider(p), "explore", ["qa"]),
        2,
        0,
        0,
        |_| true,
    )
    .horizon(std::num::NonZeroUsize::new(2).unwrap())
    .with_value(30, |_| Some(1));
    let mut rt = b
        .initiative(init)
        .agenda(
            Agenda::new(4),
            GoalDriver::new(|_| Verification::Reject("stop".into())),
        )
        .build()
        .await
        .unwrap();
    rt.run(1).await.unwrap();
    assert!(
        rt.app()
            .world()
            .resource::<Agenda>()
            .unwrap()
            .state(1)
            .is_none()
    );
    rt.run(10).await.unwrap();
    let a = rt.app().world().resource::<Agenda>().unwrap();
    assert!(matches!(a.state(1), Some(GoalState::Done(Err(_)))));
    assert_eq!(
        a.state(2),
        Some(&GoalState::Done(Err("prerequisite failed".into())))
    );
    assert!(a.state(3).is_none());
}

#[tokio::test]
async fn milestone_protocol_does_not_change_for_the_last_free_slot() {
    let mut b = AgentRuntime::configure(model("ok"), tools());
    b.register(ReactAgent::new("w", ""), Learning::new(), profile())
        .unwrap();
    let p = MockProvider::text(r#"[{"target":"qa","request":"last"}]"#);
    let init = Initiative::new(
        "research",
        Planner::new(LlmService::from_provider(p), "explore", ["qa"]),
        1,
        0,
        0,
        |_| true,
    )
    .horizon(std::num::NonZeroUsize::new(2).unwrap());
    let mut rt = b
        .initiative(init)
        .agenda(Agenda::new(1), GoalDriver::new(|_| Verification::Accept))
        .build()
        .await
        .unwrap();
    rt.run(10).await.unwrap();
    assert!(matches!(
        rt.app().world().resource::<Agenda>().unwrap().state(1),
        Some(GoalState::Done(Ok(_)))
    ));
}

#[tokio::test]
async fn submission_wakes_idle_listener_and_releases_custom_work_owner() {
    let mut b = AgentRuntime::configure(model("ok"), tools()).react(React::new().named("managed"));
    let id = b
        .register(ReactAgent::new("worker", ""), Learning::new(), profile())
        .unwrap();
    let mut rt = b.build().await.unwrap();
    for prefix in ["", "hint"] {
        rt.submit_with_prefix(id, "hello", prefix).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), rt.listen(1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rt.app().world().get::<ReactAgent>(id).unwrap().answer(),
            Some("ok")
        );
        assert!(!rt.app().busy());
    }
}

#[tokio::test]
async fn manual_review_wakes_reflection_only_once() {
    let critic = MockProvider::echo(r#"{"cause":"verification","steps":["echo"]}"#);
    let mut builder =
        AgentRuntime::configure(model("wrong"), tools()).react(React::new().named("listener"));
    let id = builder
        .register(
            ReactAgent::new("alice", ""),
            Learning::new().require_benchmark(),
            profile(),
        )
        .unwrap();
    let mut rt = builder
        .reflection(ReflectionSystem::new(
            id,
            LlmService::from_provider(critic.clone()),
            ["echo"],
        ))
        .build()
        .await
        .unwrap();
    rt.submit(id, "question").unwrap();
    rt.run(3).await.unwrap();
    assert!(!rt.app().busy());
    let key = rt
        .app()
        .world()
        .get::<Learning>(id)
        .unwrap()
        .experiences()
        .back()
        .unwrap()
        .key();
    assert!(rt.review(id, key, Feedback::Rejected));
    assert!(rt.app().busy(), "a newly reviewed task needs a frame");
    tokio::time::timeout(std::time::Duration::from_secs(2), rt.listen(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(critic.call_count(), 1);
    assert!(
        rt.app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .diagnosis()
            .is_some()
    );
    assert!(!rt.review(id, key, Feedback::Rejected));
    assert!(!rt.rollback(id));
    assert!(!rt.app().busy());
}

fn repair_system(id: Entity, author: &MockProvider, ids: [&str; 2]) -> WorkflowSystem {
    let cases = ids.map(|k| WorkflowCase {
        id: k.into(),
        inputs: json!({"value":k}),
        expected: vec![("echo".into(), json!({"text":k}), ToolOutcome::text(k))],
    });
    WorkflowSystem::new(id, 2, cases.into()).with_author(
        LlmService::from_provider(author.clone()),
        "echo value",
        ["echo"],
        2,
    )
}

async fn reviewed_tasks(author: &MockProvider, ids: [&str; 2]) -> (AgentRuntime, Entity) {
    reviewed_tasks_with_learning(Learning::new(), author, ids).await
}

async fn reviewed_tasks_with_learning(
    learning: Learning,
    author: &MockProvider,
    ids: [&str; 2],
) -> (AgentRuntime, Entity) {
    let mut builder = AgentRuntime::configure(model("good"), tools());
    let id = builder
        .register(ReactAgent::new("qa", ""), learning, profile())
        .unwrap();
    let mut rt = builder
        .workflow(repair_system(id, author, ids))
        .build()
        .await
        .unwrap();
    for q in ["one", "two"] {
        rt.submit(id, q).unwrap();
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
        assert!(rt.review(id, key, Feedback::Accepted));
    }
    (rt, id)
}

#[tokio::test]
async fn repeated_program_must_pass_the_current_workflow_cases() {
    let tools = tools();
    let compiler = SkillCompiler::new(&tools, ["echo"]);
    let old = r#"[{"tool":"echo","inputs":{"text":"/old"}}]"#;
    let current = r#"[{"tool":"echo","inputs":{"text":"/value"}}]"#;
    for (program, field, expected_calls, expected_version) in
        [(old, "old", 2, 2), (current, "value", 1, 1)]
    {
        let cases = ["a", "b"].map(|k| WorkflowCase {
            id: k.into(),
            inputs: json!({(field): k}),
            expected: vec![("echo".into(), json!({"text": k}), ToolOutcome::text(k))],
        });
        let mut learning = Learning::new();
        let flow = compiler.compile(program).unwrap();
        assert_eq!(learning.publish_program(flow, &tools, &cases), Some(1));

        // 生成器先返回已发布的程序。当前用例只提供 /value。
        let author = MockProvider::with_script([Reply::text(program), Reply::text(current)]);
        let (mut rt, id) = reviewed_tasks_with_learning(learning, &author, ["a", "b"]).await;
        assert_eq!(rt.run(4).await.unwrap(), StopReason::Settled);
        assert_eq!(author.call_count(), expected_calls);
        let learning = rt.app().world().get::<Learning>(id).unwrap();
        assert_eq!(learning.workflow_version(), Some(expected_version));
    }
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn event_loop_resumes_a_checkpointed_repair_with_the_remaining_budget() {
    let author = MockProvider::echo("invalid");
    let (mut rt, _) = reviewed_tasks(&author, ["a", "b"]).await;
    rt.run(1).await.unwrap();
    assert_eq!(author.call_count(), 1);
    let cp = SqliteCheckpoint::open(":memory:", "repair").unwrap();
    cp.save(rt.app().world()).await.unwrap();
    drop(rt);
    let mut app = App::new();
    app.insert_resource(model("good")).insert_resource(tools());
    let id = cp.restore(app.world_mut()).await.unwrap()["qa"];
    let mut resumed = AgentRuntime::builder(app)
        .workflow(repair_system(id, &author, ["a", "b"]))
        .build()
        .await
        .unwrap();
    assert!(resumed.app().busy());
    tokio::time::timeout(std::time::Duration::from_secs(2), resumed.listen(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(author.call_count(), 2);
    assert!(!resumed.app().busy());
    let request = author.last_request().unwrap();
    assert!(
        request
            .messages
            .last()
            .unwrap()
            .content
            .contains("InvalidProgram")
    );
}

#[tokio::test]
async fn delayed_generation_respects_manual_workflow_publication_and_withdrawal() {
    let tools = tools();
    let program = SkillCompiler::new(&tools, ["echo"])
        .compile(r#"[{"tool":"echo","inputs":{"text":"/manual"}}]"#)
        .unwrap();
    let cases = ["a", "b"].map(|k| WorkflowCase {
        id: k.into(),
        inputs: json!({"manual": k}),
        expected: vec![("echo".into(), json!({"text":k}), ToolOutcome::text(k))],
    });
    for withdraw in [false, true] {
        let author = MockProvider::echo(r#"[{"tool":"echo","inputs":{"text":"/value"}}]"#)
            .with_latency(std::time::Duration::from_millis(5));
        let (mut rt, id) = reviewed_tasks(&author, ["a", "b"]).await;
        let publish = |l: &mut Learning| {
            assert_eq!(l.publish_program(program.clone(), &tools, &cases), Some(1));
        };
        if withdraw {
            publish(rt.app_mut().world_mut().get_mut::<Learning>(id).unwrap());
            rt.submit(id, "additional evidence").unwrap();
            rt.run(2).await.unwrap();
            let key = rt
                .app()
                .world()
                .get::<Learning>(id)
                .unwrap()
                .experiences()
                .back()
                .unwrap()
                .key();
            assert!(rt.review(id, key, Feedback::Accepted));
        }
        let ctx = SystemContext::new(WorldHandle::new(rt.into_app().into_world()));
        let mut system = repair_system(id, &author, ["a", "b"]);
        let mut pending = system.run(ctx.clone());
        assert!(futures::poll!(&mut pending).is_pending());
        ctx.world
            .with_component_mut::<Learning, _>(id, |l| {
                if withdraw {
                    assert!(l.unwrap().withdraw_workflow());
                } else {
                    publish(l.unwrap());
                }
            })
            .await;
        pending.await.unwrap();
        assert_eq!(author.call_count(), 1);
        assert_eq!(
            ctx.world
                .read()
                .await
                .get::<Learning>(id)
                .unwrap()
                .workflow_version(),
            (!withdraw).then_some(1)
        );
    }
}

#[tokio::test]
async fn a_missing_readonly_tool_does_not_spend_the_last_repair_attempt() {
    let author = MockProvider::with_script([
        Reply::text("invalid"),
        Reply::text(r#"[{"tool":"echo","inputs":{"text":"/value"}}]"#),
    ]);
    let (mut rt, id) = reviewed_tasks(&author, ["a", "b"]).await;
    rt.run(1).await.unwrap();
    assert_eq!(author.call_count(), 1);
    rt.app_mut().insert_resource(ToolRegistry::new());
    assert_eq!(rt.run(1).await.unwrap(), StopReason::Settled);
    assert_eq!(author.call_count(), 1);
    rt.app_mut().insert_resource(tools());
    assert_eq!(rt.run(1).await.unwrap(), StopReason::Settled);
    assert_eq!(author.call_count(), 2);
    assert_eq!(
        rt.app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .workflow_version(),
        Some(1)
    );
}

#[tokio::test]
async fn generation_and_repair_wait_for_every_expected_readonly_tool() {
    let author = MockProvider::with_script([
        Reply::text("invalid"),
        Reply::text(
            r#"[{"tool":"echo","inputs":{"text":"/value"}},{"tool":"lookup","inputs":{"term":"/value"}}]"#,
        ),
    ]);
    let (rt, id) = reviewed_tasks(&author, ["a", "b"]).await;
    let ctx = SystemContext::new(WorldHandle::new(rt.into_app().into_world()));
    let system = |allowed: Vec<&str>| {
        let cases = ["a", "b"].map(|k| WorkflowCase {
            id: k.into(),
            inputs: json!({"value":k}),
            expected: vec![
                ("echo".into(), json!({"text":k}), ToolOutcome::text(k)),
                ("lookup".into(), json!({"term":k}), ToolOutcome::text("ok")),
            ],
        });
        WorkflowSystem::new(id, 2, cases.into()).with_author(
            LlmService::from_provider(author.clone()),
            "echo then lookup",
            allowed,
            2,
        )
    };
    let mut workflow = system(vec!["echo", "lookup"]);
    let mut partial = ToolRegistry::new();
    partial.register(EchoTool);
    ctx.insert_resource(partial.clone()).await;
    workflow.run(ctx.clone()).await.unwrap();
    assert_eq!(author.call_count(), 0);
    ctx.insert_resource(tools()).await;
    workflow.run(ctx.clone()).await.unwrap();
    assert_eq!(author.call_count(), 1);

    system(vec!["echo"]).run(ctx.clone()).await.unwrap();
    assert_eq!(author.call_count(), 1);
    partial.register(FnTool::new("lookup", "", |_, _| ToolOutcome::text("write")));
    ctx.insert_resource(partial).await;
    workflow.run(ctx.clone()).await.unwrap();
    assert_eq!(author.call_count(), 1);
    ctx.insert_resource(tools()).await;
    workflow.run(ctx.clone()).await.unwrap();
    assert_eq!(author.call_count(), 2);
    assert_eq!(
        ctx.world
            .read()
            .await
            .get::<Learning>(id)
            .unwrap()
            .workflow_version(),
        Some(1)
    );
}

#[tokio::test]
async fn invalid_workflow_fixtures_never_consume_generation_budget() {
    let author = MockProvider::echo("invalid");
    for ids in [["a", " a "], ["a", " "]] {
        let (mut rt, _) = reviewed_tasks(&author, ids).await;
        assert_eq!(rt.run(4).await.unwrap(), StopReason::Settled);
        assert_eq!(author.call_count(), 0);
    }
}

#[tokio::test]
async fn only_recoverable_workflow_fixtures_can_spend_an_attempt() {
    let author = MockProvider::echo(
        r#"[{"tool":"echo","inputs":{"text":"/value"},"pass":true,"recover":1},{"tool":"echo","inputs":{"text":"/value"}}]"#,
    );
    let (rt, id) = reviewed_tasks(&author, ["a", "b"]).await;
    let ctx = SystemContext::new(WorldHandle::new(rt.into_app().into_world()));
    let workflow = |first: ToolOutcome, retry: bool, args: serde_json::Value| {
        let cases = ["a", "b"].map(|k| {
            let success = || ("echo".into(), json!({"text":k}), ToolOutcome::text(k));
            let mut expected = vec![success()];
            if k == "b" {
                expected[0] = ("echo".into(), args.clone(), first.clone());
                if retry {
                    expected.push(success());
                }
            }
            WorkflowCase {
                id: k.into(),
                inputs: json!({"value": k}),
                expected,
            }
        });
        WorkflowSystem::new(id, 2, cases.into()).with_author(
            LlmService::from_provider(author.clone()),
            "retry echo once on failure",
            ["echo"],
            1,
        )
    };
    let args = json!({"text":"b"});
    for mut system in [
        workflow(ToolOutcome::error("final"), false, args.clone()),
        workflow(ToolOutcome::refused("denied"), true, args.clone()),
        workflow(
            ToolOutcome::awaiting_approval("pending"),
            true,
            args.clone(),
        ),
        workflow(ToolOutcome::text("b"), false, json!({})),
    ] {
        system.run(ctx.clone()).await.unwrap();
        assert_eq!(author.call_count(), 0);
    }
    // 修正用例后，同一批证据和唯一的一次生成预算仍然可用。
    workflow(ToolOutcome::error("retry"), true, args)
        .run(ctx.clone())
        .await
        .unwrap();
    assert_eq!(author.call_count(), 1);
    assert_eq!(
        ctx.world
            .read()
            .await
            .get::<Learning>(id)
            .unwrap()
            .workflow_version(),
        Some(1)
    );
}

#[tokio::test]
async fn workflow_repair_runs_until_publication_or_budget_exhaustion() {
    for (second, version) in [
        (r#"[{"tool":"echo","inputs":{"text":"/value"}}]"#, Some(1)),
        ("invalid", None),
    ] {
        let author = MockProvider::with_script([Reply::text("invalid"), Reply::text(second)]);
        let (mut rt, id) = reviewed_tasks(&author, ["a", "b"]).await;
        assert_eq!(rt.run(8).await.unwrap(), StopReason::Settled);
        assert_eq!(author.call_count(), 2);
        assert_eq!(
            rt.app()
                .world()
                .get::<Learning>(id)
                .unwrap()
                .workflow_version(),
            version
        );
        assert!(!rt.app().busy());
    }
}

#[tokio::test]
async fn delayed_acceptance_completes_workflow_evidence() {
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
        .workflow(WorkflowSystem::new(id, 2, cases.into()).with_author(
            LlmService::from_provider(author.clone()),
            "echo value",
            ["echo"],
            3,
        ))
        .build()
        .await
        .unwrap();
    for question in ["one", "two", "three"] {
        rt.submit(id, question).unwrap();
        rt.run(2).await.unwrap();
    }
    let keys: Vec<_> = rt
        .app()
        .world()
        .get::<Learning>(id)
        .unwrap()
        .experiences()
        .iter()
        .map(Experience::key)
        .collect();
    assert!(rt.review(id, keys[2], Feedback::Accepted));
    rt.run(1).await.unwrap();
    assert_eq!(author.call_count(), 0);
    assert!(rt.review(id, keys[1], Feedback::Accepted));
    rt.run(1).await.unwrap();
    assert_eq!(author.call_count(), 1);
    // 撤回之前启动的任务即使迟到也不能复活已撤回版本。
    assert!(
        rt.app_mut()
            .world_mut()
            .get_mut::<Learning>(id)
            .unwrap()
            .withdraw_workflow()
    );
    assert!(rt.review(id, keys[0], Feedback::Accepted));
    rt.run(1).await.unwrap();
    assert_eq!(author.call_count(), 1);
    assert!(
        rt.app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .workflow_version()
            .is_none()
    );
}
