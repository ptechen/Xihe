//! SQLite 进程重启、权限和实体重映射。
#![cfg(feature = "persist")]
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use xihe_ecs_agent::{
    agent_llm::ToolCall,
    agent_memory::{Embedding, MemoryRecord, MemoryWriter},
    *,
};

fn tools(count: &Arc<AtomicUsize>) -> ToolRegistry {
    let mut registry = ToolRegistry::new();
    for name in ["read", "write"] {
        let seen = count.clone();
        let tool = FnTool::new(name, "", move |_, _| {
            seen.fetch_add(1, SeqCst);
            ToolOutcome::text("ok")
        });
        registry.register(if name == "write" {
            tool.requiring_approval()
        } else {
            tool
        });
    }
    registry
}

#[tokio::test]
async fn reopened_database_rebinds_owners_and_requires_a_fresh_approval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("restart.db");
    let count = Arc::new(AtomicUsize::new(0));
    let model = MockProvider::with_script([Reply::tools(vec![
        ToolCall::new("1", "read", json!({})),
        ToolCall::new("2", "write", json!({})),
    ])]);
    let old;
    {
        let mut app = App::new();
        let store = InMemoryStore::new();
        let mut graph = TaskGraph::default();
        graph.add(GraphTask::new("job", "worker", "work")).unwrap();
        old = app.world_mut().spawn_with((ReactAgent::new("worker", ""),));
        store
            .insert(
                MemoryRecord::new(MemoryKind::Fact, "private", Embedding::default())
                    .with_owner(old),
            )
            .await
            .unwrap();
        app.insert_resource(graph)
            .insert_resource(tools(&count))
            .insert_resource(Journal::new())
            .insert_resource(MemoryService::new(store))
            .insert_resource(LlmService::from_provider(model.clone()));
        app.add_system(SystemSpec::new("task_graph", GraphDriver));
        app.add(ReactPlugin::new(4)).await.unwrap();
        assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
        assert!(
            app.world_mut()
                .get_mut::<ReactAgent>(old)
                .unwrap()
                .approve()
        );
        assert_eq!(count.load(SeqCst), 1);
        SqliteCheckpoint::open(&path, "run")
            .unwrap()
            .save(app.world())
            .await
            .unwrap();
    }
    let mut app = App::new();
    app.world_mut().spawn();
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    let ids = db.restore(app.world_mut()).await.unwrap();
    let id = ids["worker"];
    assert!(
        !app.busy(),
        "approval alone must not keep the graph running"
    );
    assert_ne!(old, id);
    let worker = app.world().get::<ReactAgent>(id).unwrap();
    assert_eq!(worker.awaiting().unwrap().agent, id);
    assert!(!worker.has_decision());
    assert_eq!(worker.spend().tool_calls, 1);
    let memory = app.world().resource::<MemoryService>().unwrap().shared();
    assert_eq!(memory.snapshot().await[0].owner, Some(id));
    assert_eq!(memory.remember(MemoryKind::Fact, "new").await.unwrap(), 2);
    app.insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(MockProvider::text("done")));
    app.add_system(SystemSpec::new("task_graph", GraphDriver));
    app.add(ReactPlugin::new(3)).await.unwrap();
    assert_eq!(app.run(3).await.unwrap(), StopReason::Settled);
    assert_eq!(count.load(SeqCst), 1);
    assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
    app.run(5).await.unwrap();
    assert_eq!(count.load(SeqCst), 2);
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("job"),
        Some(&TaskState::Finished("done".into()))
    );
    let recorded = app.world().resource::<Journal>().unwrap();
    let (results, denied) = recorded.lookup_tools(&model.requests()[0]).unwrap();
    assert_eq!((results.len(), denied), (2, 0));
}

#[tokio::test]
async fn restored_approval_binding_does_not_follow_replacement_tools() {
    let db = SqliteCheckpoint::open(":memory:", "approved").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let mut original = App::new();
    original
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("go"),));
    original
        .insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "write",
            json!({}),
            "unused",
        )));
    original.add(ReactPlugin::default()).await.unwrap();
    original.run(2).await.unwrap();
    db.save(original.world()).await.unwrap();

    for late_install in [false, true] {
        let mut app = App::new();
        if !late_install {
            app.insert_resource(tools(&count));
        }
        let id = db.restore(app.world_mut()).await.unwrap()["worker"];
        app.insert_resource(LlmService::from_provider(MockProvider::text("done")));
        app.add(ReactPlugin::default()).await.unwrap();
        if late_install {
            app.insert_resource(tools(&count));
            app.run(1).await.unwrap();
        }
        assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
        app.insert_resource(tools(&count));
        app.run(3).await.unwrap();
        assert_eq!(count.load(SeqCst), 0);
        assert_eq!(app.world().get::<ReactAgent>(id).unwrap().spend().denied, 1);
    }

    // 在工具第一次绑定前提交的批准不能放行随后安装的实现。
    let mut app = App::new();
    let id = db.restore(app.world_mut()).await.unwrap()["worker"];
    app.insert_resource(tools(&count));
    assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
    app.insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(MockProvider::text("done")));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(2).await.unwrap();
    assert_eq!(count.load(SeqCst), 0);
    let agent = app.world_mut().get_mut::<ReactAgent>(id).unwrap();
    assert_eq!(agent.status(), AgentStatus::AwaitingApproval);
    assert!(!agent.has_decision());
    assert!(agent.approve());
    app.run(3).await.unwrap();
    assert_eq!(count.load(SeqCst), 1);
}

#[tokio::test]
async fn legacy_pending_keys_migrate_with_colons_in_both_names_and_call_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy-approval.db");
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let worker = "worker:0:ops";
    let call = "id:0:part";
    let provider =
        MockProvider::with_script([Reply::tools(vec![ToolCall::new(call, "write", json!({}))])]);
    let mut original = App::new();
    original
        .world_mut()
        .spawn_with((ReactAgent::new(worker, "").ask("go"),));
    original
        .insert_resource(tools(&count))
        .insert_resource(Journal::new())
        .insert_resource(LlmService::from_provider(provider.clone()));
    original.add(ReactPlugin::default()).await.unwrap();
    original.run(2).await.unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    for version in [0, 1] {
        db.save(original.world()).await.unwrap();
        let bytes: Vec<u8> = conn
            .query_row("SELECT payload FROM xihe_checkpoints", [], |r| r.get(0))
            .unwrap();
        let mut state: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let journal = &mut state["journal"];
        journal["correlation_version"] = json!(version);
        let pending = journal["pending"].as_object_mut().unwrap();
        let record = pending.values().next().unwrap().clone();
        pending.clear();
        pending.insert(format!("{worker}:0:{call}"), record);
        conn.execute(
            "UPDATE xihe_checkpoints SET payload=?1",
            [serde_json::to_vec(&state).unwrap()],
        )
        .unwrap();

        let mut app = App::new();
        app.insert_resource(tools(&count))
            .insert_resource(LlmService::from_provider(MockProvider::text("done")));
        let id = db.restore(app.world_mut()).await.unwrap()[worker];
        assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
        app.add(ReactPlugin::default()).await.unwrap();
        app.run(3).await.unwrap();
        let journal = app.world().resource::<Journal>().unwrap();
        let (results, denied) = journal.lookup_tools(&provider.requests()[0]).unwrap();
        assert_eq!(denied, 0);
        assert_eq!(results[0].0.id, call);
    }
    assert_eq!(count.load(SeqCst), 2);
}

