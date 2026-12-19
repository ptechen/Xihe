//! 成本规划、动态组队和重规划的边界。
use xihe::*;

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
