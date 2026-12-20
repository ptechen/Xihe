//! 成本规划、动态组队和重规划的边界。
use xihe_ecs_agent::*;

fn add(world: &mut World, worker: &str, cap: &str, cost: u32, deps: &[&str]) -> Entity {
    world.spawn_with((
        ReactAgent::new(worker, ""),
        WorkerProfile::default().offer(cap, cost, deps, format!("do {cap}")),
    ))
}

#[test]
fn cheaper_routes_are_deterministic_and_cycles_need_a_real_source() {
    let mut world = World::new();
    add(&mut world, "slow", "report", 10, &[]);
    add(&mut world, "z", "report", 3, &["data"]);
    add(&mut world, "a", "report", 3, &["data"]);
    add(&mut world, "db", "data", 1, &[]);
    add(&mut world, "cycle", "impossible", 1, &["impossible"]);
    let graph = TaskGraph::plan(&world, "report", "task", 1).unwrap();
    assert_eq!(graph.worker("report"), Some("a"));
    assert_eq!(graph.worker("data"), Some("db"));
    assert!(TaskGraph::plan(&world, "impossible", "task", 1).is_err());
    assert!(TaskGraph::plan(&world, "missing", "task", 1).is_err());
}

#[tokio::test]
async fn failure_can_change_the_team_and_dependency_path_without_repeating_completed_work() {
    let mut world = World::new();
    add(&mut world, "reader", "read", 1, &[]);
    let first = add(&mut world, "writer", "report", 1, &["read"]);
    let graph = TaskGraph::plan(&world, "report", "weekly", 1).unwrap();
    world.insert_resource(graph);
    let model = MockProvider::with_script([
        Reply::text("facts"),
        Reply::text("validated"),
        Reply::text("final"),
    ]);
    world.insert_resource(LlmService::from_provider(model.clone()));
    world.insert_resource(Work::new());
    let ctx = SystemContext::new(WorldHandle::new(world));
    GraphDriver.run(ctx.clone()).await.unwrap();
    React::new().run(ctx.clone()).await.unwrap();
    GraphDriver.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        w.get_mut::<ReactAgent>(first).unwrap().fail_with("offline");
        add(w, "validator", "check", 1, &["read"]);
        add(w, "second", "report", 3, &["read", "check"]);
    })
    .await;
    GraphDriver.run(ctx.clone()).await.unwrap();
    for _ in 0..3 {
        GraphDriver.run(ctx.clone()).await.unwrap();
        React::new().run(ctx.clone()).await.unwrap();
    }
    let w = ctx.world.read().await;
    let graph = w.resource::<TaskGraph>().unwrap();
    assert_eq!(graph.replans(), 1);
    assert_eq!(graph.worker("report"), Some("second"));
    assert_eq!(
        graph.state("report"),
        Some(&TaskState::Finished("final".into()))
    );
    assert_eq!(model.call_count(), 3);
    let prompt = format!("{:?}", model.last_request().unwrap().messages);
    assert!(prompt.contains("facts") && prompt.contains("validated"));
}

#[tokio::test]
async fn revoked_goal_does_not_launch_obsolete_prerequisites() {
    for budget in [0, 1] {
        let mut app = App::new();
        let reader = add(app.world_mut(), "reader", "read", 1, &[]);
        let writer = add(app.world_mut(), "writer", "report", 1, &["read"]);
        add(app.world_mut(), "backup", "report", 3, &[]);
        let graph = TaskGraph::plan(app.world(), "report", "work", budget).unwrap();
        app.world_mut().remove::<WorkerProfile>(writer);
        let model = MockProvider::text("done");
        app.insert_resource(graph)
            .insert_resource(LlmService::from_provider(model.clone()));
        app.add_system(SystemSpec::new("graph", GraphDriver));
        app.add(ReactPlugin::new(4)).await.unwrap();
        assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
        assert_eq!(
            app.world().get::<ReactAgent>(reader).unwrap().status(),
            AgentStatus::Idle
        );
        assert_eq!(model.call_count(), budget);
        let graph = app.world().resource::<TaskGraph>().unwrap();
        assert_eq!(graph.replans(), budget);
        if budget == 0 {
            assert!(matches!(graph.state("report"), Some(TaskState::Failed(_))));
        } else {
            assert_eq!(graph.worker("report"), Some("backup"));
            assert_eq!(
                graph.state("report"),
                Some(&TaskState::Finished("done".into()))
            );
        }
    }
}