#[tokio::test]
async fn replaying_a_restored_approval_never_executes_the_remaining_tools() {
    let db = SqliteCheckpoint::open(":memory:", "replay").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let model = MockProvider::with_script([
        Reply::tools(vec![
            ToolCall::new("1", "read", json!({})),
            ToolCall::new("2", "write", json!({})),
            ToolCall::new("3", "read", json!({})),
        ]),
        Reply::text("done"),
    ]);
    let mut app = App::new();
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("go"),));
    let recording = Journal::new();
    app.insert_resource(tools(&count))
        .insert_resource(recording.clone())
        .insert_resource(LlmService::from_provider(model.clone()));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(3).await.unwrap();
    assert_eq!(count.load(SeqCst), 1);
    db.save(app.world()).await.unwrap();
    // 后续真实调用写入另一槽位，保留原来的审批现场。
    let live = SqliteCheckpoint::open(":memory:", "live").unwrap();
    live.save(app.world()).await.unwrap();
    assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
    app.run(4).await.unwrap();
    assert_eq!(count.load(SeqCst), 3);

    let mismatch = Journal::new();
    let request = &model.requests()[0];
    mismatch
        .record(request, &recording.lookup(request).unwrap())
        .unwrap();
    let (mut results, refused) = recording.lookup_tools(request).unwrap();
    results[0].1 = ToolOutcome::text("different prefix");
    mismatch.record_tools(request, results, refused).unwrap();
    for (source, approve, keep_journal, expected) in [
        (recording.clone(), true, true, AgentStatus::Finished),
        (Journal::new(), true, true, AgentStatus::Failed),
        (mismatch, true, true, AgentStatus::Failed),
        (recording.clone(), false, true, AgentStatus::Failed),
        (recording, true, false, AgentStatus::Failed),
    ] {
        let mut replay = App::new();
        let id = db.restore(replay.world_mut()).await.unwrap()["worker"];
        if !keep_journal {
            replay.world_mut().take_resource::<Journal>().unwrap();
        }
        replay
            .insert_resource(tools(&count))
            .insert_resource(LlmService::from_provider(ReplayProvider::new(source)));
        replay.add(ReactPlugin::default()).await.unwrap();
        let agent = replay.world_mut().get_mut::<ReactAgent>(id).unwrap();
        assert!(if approve {
            agent.approve()
        } else {
            agent.reject("no")
        });
        replay.run(4).await.unwrap();
        assert_eq!(count.load(SeqCst), 3);
        let agent = replay.world().get::<ReactAgent>(id).unwrap();
        assert_eq!(agent.status(), expected, "{:?}", agent.error());
        if expected == AgentStatus::Finished {
            assert_eq!(agent.answer(), Some("done"));
            assert_eq!(agent.spend().tool_calls, 3);
            let journal = replay.world().resource::<Journal>().unwrap();
            assert_eq!(
                journal.lookup_tools(&model.requests()[0]).unwrap().0.len(),
                3
            );
        }
    }
}

#[tokio::test]
async fn restoring_an_interrupted_approved_write_closes_the_tool_round() {
    use xihe_ecs_agent::agent_llm::ToolDescriptor;

    struct Write(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl Tool for Write {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("write", "")
        }
        fn requires_approval(&self) -> bool {
            true
        }
        async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
            self.0.fetch_add(1, SeqCst);
            std::future::pending().await
        }
    }

    let count = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(Write(count.clone()));
    let model = MockProvider::tool_then_answer("write", json!({}), "unexpected");
    let mut app = App::new();
    app.insert_resource(Journal::new())
        .insert_resource(registry)
        .insert_resource(LlmService::from_provider(model.clone()));
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("go"),));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(1).await.unwrap();
    assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
    let mut run = Box::pin(app.run(1));
    assert!(futures::poll!(&mut run).is_pending());
    assert_eq!(count.load(SeqCst), 1);
    drop(run);
    app.recover_world().await;

    let db = SqliteCheckpoint::open(":memory:", "interrupted").unwrap();
    db.save(app.world()).await.unwrap();
    let mut restored = App::new();
    let id = db.restore(restored.world_mut()).await.unwrap()["worker"];
    let worker = restored.world().get::<ReactAgent>(id).unwrap();
    assert_eq!(worker.status(), AgentStatus::Failed);
    assert!(worker.error().unwrap().contains("interrupted"));
    assert!(worker.awaiting().is_none());
    assert!(worker.conversation().render().contains("terminated"));
    let journal = restored.world().resource::<Journal>().unwrap();
    assert!(journal.lookup_tools(&model.requests()[0]).is_none());
    restored
        .insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(model.clone()));
    restored.add(ReactPlugin::default()).await.unwrap();
    assert_eq!(restored.run(1).await.unwrap(), StopReason::Settled);
    assert_eq!(model.call_count(), 1);
    assert_eq!(count.load(SeqCst), 1);
}

#[tokio::test]
async fn automatic_frame_save_resumes_without_repeating_a_completed_tool() {
    let db = SqliteCheckpoint::open(":memory:", "job").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let mut first = App::new();
    first
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "read",
            json!({}),
            "unused",
        )))
        .insert_resource(tools(&count));
    first
        .world_mut()
        .spawn_with((ReactAgent::new("job", "").ask("q"),));
    first.add(ReactPlugin::new(1)).await.unwrap();
    first.add_system(SystemSpec::new("checkpoint", db.clone()));
    assert_eq!(
        first.run(1).await.unwrap(),
        StopReason::FrameBudget { frames: 1 }
    );
    let mut second = App::new();
    let id = db.restore(second.world_mut()).await.unwrap()["job"];
    assert!(second.busy());
    second.add(ReactPlugin::new(1)).await.unwrap();
    second
        .insert_resource(LlmService::from_provider(MockProvider::text("done")))
        .insert_resource(tools(&count));
    assert_eq!(second.run(1).await.unwrap(), StopReason::Settled);
    let job = second.world().get::<ReactAgent>(id).unwrap();
    assert_eq!((job.turns(), job.answer()), (2, Some("done")));
    assert_eq!(count.load(SeqCst), 1);
}

#[tokio::test]
async fn restore_refuses_to_replace_local_routing_or_releases() {
    use xihe_ecs_agent::agent_learning::{EvolutionManifest, MetaRouter, Strategy};

    let db = SqliteCheckpoint::open(":memory:", "routing").unwrap();
    let mut saved = World::new();
    saved.spawn_with((ReactAgent::new("worker", ""),));
    saved.insert_resource(MetaRouter::default());
    saved.insert_resource(EvolutionManifest::default());
    db.save(&saved).await.unwrap();

    let mut local = World::new();
    let mut router = MetaRouter::default();
    assert!(router.allow(
        "qa",
        Strategy {
            id: "local".into(),
            model: "model".into(),
            tools: vec![],
            planning: "system".into(),
        }
    ));
    local.insert_resource(router);
    assert!(db.restore(&mut local).await.is_err());
    assert!(
        local
            .resource::<MetaRouter>()
            .unwrap()
            .select("qa")
            .is_some()
    );
    assert!(local.resource::<EvolutionManifest>().is_none());
    assert_eq!(local.query::<&ReactAgent>().count(), 0);

    let mut local = World::new();
    let mut releases = EvolutionManifest::default();
    releases.bind_model("qa", "v1").unwrap();
    local.insert_resource(releases);
    assert!(db.restore(&mut local).await.is_err());
    assert_eq!(
        local.resource::<EvolutionManifest>().unwrap().model("qa"),
        Some("v1")
    );
    assert!(local.resource::<MetaRouter>().is_none());
    assert_eq!(local.query::<&ReactAgent>().count(), 0);

    assert!(db.restore(&mut World::new()).await.is_ok());
}

