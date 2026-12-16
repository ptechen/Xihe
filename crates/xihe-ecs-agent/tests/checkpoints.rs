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
use xihe::{
    agent_llm::ToolCall,
    agent_memory::{Embedding, MemoryRecord, MemoryStore},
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
async fn restoring_an_interrupted_approved_write_closes_the_tool_round() {
    use xihe::agent_llm::ToolDescriptor;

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
        xihe::ecs_schedule::system("edit", move |ctx| async move {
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
    use xihe::agent_llm::LlmError;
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
    use xihe::agent_memory::{HashingEmbedder, SearchOptions};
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
    use xihe::agent_llm::ToolDescriptor;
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
        app.add(ReactPlugin::default()).await.unwrap();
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
    agent.finish("other answer");
    db.save(app.world()).await.unwrap();
    let mut restored = App::new();
    restored.world_mut().spawn_many(2);
    let id = db.restore(restored.world_mut()).await.unwrap()["child/job"];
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
    let ids = db.restore(restored.world_mut()).await.unwrap();
    restored.add_system(SystemSpec::new("graph", GraphDriver));
    restored.run(1).await.unwrap();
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
}