#[tokio::test]
async fn revoked_capability_is_checked_again_before_dispatch() {
    let mut app = App::new();
    let id = add(app.world_mut(), "a", "report", 1, &[]);
    add(app.world_mut(), "b", "report", 2, &[]);
    let graph = TaskGraph::plan(app.world(), "report", "work", 1).unwrap();
    app.world_mut().remove::<WorkerProfile>(id);
    app.insert_resource(graph)
        .insert_resource(LlmService::from_provider(MockProvider::text("done")));
    app.add_system(SystemSpec::new("graph", GraphDriver));
    app.add(ReactPlugin::new(4)).await.unwrap();
    assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
    assert_eq!(
        app.world()
            .resource::<TaskGraph>()
            .unwrap()
            .worker("report"),
        Some("b")
    );
    assert_eq!(
        app.world().get::<ReactAgent>(id).unwrap().status(),
        AgentStatus::Idle
    );
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn planned_teams_survive_restoration() {
    let mut world = World::new();
    add(&mut world, "a", "report", 1, &[]);
    add(&mut world, "b", "report", 2, &[]);
    world.insert_resource(TaskGraph::plan(&world, "report", "work", 1).unwrap());
    let checkpoint = SqliteCheckpoint::open(":memory:", "plan").unwrap();
    checkpoint.save(&world).await.unwrap();
    let mut app = App::new();
    let ids = checkpoint.restore(app.world_mut()).await.unwrap();
    app.world_mut().remove::<WorkerProfile>(ids["a"]);
    app.insert_resource(LlmService::from_provider(MockProvider::text("ok")));
    app.add_system(SystemSpec::new("graph", GraphDriver));
    app.add(ReactPlugin::new(4)).await.unwrap();
    assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
    let graph = app.world().resource::<TaskGraph>().unwrap();
    assert_eq!(graph.worker("report"), Some("b"));
    assert_eq!(
        graph.state("report"),
        Some(&TaskState::Finished("ok".into()))
    );
}

#[test]
fn verified_performance_and_live_load_adjust_the_plan() {
    let mut world = World::new();
    let slow = add(&mut world, "slow", "report", 2, &[]);
    let fast = add(&mut world, "fast", "report", 3, &[]);
    let plan = |world: &World| TaskGraph::plan(world, "report", "test", 0).unwrap();
    assert_eq!(plan(&world).worker("report"), Some("slow"));
    let profile = world.get_mut::<WorkerProfile>(slow).unwrap();
    assert!(profile.record("report", false, 2, std::time::Duration::from_secs(1)));
    assert_eq!(profile.score("report").unwrap().penalty(2), 5);
    assert_eq!(plan(&world).worker("report"), Some("fast"));
    world.get_mut::<WorkerProfile>(fast).unwrap().set_load(10);
    assert_eq!(plan(&world).worker("report"), Some("slow"));
}

#[tokio::test]
async fn goal_verification_replans_then_decomposes_with_one_shared_budget() {
    for budget in [0, 1, 2] {
        let mut app = App::new();
        add(app.world_mut(), "a", "read", 1, &[]);
        add(app.world_mut(), "b", "read", 1, &[]);
        add(app.world_mut(), "c", "report", 1, &[]);
        let graph = Goal {
            first: SubGoal::new("read", "find"),
            revisions: budget,
        }
        .plan(app.world())
        .unwrap();
        let model = MockProvider::with_script(["wrong", "facts", "final"].map(Reply::text));
        app.insert_resource(graph)
            .insert_resource(LlmService::from_provider(model.clone()));
        app.add_system(SystemSpec::new("graph", GraphDriver));
        app.add_system(SystemSpec::new(
            "verify",
            GoalDriver::new(|sample: &TaskEvidence| match sample.answer.as_str() {
                "wrong" => Verification::Retry,
                "facts" => Verification::Continue(SubGoal::new("report", "write about facts")),
                "final" => Verification::Accept,
                _ => panic!("unexpected answer"),
            })
            .with_cost(|spend| spend.turns as u32),
        ));
        app.add(ReactPlugin::new(4)).await.unwrap();
        assert_eq!(app.run(15).await.unwrap(), StopReason::Settled);
        let graph = app.world().resource::<TaskGraph>().unwrap();
        let progress = graph.progress().unwrap();
        let next = TaskGraph::plan(app.world(), "read", "new", 0).unwrap();
        assert_eq!(next.worker("read"), Some("b"));
        assert_eq!(progress.history().len(), budget + 1);
        assert_eq!(progress.outcome().unwrap().is_ok(), budget == 2);
        assert_eq!(model.call_count(), budget + 1);
        let restored: TaskGraph =
            serde_json::from_slice(&serde_json::to_vec(graph).unwrap()).unwrap();
        assert_eq!(restored.progress().unwrap().history().len(), budget + 1);
        app.run(1).await.unwrap();
        assert_eq!(model.call_count(), budget + 1);
    }
}

#[tokio::test]
async fn planner_decomposes_verified_output_and_fails_closed() {
    for (target, budget, success) in [
        ("report", 1, true),
        ("shell", 1, false),
        ("report", 0, false),
    ] {
        let mut app = App::new();
        add(app.world_mut(), "a", "read", 1, &[]);
        add(app.world_mut(), "b", "report", 1, &[]);
        let model = MockProvider::with_script([
            Reply::text(r#"{"target":"read","request":"find"}"#),
            Reply::text(serde_json::json!({"target":target,"request":"compile facts"}).to_string()),
        ]);
        let planner = Planner::new(
            LlmService::from_provider(model.clone()),
            "investigate",
            ["read", "report"],
        );
        let graph = planner
            .start(budget)
            .await
            .unwrap()
            .plan(app.world())
            .unwrap();
        app.insert_resource(graph)
            .insert_resource(LlmService::from_provider(MockProvider::with_script(
                ["facts", "final"].map(Reply::text),
            )));
        app.add_system(SystemSpec::new("dispatch", GraphDriver));
        app.add_system(SystemSpec::new(
            "assess",
            planner.driver(|e| {
                if e.answer == "final" {
                    Assessment::Complete
                } else {
                    Assessment::Advance
                }
            }),
        ));
        app.add(ReactPlugin::new(4)).await.unwrap();
        app.run(12).await.unwrap();
        let progress = app
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .progress()
            .unwrap();
        assert_eq!(progress.outcome().unwrap().is_ok(), success);
        assert_eq!(model.call_count(), budget + 1);
    }
}

#[tokio::test]
async fn implicit_dependencies_require_planner_permission() {
    let mut world = World::new();
    add(&mut world, "writer", "report", 1, &["admin"]);
    add(&mut world, "administrator", "admin", 1, &[]);
    let model = MockProvider::text(r#"{"target":"report","request":"write"}"#);
    let planner = Planner::new(LlmService::from_provider(model), "report", ["report"]);
    assert!(planner.start(2).await.unwrap().plan(&world).is_err());
}

#[tokio::test]
async fn restored_plan_does_not_disclose_evidence_to_another_objective() {
    let mut app = App::new();
    add(app.world_mut(), "reader", "read", 1, &[]);
    let p = Planner::new(
        LlmService::from_provider(MockProvider::text(r#"{"target":"read","request":"find"}"#)),
        "first",
        ["read"],
    );
    let g = p.start(1).await.unwrap().plan(app.world()).unwrap();
    let restored: TaskGraph = serde_json::from_slice(&serde_json::to_vec(&g).unwrap()).unwrap();
    let other = MockProvider::text("unexpected");
    let driver = Planner::new(LlmService::from_provider(other.clone()), "second", ["read"])
        .driver(|_| Assessment::Advance);
    app.insert_resource(restored)
        .insert_resource(LlmService::from_provider(MockProvider::text("private")));
    app.add_system(SystemSpec::new("graph", GraphDriver));
    app.add_system(SystemSpec::new("decide", driver));
    app.add(ReactPlugin::new(2)).await.unwrap();
    app.run(8).await.unwrap();
    assert!(
        app.world()
            .resource::<TaskGraph>()
            .unwrap()
            .progress()
            .unwrap()
            .outcome()
            .unwrap()
            .is_err()
    );
    assert_eq!(other.call_count(), 0);
}

#[tokio::test]
async fn agenda_respects_priority_dependencies_and_survives_roundtrip() {
    let mut app = App::new();
    add(app.world_mut(), "one", "read", 1, &[]);
    let mut queue = Agenda::new(8);
    let task = |q| Goal {
        first: SubGoal::new("read", q),
        revisions: 0,
    };
    let a = queue.enqueue(task("a"), 1, &[]).unwrap();
    let b = queue.enqueue(task("b"), 0, &[]).unwrap();
    let c = queue.enqueue(task("c"), 10, &[a]).unwrap();
    queue.reprioritize(b, 5);
    let queue: Agenda = serde_json::from_slice(&serde_json::to_vec(&queue).unwrap()).unwrap();
    let model = MockProvider::with_script(["B", "A", "C"].map(Reply::text));
    app.insert_resource(queue)
        .insert_resource(TaskGraph::default())
        .insert_resource(LlmService::from_provider(model.clone()));
    app.add_system(SystemSpec::new("graph", GraphDriver));
    app.add_system(SystemSpec::new(
        "verify",
        GoalDriver::new(|e| {
            if e.answer == e.goal.request.to_uppercase() {
                Verification::Accept
            } else {
                Verification::Reject("order".into())
            }
        }),
    ));
    app.add_system(SystemSpec::new("queue", AgendaDriver));
    app.add(ReactPlugin::new(4)).await.unwrap();
    app.run(20).await.unwrap();
    for id in [a, b, c] {
        assert_eq!(
            app.world().resource::<Agenda>().unwrap().state(id),
            Some(&GoalState::Done(Ok(())))
        )
    }
    assert_eq!(model.call_count(), 3);
}

#[tokio::test]
async fn team_formation_adapts_to_load_and_respects_capability_scope() {
    let mut world = World::new();
    let a = add(&mut world, "north", "read", 1, &[]);
    let b = add(&mut world, "south", "read", 2, &[]);
    for id in [a, b] {
        world.insert(id, Learning::new());
    }
    world.insert_resource(TeamExchange::new(1, 2));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut formation = TeamFormation::new(["read", "write"]);
    formation.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        assert_eq!(
            w.resource::<TeamExchange>().unwrap().preferred("read"),
            Some("north")
        );
        w.get_mut::<ReactAgent>(a).unwrap().push_question("busy");
    })
    .await;
    formation.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        assert_eq!(
            w.resource::<TeamExchange>().unwrap().preferred("read"),
            Some("south")
        );
        *w.get_mut::<ReactAgent>(a).unwrap() = ReactAgent::new("north", "");
        w.get_mut::<WorkerProfile>(a).unwrap().set_load(100);
    })
    .await;
    formation.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        assert_eq!(
            w.resource::<TeamExchange>().unwrap().preferred("read"),
            Some("south")
        );
        assert!(
            w.resource::<TeamExchange>()
                .unwrap()
                .preferred("write")
                .is_none()
        );
    })
    .await;
    ctx.with_world_mut(|w| {
        *w.get_mut::<WorkerProfile>(a).unwrap() =
            WorkerProfile::default().offer("write", 1, &[], "report");
    })
    .await;
    formation.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let team = w.resource::<TeamExchange>().unwrap();
        assert_eq!(team.preferred("write"), Some("north"));
        assert_eq!(team.preferred("read"), Some("south"));
    })
    .await;
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn agenda_restores_remediation_and_consumes_a_rejection_once() {
    let mut app = App::new();
    let id = add(app.world_mut(), "reader", "read", 1, &[]);
    app.world_mut().insert(id, Learning::new());
    app.insert_resource(LlmService::from_provider(MockProvider::text("wrong")));
    app.add(ReactPlugin::new(2)).await.unwrap();
    app.add(LearningSystem::new().with_evaluator(|_, _, _| Some(Feedback::Rejected)))
        .await
        .unwrap();
    app.world_mut()
        .get_mut::<ReactAgent>(id)
        .unwrap()
        .push_question("read");
    app.run(4).await.unwrap();
    let mut agenda = Agenda::default();
    agenda.on_rejection("reader", SubGoal::new("read", "repair"), 10, 2);
    app.insert_resource(agenda)
        .insert_resource(TaskGraph::default());
    app.add_system(SystemSpec::new("agenda", AgendaDriver));
    app.run(1).await.unwrap();
    assert_eq!(app.world().resource::<Agenda>().unwrap().active(), Some(1));
    let db = SqliteCheckpoint::open(":memory:", "agenda").unwrap();
    db.save(app.world()).await.unwrap();
    let mut restored = App::new();
    db.restore(restored.world_mut()).await.unwrap();
    let model = MockProvider::echo("repaired");
    restored.insert_resource(LlmService::from_provider(model.clone()));
    restored.add_system(SystemSpec::new("graph", GraphDriver));
    restored.add_system(SystemSpec::new(
        "verify",
        GoalDriver::new(|e| {
            assert_eq!(e.goal.request, "repair");
            Verification::Accept
        }),
    ));
    restored.add_system(SystemSpec::new("agenda", AgendaDriver));
    restored.add(ReactPlugin::new(3)).await.unwrap();
    restored.run(10).await.unwrap();
    let q = restored.world().resource::<Agenda>().unwrap();
    assert_eq!(q.state(1), Some(&GoalState::Done(Ok(()))));
    assert!(q.state(2).is_none());
    assert_eq!(model.call_count(), 1);
}

#[tokio::test]
async fn flexible_formation_reassigns_after_review_without_profile_changes() {
    let mut w = World::new();
    let id = w.spawn_with((
        ReactAgent::new("flex", ""),
        Learning::new(),
        WorkerProfile::default()
            .offer("read", 1, &[], "look")
            .offer("write", 2, &[], "draft")
            .offer("private", 0, &[], "deny"),
    ));
    w.insert_resource(TeamExchange::new(1, 2));
    let ctx = SystemContext::new(WorldHandle::new(w));
    let mut formation = TeamFormation::new(["read", "write"]).flexible();
    for (chosen, other) in [("read", "write"), ("write", "read")] {
        formation.run(ctx.clone()).await.unwrap();
        ctx.with_world_mut(|w| {
            let team = w.resource::<TeamExchange>().unwrap();
            assert_eq!(team.preferred(chosen), Some("flex"));
            assert!(team.preferred(other).is_none());
            assert!(team.preferred("private").is_none());
            assert!(w.get_mut::<WorkerProfile>(id).unwrap().record(
                "read",
                false,
                5,
                std::time::Duration::ZERO
            ));
        })
        .await;
    }
}