#[tokio::test]
async fn restore_is_atomic_and_downtime_counts_against_the_deadline() {
    let mut db = SqliteCheckpoint::open(":memory:", "work").unwrap();
    let mut world = World::new();
    let model = MockProvider::text("unused");
    let service = LlmService::from_provider(model.clone());
    world.spawn_with((ReactAgent::new("a", ""),));
    world.spawn_with((ReactAgent::new("b", "")
        .with_service(service.clone())
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(30)))
        .ask("q"),));
    db.save(&world).await.unwrap();
    let mut app = App::new();
    assert!(db.restore(app.world_mut()).await.is_err());
    assert_eq!(app.world().query::<&ReactAgent>().count(), 0);
    db.bind_service("b", service);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let id = db.restore(app.world_mut()).await.unwrap()["b"];
    assert!(db.restore(app.world_mut()).await.is_err());
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(1).await.unwrap();
    assert!(
        app.world()
            .get::<ReactAgent>(id)
            .unwrap()
            .error()
            .unwrap()
            .contains("time_ms")
    );
    assert_eq!(model.call_count(), 0);
}

#[tokio::test]
async fn missing_and_unsupported_slots_leave_world_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.db");
    let db = SqliteCheckpoint::open(&path, "main").unwrap();
    let mut world = World::new();
    world.insert_resource(42u32);
    assert!(db.restore(&mut world).await.is_err());
    db.save(&world).await.unwrap();
    let other = SqliteCheckpoint::open(&path, "other").unwrap();
    assert!(other.restore(&mut world).await.is_err());
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute("UPDATE xihe_checkpoints SET version=2", [])
        .unwrap();
    assert!(db.restore(&mut world).await.is_err());
    conn.execute("UPDATE xihe_checkpoints SET version=1,payload=x'ff'", [])
        .unwrap();
    assert!(db.restore(&mut world).await.is_err());
    assert_eq!(world.resource::<u32>(), Some(&42));
    assert!(world.resource::<Work>().is_none());
}

#[tokio::test]
async fn last_frame_includes_deferred_creates_updates_and_deletes() {
    let db = SqliteCheckpoint::open(":memory:", "final").unwrap();
    let mut app = App::new();
    let old = app.world_mut().spawn_with((ReactAgent::new("old", ""),));
    let retained = app
        .world_mut()
        .spawn_with((ReactAgent::new("retained", ""),));
    app.add_system(SystemSpec::new(
        "edit",
        xihe_ecs_agent::ecs_schedule::system("edit", move |ctx| async move {
            ctx.enqueue(move |world| {
                world.despawn(old);
                world
                    .get_mut::<ReactAgent>(retained)
                    .unwrap()
                    .finish("updated");
                world.spawn_with((ReactAgent::new("new", "").ask("ready"),));
                Work::ensure(world).begin("more");
            });
            Ok(())
        }),
    ));
    app.add_system(SystemSpec::new("save", db.clone()));
    assert_eq!(
        app.run(1).await.unwrap(),
        StopReason::FrameBudget { frames: 1 }
    );
    let mut world = World::new();
    let ids = db.restore(&mut world).await.unwrap();
    assert_eq!(ids.len(), 2);
    assert!(!ids.contains_key("old"));
    assert_eq!(
        world.get::<ReactAgent>(ids["retained"]).unwrap().answer(),
        Some("updated")
    );
    assert!(world.get::<ReactAgent>(ids["new"]).unwrap().awaits_model());
}

#[tokio::test]
async fn custom_react_owner_can_settle_after_restore() {
    let db = SqliteCheckpoint::open(":memory:", "custom").unwrap();
    let mut world = World::new();
    world.spawn_with((ReactAgent::new("job", "").ask("q"),));
    db.save(&world).await.unwrap();
    let mut app = App::new();
    app.insert_resource(LlmService::from_provider(MockProvider::text("ok")));
    app.add_system(SystemSpec::new("run-custom", React::new().named("worker")));
    let id = db.restore(app.world_mut()).await.unwrap()["job"];
    assert!(app.busy());
    assert_eq!(app.run(1).await.unwrap(), StopReason::Settled);
    assert_eq!(
        app.world().get::<ReactAgent>(id).unwrap().answer(),
        Some("ok")
    );
    assert!(!app.busy());
    assert_eq!(app.run(1).await.unwrap(), StopReason::Settled);
}

#[tokio::test]
async fn retry_identity_survives_an_approval_checkpoint_and_another_retry() {
    use xihe_ecs_agent::agent_llm::LlmError;
    let db = SqliteCheckpoint::open(":memory:", "retry").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let model = MockProvider::with_script([
        Reply::tool("read", json!({})),
        Reply::fail(LlmError::config("first failed")),
        Reply::tool("write", json!({})),
    ]);
    let mut graph = TaskGraph::new(1);
    graph
        .add(GraphTask::child("job", "parent", "q").retries(2))
        .unwrap();
    let mut app = App::new();
    app.world_mut().spawn_with((ReactAgent::new("parent", ""),));
    app.insert_resource(graph)
        .insert_resource(Journal::new())
        .insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(model.clone()))
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    app.add(ReactPlugin::default()).await.unwrap();
    assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
    assert_eq!(count.load(SeqCst), 1);
    let approval_request = &model.requests()[2];
    db.save(app.world()).await.unwrap();

    let next = MockProvider::with_script([
        Reply::fail(LlmError::config("second failed")),
        Reply::text("third succeeded"),
    ]);
    let mut restored = App::new();
    restored
        .insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(next.clone()))
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    restored.add(ReactPlugin::default()).await.unwrap();
    let ids = db.restore(restored.world_mut()).await.unwrap();
    assert!(
        restored
            .world_mut()
            .get_mut::<ReactAgent>(ids["child/job"])
            .unwrap()
            .approve()
    );
    assert_eq!(restored.run(6).await.unwrap(), StopReason::Settled);
    let journal = restored.world().resource::<Journal>().unwrap();
    let (results, denied) = journal.lookup_tools(approval_request).unwrap();
    assert_eq!((results[0].0.name.as_str(), denied), ("write", 0));
    assert_eq!(count.load(SeqCst), 2);
    assert_ne!(next.requests()[1].correlation, approval_request.correlation);
    assert_eq!(
        restored
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("job"),
        Some(&TaskState::Finished("third succeeded".into()))
    );
}

#[tokio::test]
async fn non_finite_memory_cannot_overwrite_a_valid_checkpoint() {
    use xihe_ecs_agent::agent_memory::{HashingEmbedder, SearchOptions};
    let db = SqliteCheckpoint::open(":memory:", "keep").unwrap();
    let mut world = World::new();
    let valid = InMemoryStore::new();
    valid.remember(MemoryKind::Fact, "original").await.unwrap();
    world.insert_resource(MemoryService::new(valid));
    db.save(&world).await.unwrap();

    let vector = InMemoryStore::bare(1);
    vector
        .insert(MemoryRecord::new(
            MemoryKind::Fact,
            "bad vector",
            Embedding::new(vec![f64::NAN]),
        ))
        .await
        .unwrap();
    let salience = InMemoryStore::bare(1);
    salience
        .insert(
            MemoryRecord::new(MemoryKind::Fact, "bad salience", Embedding::new(vec![1.0]))
                .with_salience(f64::INFINITY),
        )
        .await
        .unwrap();
    for invalid in [
        vector,
        salience,
        InMemoryStore::new().with_options(SearchOptions {
            mmf_lambda: f64::NAN,
            ..Default::default()
        }),
        InMemoryStore::new().with_options(SearchOptions {
            unowned_penalty: f64::NEG_INFINITY,
            ..Default::default()
        }),
        InMemoryStore::with_embedder(HashingEmbedder::new(8).with_trigram_weight(f64::NAN)),
    ] {
        world.insert_resource(MemoryService::new(invalid));
        assert!(
            db.save(&world)
                .await
                .unwrap_err()
                .to_string()
                .contains("non-finite")
        );
        let mut restored = World::new();
        db.restore(&mut restored).await.unwrap();
        let records = restored
            .resource::<MemoryService>()
            .unwrap()
            .store()
            .snapshot()
            .await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].text, "original");
    }
}

#[tokio::test]
async fn automatic_checkpoint_survives_a_crash_before_tool_writeback_without_manual_save() {
    automatic_checkpoint_crash(false).await;
}

#[tokio::test]
async fn nested_schedule_preserves_the_outer_automatic_checkpoint() {
    automatic_checkpoint_crash(true).await;
}

async fn automatic_checkpoint_crash(nested: bool) {
    use xihe_ecs_agent::agent_llm::ToolDescriptor;
    struct Nested(Schedule);
    #[async_trait::async_trait]
    impl System for Nested {
        async fn run(&mut self, ctx: SystemContext) -> xihe_ecs_agent::ecs_schedule::SysResult {
            self.0.execute(&ctx).await
        }
    }
    struct Write(Arc<tokio::sync::Notify>);
    #[async_trait::async_trait]
    impl Tool for Write {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("write", "")
        }
        fn requires_approval(&self) -> bool {
            true
        }
        async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash.db");
    let model = MockProvider::tool_then_answer("write", json!({}), "unexpected");
    {
        let started = Arc::new(tokio::sync::Notify::new());
        let mut registry = ToolRegistry::new();
        registry.register(Write(started.clone()));
        let mut app = App::new();
        app.insert_resource(Journal::new())
            .insert_resource(registry)
            .insert_resource(LlmService::from_provider(model.clone()));
        let id = app
            .world_mut()
            .spawn_with((ReactAgent::new("worker", "").ask("go"),));
        if nested {
            let mut schedule = Schedule::new();
            schedule.add(SystemSpec::new("react", React::new()));
            app.add_system(SystemSpec::new("inner", Nested(schedule)));
        } else {
            app.add(ReactPlugin::default()).await.unwrap();
        }
        app.add_system(SystemSpec::new(
            "checkpoint",
            SqliteCheckpoint::open(&path, "run").unwrap(),
        ));
        app.run(1).await.unwrap();
        assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
        tokio::select! {
            result = app.run(1) => panic!("tool returned early: {result:?}"),
            _ = started.notified() => {},
            _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("write did not start"),
        }
        // 直接丢弃应用，不再运行帧末系统，也不调用 save。
    }
    let mut restored = App::new();
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    let id = db.restore(restored.world_mut()).await.unwrap()["worker"];
    let worker = restored.world_mut().get_mut::<ReactAgent>(id).unwrap();
    assert_eq!(worker.status(), AgentStatus::Failed);
    assert!(!worker.approve());
    assert!(worker.error().unwrap().contains("interrupted"));
    assert_eq!(model.call_count(), 1);
}

#[tokio::test]
async fn restored_graph_only_recycles_the_remapped_child() {
    let db = SqliteCheckpoint::open(":memory:", "child").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph.add(GraphTask::child("job", "lead", "work")).unwrap();
    app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.run(1).await.unwrap();
    db.save(app.world()).await.unwrap();
    let mut restored = App::new();
    restored.world_mut().spawn_many(4);
    let ids = db.restore(restored.world_mut()).await.unwrap();
    let child = ids["child/job"];
    restored
        .world_mut()
        .get_mut::<ReactAgent>(child)
        .unwrap()
        .finish("ok");
    restored.add_system(SystemSpec::new("graph", GraphDriver));
    restored.run(1).await.unwrap();
    assert!(!restored.world().is_alive(child));
    assert_eq!(
        restored
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("job"),
        Some(&TaskState::Finished("ok".into()))
    );
}

#[tokio::test]
async fn failed_intent_write_prevents_automatic_tool_execution() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("failed-write.db");
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_save BEFORE INSERT ON xihe_checkpoints
             BEGIN SELECT RAISE(ABORT, 'reject intent'); END;",
        )
        .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let calls = count.clone();
    registry.register(FnTool::new("send", "", move |_, _| {
        calls.fetch_add(1, SeqCst);
        ToolOutcome::text("sent")
    }));
    let mut app = App::new();
    app.insert_resource(registry)
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "send",
            json!({}),
            "unexpected",
        )));
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("go"),));
    app.add(ReactPlugin::default()).await.unwrap();
    app.add_system(SystemSpec::new("checkpoint", db));
    // 帧末保存也会失败。执行前的错误应已写回智能体。
    assert!(app.run(1).await.is_err());
    assert_eq!(count.load(SeqCst), 0);
    let agent = app.world().get::<ReactAgent>(id).unwrap();
    assert_eq!(agent.status(), AgentStatus::Failed);
    assert!(agent.error().unwrap().contains("reject intent"));
}

#[tokio::test]
async fn manual_save_and_restore_protect_approval_without_rewriting_the_snapshot() {
    for restart in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manual.db");
        let calls = Arc::new(AtomicUsize::new(0));
        let mut app = App::new();
        app.insert_resource(tools(&calls))
            .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
                "write",
                json!({}),
                "ok",
            )));
        let mut id = app
            .world_mut()
            .spawn_with((ReactAgent::new("job", "").ask("go"),));
        app.add(ReactPlugin::new(1)).await.unwrap();
        app.run(1).await.unwrap();
        SqliteCheckpoint::open(&path, "run")
            .unwrap()
            .save(app.world())
            .await
            .unwrap();
        if restart {
            app = App::new();
            app.world_mut().spawn_many(3);
            app.insert_resource(tools(&calls));
            app.add(ReactPlugin::new(1)).await.unwrap();
            id = SqliteCheckpoint::open(&path, "run")
                .unwrap()
                .restore(app.world_mut())
                .await
                .unwrap()["job"];
        }
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_full BEFORE INSERT ON xihe_checkpoints
            BEGIN SELECT RAISE(ABORT, 'unexpected full save'); END;",
        )
        .unwrap();
        assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
        app.run(1).await.unwrap();
        assert_eq!(calls.load(SeqCst), 1);
        drop(app);
        let marked: String = conn
            .query_row("SELECT agent FROM xihe_effects WHERE slot='run'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(marked, "job");
        let mut restored = World::new();
        let id = SqliteCheckpoint::open(&path, "run")
            .unwrap()
            .restore(&mut restored)
            .await
            .unwrap()["job"];
        let agent = restored.get_mut::<ReactAgent>(id).unwrap();
        assert_eq!(agent.status(), AgentStatus::Failed);
        assert!(!agent.approve());
        assert!(agent.error().unwrap().contains("interrupted"));
    }
}

#[tokio::test]
async fn rejected_intent_prevents_a_tool_even_with_a_valid_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blocked.db");
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "read",
            json!({}),
            "ok",
        )));
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("job", "").ask("go"),));
    db.save(app.world()).await.unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER deny BEFORE INSERT ON xihe_effects
         BEGIN SELECT RAISE(ABORT, 'blocked intent'); END;",
        )
        .unwrap();
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(1).await.unwrap();
    assert_eq!(calls.load(SeqCst), 0);
    assert!(
        app.world()
            .get::<ReactAgent>(id)
            .unwrap()
            .error()
            .unwrap()
            .contains("blocked intent")
    );
}

#[tokio::test]
async fn snapshot_and_intent_cleanup_commit_together() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.db");
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "read",
            json!({}),
            "ok",
        )));
    app.world_mut()
        .spawn_with((ReactAgent::new("job", "").ask("go"),));
    app.add(ReactPlugin::new(3)).await.unwrap();
    db.save(app.world()).await.unwrap();
    app.run(2).await.unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_cleanup BEFORE DELETE ON xihe_effects
        BEGIN SELECT RAISE(ABORT, 'keep old snapshot'); END;",
    )
    .unwrap();
    assert!(db.save(app.world()).await.is_err());
    let mut old = World::new();
    let id = SqliteCheckpoint::open(&path, "run")
        .unwrap()
        .restore(&mut old)
        .await
        .unwrap()["job"];
    assert_eq!(
        old.get::<ReactAgent>(id).unwrap().status(),
        AgentStatus::Failed
    );
    conn.execute_batch("DROP TRIGGER reject_cleanup;").unwrap();
    db.save(app.world()).await.unwrap();
    let mut current = World::new();
    let id = db.restore(&mut current).await.unwrap()["job"];
    assert_eq!(current.get::<ReactAgent>(id).unwrap().answer(), Some("ok"));
}

#[tokio::test]
async fn interrupted_graph_effect_cannot_be_retried_or_sent_to_a_fallback() {
    let db = SqliteCheckpoint::open(":memory:", "graph").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph
        .add(
            GraphTask::child("job", "lead", "go")
                .retries(2)
                .fallback("backup"),
        )
        .unwrap();
    app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
    app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    app.run(1).await.unwrap();
    db.save(app.world()).await.unwrap();
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "read",
            json!({}),
            "ok",
        )));
    app.add(ReactPlugin::new(1)).await.unwrap();
    app.run(1).await.unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    let mut next = App::new();
    let ids = db.restore(next.world_mut()).await.unwrap();
    let model = MockProvider::tool_then_answer("read", json!({}), "unexpected");
    next.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(model.clone()))
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    next.add(ReactPlugin::default()).await.unwrap();
    next.run(5).await.unwrap();
    assert_eq!(model.call_count(), 0);
    assert_eq!(calls.load(SeqCst), 1);
    assert!(!next.world().is_alive(ids["child/job"]));
    assert!(
        matches!(next.world().resource::<TaskGraph>().unwrap().state("job"),
        Some(TaskState::Failed(reason)) if reason.contains("interrupted"))
    );
}

#[tokio::test]
async fn automatic_checkpoint_writes_one_snapshot_for_a_batch_with_a_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch.db");
    let db = SqliteCheckpoint::open(&path, "run").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    let batch = (0..8)
        .map(|i| ToolCall::new(i.to_string(), "read", json!({})))
        .collect();
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::with_script([
            Reply::tools(batch),
        ])));
    app.world_mut()
        .spawn_with((ReactAgent::new("job", "").ask("go"),));
    db.save(app.world()).await.unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE audit(kind TEXT);
         CREATE TRIGGER full_save AFTER UPDATE ON xihe_checkpoints
         BEGIN INSERT INTO audit VALUES ('full'); END;
         CREATE TRIGGER marker BEFORE INSERT ON xihe_effects
         BEGIN INSERT INTO audit VALUES ('marker'); END;",
    )
    .unwrap();
    app.add(ReactPlugin::new(1)).await.unwrap();
    app.add_system(SystemSpec::new("checkpoint", db));
    app.run(1).await.unwrap();
    assert_eq!(calls.load(SeqCst), 8);
    let events = conn
        .prepare("SELECT kind FROM audit ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(events, ["marker", "full"]);
}

#[tokio::test]
async fn a_new_task_on_the_same_entity_uses_a_fresh_snapshot() {
    let db = SqliteCheckpoint::open(":memory:", "new-task").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("initial"),));
    db.save(app.world()).await.unwrap();
    let worker = app.world_mut().get_mut::<ReactAgent>(id).unwrap();
    worker.finish("complete");
    worker.push_question("another task");
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "read",
            json!({}),
            "unused",
        )));
    app.add(ReactPlugin::new(1)).await.unwrap();
    app.run(1).await.unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    let mut restored = World::new();
    let id = db.restore(&mut restored).await.unwrap()["worker"];
    let agent = restored.get::<ReactAgent>(id).unwrap();
    assert_eq!(agent.status(), AgentStatus::Failed);
    assert!(agent.conversation().render().contains("another task"));
}

#[tokio::test]
async fn concurrent_intents_are_isolated_by_worker_and_checkpoint_slot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slots.db");
    let first = SqliteCheckpoint::open(&path, "historical").unwrap();
    let second = SqliteCheckpoint::open(&path, "current").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::with_script([
            Reply::tool("read", json!({})),
            Reply::tool("read", json!({})),
        ])));
    for name in ["alice", "bob"] {
        app.world_mut()
            .spawn_with((ReactAgent::new(name, "").ask("go"),));
    }
    app.world_mut().spawn_with((ReactAgent::new("idle", ""),));
    first.save(app.world()).await.unwrap();
    second.save(app.world()).await.unwrap();
    app.add(ReactPlugin::new(1)).await.unwrap();
    app.run(1).await.unwrap();
    assert_eq!(calls.load(SeqCst), 2);
    for (db, expected) in [(first, AgentStatus::Working), (second, AgentStatus::Failed)] {
        let mut restored = World::new();
        let ids = db.restore(&mut restored).await.unwrap();
        for name in ["alice", "bob"] {
            assert_eq!(
                restored.get::<ReactAgent>(ids[name]).unwrap().status(),
                expected
            );
        }
        assert_eq!(
            restored.get::<ReactAgent>(ids["idle"]).unwrap().status(),
            AgentStatus::Idle
        );
    }
}

#[tokio::test]
async fn a_checkpoint_cannot_rebind_a_graph_node_to_an_agents_next_task() {
    let db = SqliteCheckpoint::open(":memory:", "reused").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph
        .add(GraphTask::child("job", "lead", "original"))
        .unwrap();
    app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.run(1).await.unwrap();
    let child = app
        .world()
        .query::<(Entity, &ReactAgent)>()
        .find(|(_, agent)| agent.name() == "child/job")
        .unwrap()
        .0;
    let agent = app.world_mut().get_mut::<ReactAgent>(child).unwrap();
    agent.finish("original");
    agent.push_question("new");
    db.save(app.world()).await.unwrap();
    // GraphDriver 还未来得及收集失效分派时，另一个工具就可能触发新的完整快照。
    let mut intermediate = World::new();
    intermediate.spawn_many(2);
    db.restore(&mut intermediate).await.unwrap();
    db.save(&intermediate).await.unwrap();
    let mut restored = App::new();
    let id = db.restore(restored.world_mut()).await.unwrap()["child/job"];
    assert_eq!(
        restored.world().get::<ReactAgent>(id).unwrap().status(),
        AgentStatus::Working
    );
    restored
        .world_mut()
        .get_mut::<ReactAgent>(id)
        .unwrap()
        .finish("other answer");
    restored.add_system(SystemSpec::new("graph", GraphDriver));
    restored.run(1).await.unwrap();
    assert_eq!(
        restored.world().get::<ReactAgent>(id).unwrap().answer(),
        Some("other answer")
    );
    assert!(matches!(
        restored
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("job"),
        Some(TaskState::Failed(_))
    ));
}

#[tokio::test]
async fn a_saved_idle_replacement_allows_the_graph_to_use_its_backup() {
    let db = SqliteCheckpoint::open(":memory:", "replaced").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph
        .add(GraphTask::new("job", "primary", "q").fallback("backup"))
        .unwrap();
    let primary = app
        .world_mut()
        .spawn_with((ReactAgent::new("primary", ""),));
    app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.run(1).await.unwrap();
    *app.world_mut().get_mut::<ReactAgent>(primary).unwrap() = ReactAgent::new("primary", "");
    db.save(app.world()).await.unwrap();
    let mut restored = App::new();
    let ids = db.restore(restored.world_mut()).await.unwrap();
    restored.add_system(SystemSpec::new("graph", GraphDriver));
    restored.run(1).await.unwrap();
    for (name, expected) in [
        ("primary", AgentStatus::Idle),
        ("backup", AgentStatus::Working),
    ] {
        assert_eq!(
            restored
                .world()
                .get::<ReactAgent>(ids[name])
                .unwrap()
                .status(),
            expected
        );
    }
}

#[tokio::test]
async fn old_graph_checkpoints_without_task_ids_neither_recycle_nor_redispatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let db = SqliteCheckpoint::open(&path, "legacy").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph
        .add(
            GraphTask::child("job", "lead", "q")
                .retries(1)
                .fallback("backup"),
        )
        .unwrap();
    app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
    app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.run(1).await.unwrap();
    db.save(app.world()).await.unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let bytes: Vec<u8> = conn
        .query_row("SELECT payload FROM xihe_checkpoints", [], |r| r.get(0))
        .unwrap();
    let mut snapshot: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for entry in snapshot["agents"].as_array_mut().unwrap() {
        let agent = entry["agent"].as_object_mut().unwrap();
        agent.remove("task_id");
        agent.remove("effect_interrupted");
    }
    let job = snapshot["graph"]["nodes"]["job"].as_object_mut().unwrap();
    job.remove("assigned_task");
    job.remove("checked");
    conn.execute(
        "UPDATE xihe_checkpoints SET payload=?1",
        [serde_json::to_vec(&snapshot).unwrap()],
    )
    .unwrap();
    let mut restored = App::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let model = MockProvider::tool_then_answer("read", json!({}), "unexpected");
    restored
        .insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(model.clone()));
    // 让 ReAct 在 GraphDriver 之前运行，确保恢复本身就已隔离任务。
    restored.add(ReactPlugin::default()).await.unwrap();
    restored.add_system(SystemSpec::new("graph", GraphDriver));
    let ids = db.restore(restored.world_mut()).await.unwrap();
    restored.run(3).await.unwrap();
    assert_eq!(model.call_count(), 0);
    assert_eq!(calls.load(SeqCst), 0);
    assert_eq!(
        restored
            .world()
            .get::<ReactAgent>(ids["child/job"])
            .unwrap()
            .status(),
        AgentStatus::Failed
    );
    assert!(restored.world().is_alive(ids["child/job"]));
    assert_eq!(
        restored
            .world()
            .get::<ReactAgent>(ids["backup"])
            .unwrap()
            .status(),
        AgentStatus::Idle
    );
    assert!(matches!(
        restored
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("job"),
        Some(TaskState::Failed(_))
    ));

    // 旧节点仍指向原世代，但同名工作者已在新世代运行另一项任务。
    let assigned = snapshot["graph"]["nodes"]["job"]["assigned"].clone();
    let original: Entity = serde_json::from_value(assigned.clone()).unwrap();
    let replacement = Entity::from_raw(original.index(), original.generation() + 1);
    for entry in snapshot["agents"].as_array_mut().unwrap() {
        if entry["entity"] == assigned {
            entry["entity"] = json!(replacement);
        }
    }
    conn.execute(
        "UPDATE xihe_checkpoints SET payload=?1",
        [serde_json::to_vec(&snapshot).unwrap()],
    )
    .unwrap();
    let mut world = World::new();
    let id = db.restore(&mut world).await.unwrap()["child/job"];
    assert_eq!(
        world.get::<ReactAgent>(id).unwrap().status(),
        AgentStatus::Working
    );
}

#[tokio::test]
async fn questions_during_approval_survive_restore_and_follow_all_tool_results() {
    let db = SqliteCheckpoint::open(":memory:", "deferred").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    app.insert_resource(tools(&calls))
        .insert_resource(Journal::new())
        .insert_resource(LlmService::from_provider(MockProvider::with_script([
            Reply::tools(vec![
                ToolCall::new("one", "write", json!({})),
                ToolCall::new("two", "write", json!({})),
            ]),
        ])));
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("job", "").ask("initial"),));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(1).await.unwrap();
    let agent = app.world_mut().get_mut::<ReactAgent>(id).unwrap();
    agent.push_question("follow up");
    agent.observe("context");
    *agent = agent.clone().ask("next");
    assert_eq!(agent.status(), AgentStatus::AwaitingApproval);
    assert!(agent.approve());
    db.save(app.world()).await.unwrap();

    let model = MockProvider::text("done");
    let mut restored = App::new();
    let id = db.restore(restored.world_mut()).await.unwrap()["job"];
    restored
        .insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(model.clone()));
    restored.add(ReactPlugin::default()).await.unwrap();
    for expected in ["one", "two"] {
        restored.run(1).await.unwrap();
        assert_eq!(model.call_count(), 0);
        let agent = restored.world_mut().get_mut::<ReactAgent>(id).unwrap();
        assert_eq!(agent.pending_call().unwrap().id, expected);
        assert!(agent.approve());
    }
    restored.run(3).await.unwrap();
    assert_eq!(calls.load(SeqCst), 2);
    let messages = model.last_request().unwrap().messages;
    assert_eq!(messages[2].tool_call_id.as_deref(), Some("one"));
    assert_eq!(messages[3].tool_call_id.as_deref(), Some("two"));
    assert_eq!(
        messages[4..]
            .iter()
            .map(|msg| msg.content.as_str())
            .collect::<Vec<_>>(),
        ["follow up", "context", "next"]
    );
}

#[tokio::test]
async fn an_approval_moved_to_another_entity_cannot_overwrite_a_valid_snapshot() {
    let db = SqliteCheckpoint::open(":memory:", "valid").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = App::new();
    app.insert_resource(tools(&calls))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "write",
            json!({}),
            "unused",
        )));
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("go"),));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(1).await.unwrap();
    db.save(app.world()).await.unwrap();
    let worker = app.world().get::<ReactAgent>(id).unwrap().clone();
    app.world_mut().despawn(id);
    let replacement = app.world_mut().spawn_with((worker,));
    assert_ne!(id, replacement);
    assert!(
        db.save(app.world())
            .await
            .unwrap_err()
            .to_string()
            .contains("approval identity")
    );
    let mut restored = World::new();
    let id = db.restore(&mut restored).await.unwrap()["worker"];
    assert_eq!(
        restored
            .get::<ReactAgent>(id)
            .unwrap()
            .awaiting()
            .unwrap()
            .agent,
        id
    );
}

#[tokio::test]
async fn concurrent_checkpoint_does_not_commit_another_agents_inflight_approval() {
    // 同一响应会命中旧的 Incomplete，不同响应会与旧响应指纹冲突。
    for call_id in ["original", "new"] {
        resume_after_concurrent_snapshot(call_id).await;
    }
}

async fn resume_after_concurrent_snapshot(call_id: &str) {
    use tokio::sync::Notify;
    use xihe_ecs_agent::agent::{ApprovalRequest, Approver, Decision, React};
    use xihe_ecs_agent::agent_llm::{
        GenerationRequest, GenerationResponse, LlmError, Provider, ToolDescriptor,
    };

    struct WaitForApproval(Arc<Notify>);
    #[async_trait::async_trait]
    impl Approver for WaitForApproval {
        async fn decide(&self, _: &ApprovalRequest) -> Decision {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    fn waiting_model(call_id: &str) -> MockProvider {
        MockProvider::with_script([
            Reply::tools(vec![ToolCall::new(call_id, "write", json!({}))]),
            Reply::text("done"),
        ])
        .with_model("race")
    }

    struct RacingModel(Arc<Notify>);
    #[async_trait::async_trait]
    impl Provider for RacingModel {
        fn id(&self) -> &str {
            "race"
        }
        fn default_model(&self) -> &str {
            "race"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            if request.correlation.as_ref().unwrap().agent != "writer" {
                return waiting_model("original").generate(request).await;
            }
            self.0.notified().await;
            Ok(GenerationResponse {
                tool_calls: vec![ToolCall::new("commit", "commit", json!({}))],
                ..Default::default()
            })
        }
    }
    struct Commit(Arc<Notify>);
    #[async_trait::async_trait]
    impl Tool for Commit {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("commit", "")
        }
        async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.db");
    let calls = Arc::new(AtomicUsize::new(0));
    let committed = Arc::new(Notify::new());
    let registry = || {
        let mut registry = tools(&calls);
        registry.register(Commit(committed.clone()));
        registry
    };
    {
        let waiting = Arc::new(Notify::new());
        let mut app = App::new();
        app.insert_resource(Journal::new())
            .insert_resource(registry())
            .insert_resource(LlmService::from_provider(RacingModel(waiting.clone())))
            .add_system(SystemSpec::new(
                "react",
                React::new().with_approver(WaitForApproval(waiting)),
            ))
            .add_system(SystemSpec::new(
                "checkpoint",
                SqliteCheckpoint::open(&path, "run").unwrap(),
            ));
        for name in ["waiting", "writer"] {
            app.world_mut()
                .spawn_with((ReactAgent::new(name, "").ask("go"),));
        }
        tokio::select! {
            result = app.run(1) => panic!("unexpected completion: {result:?}"),
            _ = committed.notified() => {},
            _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("write did not start"),
        }
    }

    let mut app = App::new();
    let model = waiting_model(call_id);
    app.insert_resource(registry())
        .insert_resource(LlmService::from_provider(model.clone()));
    app.add(ReactPlugin::default()).await.unwrap();
    let ids = SqliteCheckpoint::open(&path, "run")
        .unwrap()
        .restore(app.world_mut())
        .await
        .unwrap();
    assert_eq!(
        app.world()
            .get::<ReactAgent>(ids["writer"])
            .unwrap()
            .status(),
        AgentStatus::Failed
    );
    assert_eq!(
        app.world().resource::<Journal>().unwrap().len(),
        1,
        "the writer's in-flight record must survive"
    );
    app.run(2).await.unwrap();
    let agent = app
        .world_mut()
        .get_mut::<ReactAgent>(ids["waiting"])
        .unwrap();
    assert_eq!(
        agent.status(),
        AgentStatus::AwaitingApproval,
        "{:?}",
        agent.error()
    );
    assert_eq!(calls.load(SeqCst), 0);
    assert!(agent.approve());
    app.run(3).await.unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    assert_eq!(
        app.world()
            .get::<ReactAgent>(ids["waiting"])
            .unwrap()
            .answer(),
        Some("done")
    );
    assert!(
        app.world()
            .resource::<Journal>()
            .unwrap()
            .lookup_tools(&model.requests()[0])
            .is_some()
    );
}

#[tokio::test]
async fn an_unreadable_nested_answer_cannot_replace_a_valid_checkpoint() {
    let db = SqliteCheckpoint::open(":memory:", "depth").unwrap();
    let mut world = World::new();
    let id = world
        .spawn_with((ReactAgent::new("nested", "")
            .with_format(ResponseFormat::json(json!({"type": "array"}))),));
    world.get_mut::<ReactAgent>(id).unwrap().finish("[]");
    db.save(&world).await.unwrap();

    let worker = world.get_mut::<ReactAgent>(id).unwrap();
    worker.finish(format!("{}0{}", "[".repeat(125), "]".repeat(125)));
    assert!(worker.structured().is_some());
    assert!(db.save(&world).await.is_err());
    let mut restored = World::new();
    let id = db.restore(&mut restored).await.unwrap()["nested"];
    assert_eq!(restored.get::<ReactAgent>(id).unwrap().answer(), Some("[]"));
}

#[tokio::test]
async fn a_partial_view_cannot_replace_a_complete_manual_checkpoint() {
    let db = SqliteCheckpoint::open(":memory:", "complete").unwrap();
    let mut world = World::new();
    world.spawn_with((ReactAgent::new("worker", "").ask("go"),));
    world.insert_resource(Journal::new());
    let handle = WorldHandle::new(world);
    db.save(&*handle.read().await).await.unwrap();
    let view = handle
        .view(&xihe_ecs_agent::ecs_schedule::Access::read_resource::<
            Journal,
        >())
        .await;
    assert!(db.save(&view).await.is_err());
    drop(view);
    let mut restored = World::new();
    let ids = db.restore(&mut restored).await.unwrap();
    assert!(ids.contains_key("worker"));
    assert!(restored.resource::<Journal>().is_some());
}

#[tokio::test]
async fn graph_runs_survive_checkpoints_between_graphs_and_during_approval() {
    check_graph_approval_restore(true).await;
}

#[tokio::test]
async fn resident_graph_runs_survive_checkpoints_between_graphs_and_during_approval() {
    check_graph_approval_restore(false).await;
}

async fn check_graph_approval_restore(child: bool) {
    let db = SqliteCheckpoint::open(":memory:", "runs").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut initial = World::new();
    initial.spawn_with((ReactAgent::new("lead", ""),));
    initial.insert_resource(Journal::new());
    db.save(&initial).await.unwrap();
    let mut requests = Vec::new();
    for answer in ["first", "second"] {
        let mut app = App::new();
        db.restore(app.world_mut()).await.unwrap();
        let mut graph = TaskGraph::default();
        let task = if child {
            GraphTask::child("job", "lead", "same")
        } else {
            GraphTask::new("job", "lead", "same")
        };
        graph.add(task).unwrap();
        let model = MockProvider::tool_then_answer("write", json!({}), answer);
        app.insert_resource(graph)
            .insert_resource(tools(&calls))
            .insert_resource(LlmService::from_provider(model.clone()))
            .add_system(SystemSpec::new("graph", GraphDriver));
        app.add(ReactPlugin::default()).await.unwrap();
        app.run(3).await.unwrap();
        assert_eq!(model.call_count(), 1);
        requests.push(model.requests()[0].clone());
        db.save(app.world()).await.unwrap();

        let mut resumed = App::new();
        resumed.insert_resource(tools(&calls));
        let worker = if child { "child/job" } else { "lead" };
        let id = db.restore(resumed.world_mut()).await.unwrap()[worker];
        assert!(
            resumed
                .world_mut()
                .get_mut::<ReactAgent>(id)
                .unwrap()
                .approve()
        );
        resumed
            .insert_resource(LlmService::from_provider(model))
            .add_system(SystemSpec::new("graph", GraphDriver));
        resumed.add(ReactPlugin::default()).await.unwrap();
        resumed.run(4).await.unwrap();
        let graph = resumed.world_mut().take_resource::<TaskGraph>().unwrap();
        assert_eq!(
            graph.state("job"),
            Some(&TaskState::Finished(answer.into()))
        );
        let journal = resumed.world().resource::<Journal>().unwrap();
        assert!(
            requests
                .iter()
                .all(|req| journal.lookup_tools(req).is_some())
        );
        db.save(resumed.world()).await.unwrap();
    }
    assert_ne!(requests[0].correlation, requests[1].correlation);
    assert_eq!(calls.load(SeqCst), 2);
}

#[tokio::test]
async fn restored_batch_binds_late_tools_without_granting_missing_or_replaced_calls() {
    let db = SqliteCheckpoint::open(":memory:", "partial-tools").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let mut original = App::new();
    original
        .insert_resource(tools(&count))
        .insert_resource(LlmService::from_provider(MockProvider::with_script([
            Reply::tools(vec![
                ToolCall::new("1", "write", json!({})),
                ToolCall::new("2", "read", json!({})),
                ToolCall::new("3", "unknown", json!({})),
            ]),
        ])));
    original
        .world_mut()
        .spawn_with((ReactAgent::new("worker", "").ask("go"),));
    original.add(ReactPlugin::default()).await.unwrap();
    original.run(2).await.unwrap();
    db.save(original.world()).await.unwrap();
    for replace in [false, true] {
        let mut app = App::new();
        let mut registry = tools(&count);
        let read = registry.unregister("read").unwrap();
        registry.register(FnTool::new("unknown", "", |_, _| {
            panic!("absent when planned")
        }));
        app.insert_resource(registry)
            .insert_resource(LlmService::from_provider(MockProvider::text("done")));
        let id = db.restore(app.world_mut()).await.unwrap()["worker"];
        // 另存到独立槽位，避免副作用标记修改下一次恢复的原始现场。
        SqliteCheckpoint::open(":memory:", "run")
            .unwrap()
            .save(app.world())
            .await
            .unwrap();
        app.add(ReactPlugin::default()).await.unwrap();
        app.world_mut()
            .resource_mut::<ToolRegistry>()
            .unwrap()
            .register_arc(read);
        app.run(1).await.unwrap();
        if replace {
            app.world_mut()
                .resource_mut::<ToolRegistry>()
                .unwrap()
                .register(FnTool::new("read", "", |_, _| {
                    panic!("replaced after binding")
                }));
            app.run(1).await.unwrap();
        }
        assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
        app.run(4).await.unwrap();
        let worker = app.world().get::<ReactAgent>(id).unwrap();
        assert_eq!(worker.answer(), Some("done"));
        assert_eq!(worker.spend().denied, if replace { 2 } else { 1 });
        assert_eq!(count.swap(0, SeqCst), if replace { 1 } else { 2 });
    }
}

#[tokio::test]
async fn restored_graph_stays_busy_until_delayed_driver_collects_worker_result() {
    let db = SqliteCheckpoint::open(":memory:", "delayed-graph").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("first", "a", "start"))
        .unwrap()
        .add(GraphTask::new("next", "b", "continue").after("first"))
        .unwrap();
    for name in ["a", "b"] {
        app.world_mut().spawn_with((ReactAgent::new(name, ""),));
    }
    app.insert_resource(graph)
        .insert_resource(LlmService::from_provider(MockProvider::text(
            "first answer",
        )))
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    app.add(ReactPlugin::default()).await.unwrap();
    app.add_system(SystemSpec::new("checkpoint", db.clone()));
    assert_eq!(
        app.run(1).await.unwrap(),
        StopReason::FrameBudget { frames: 1 }
    );

    let mut restored = App::new();
    db.restore(restored.world_mut()).await.unwrap();
    assert!(restored.busy());
    restored
        .insert_resource(LlmService::from_provider(MockProvider::text(
            "second answer",
        )))
        .add_system(SystemSpec::new("task_graph", GraphDriver).every_frames(2));
    restored.add(ReactPlugin::default()).await.unwrap();
    assert_eq!(restored.run(6).await.unwrap(), StopReason::Settled);
    assert_eq!(
        restored
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("next"),
        Some(&TaskState::Finished("second answer".into()))
    );
    assert!(!restored.busy());
}

#[tokio::test]
async fn restored_approval_only_blocks_its_dependencies_and_occupied_child_slot() {
    let db = SqliteCheckpoint::open(":memory:", "parked").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph
        .add(GraphTask::child("a", "lead", "write"))
        .unwrap()
        .add(GraphTask::child("b", "lead", "wait for slot"))
        .unwrap()
        .add(GraphTask::new("c", "lead", "wait for approval").after("a"))
        .unwrap();
    app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
    app.insert_resource(graph)
        .insert_resource(tools(&Arc::new(AtomicUsize::new(0))))
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "write",
            json!({}),
            "ok",
        )))
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    app.add(ReactPlugin::default()).await.unwrap();
    // 首帧刚完成分派，原有的图工作标记还未清除。
    app.run(1).await.unwrap();
    assert!(app.busy());
    for ready in [false, true] {
        if ready {
            app.world_mut()
                .resource_mut::<TaskGraph>()
                .unwrap()
                .add(GraphTask::new("independent", "lead", "ready"))
                .unwrap();
        }
        db.save(app.world()).await.unwrap();
        let mut restored = App::new();
        db.restore(restored.world_mut()).await.unwrap();
        assert_eq!(restored.busy(), ready);
    }
}

#[tokio::test]
async fn protected_payload_survives_reopen_and_rejects_wrong_key_and_slot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("protected.db");
    let open = |slot: &str, key: u8| {
        SqliteCheckpoint::open(&path, slot)
            .unwrap()
            .encrypted([key; 32])
            .unwrap()
    };
    let db = open("one", 1);
    let mut w = World::new();
    w.spawn_with((ReactAgent::new("reader", "secret instruction").ask("private message"),));
    db.save(&w).await.unwrap();
    let raw = rusqlite::Connection::open(&path).unwrap();
    let bytes = || {
        raw.query_row(
            "SELECT payload FROM xihe_checkpoints WHERE slot='one'",
            [],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .unwrap()
    };
    let before = bytes();
    assert!(!String::from_utf8_lossy(&before).contains("private message"));
    db.save(&w).await.unwrap();
    assert_ne!(before, bytes());
    let mut restored = World::new();
    assert!(open("one", 2).restore(&mut restored).await.is_err());
    assert!(open("one", 2).save(&w).await.is_err());
    assert!(
        SqliteCheckpoint::open(&path, "one")
            .unwrap()
            .save(&w)
            .await
            .is_err()
    );
    raw.execute("INSERT INTO xihe_checkpoints SELECT 'two',version,payload FROM xihe_checkpoints WHERE slot='one'",[]).unwrap();
    assert!(open("two", 1).restore(&mut restored).await.is_err());
    assert!(
        open("one", 1)
            .restore(&mut restored)
            .await
            .unwrap()
            .contains_key("reader")
    );
    let mut tampered = bytes();
    *tampered.last_mut().unwrap() ^= 1;
    raw.execute("UPDATE xihe_checkpoints SET payload=?1", [tampered])
        .unwrap();
    assert!(open("one", 1).restore(&mut World::new()).await.is_err());
}
