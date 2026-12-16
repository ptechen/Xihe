//! 任务图、路由和向量检索的端到端行为。
use async_trait::async_trait;
use std::sync::Arc;
use xihe::{
    agent_llm::LlmError,
    agent_memory::{
        Embedder, Embedding, MemoryQuery, MemoryRecord, MemoryResult, MemoryStore, SearchOptions,
    },
    *,
};

#[tokio::test]
async fn fork_join_recycles_children_and_preserves_dependency_order() {
    for first in [true, false] {
        let model = MockProvider::with_script([
            Reply::text("right"),
            Reply::text("left"),
            Reply::text("joined"),
        ]);
        let mut app = App::new();
        let parent = app
            .world_mut()
            .spawn_with((ReactAgent::new("lead", "instructions").with_model("chosen"),));
        let mut graph = TaskGraph::new(1);
        graph
            .add(
                GraphTask::new("join", "lead", "combine")
                    .after("a")
                    .after("b"),
            )
            .unwrap()
            .add(GraphTask::child("a", "lead", "left prompt"))
            .unwrap()
            .add(GraphTask::child("b", "lead", "right prompt").priority(1))
            .unwrap();
        app.insert_resource(graph)
            .insert_resource(LlmService::from_provider(model.clone()));
        if first {
            app.add_system(SystemSpec::new("task_graph", GraphDriver));
        }
        app.add(ReactPlugin::new(3)).await.unwrap();
        if !first {
            app.add_system(SystemSpec::new("task_graph", GraphDriver));
        }
        assert_eq!(app.run(10).await.unwrap(), StopReason::Settled);
        assert_eq!(
            app.world().resource::<TaskGraph>().unwrap().state("join"),
            Some(&TaskState::Finished("joined".into()))
        );
        assert_eq!(app.world().query::<&ReactAgent>().count(), 1);
        assert_eq!(app.world().get::<ReactAgent>(parent).unwrap().turns(), 1);
        let requests = model.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|r| r.model == "chosen"));
        assert_eq!(requests[0].messages.last().unwrap().content, "right prompt");
        assert_eq!(
            requests[2].messages.last().unwrap().content,
            "combine\n[a] left\n[b] right"
        );
    }
}

#[tokio::test]
async fn invalid_graphs_cannot_partially_dispatch() {
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("one", "a", "q").after("two"))
        .unwrap();
    assert!(graph.validate().is_err());
    graph
        .add(GraphTask::new("two", "a", "q").after("one"))
        .unwrap();
    assert!(graph.validate().is_err());
    assert!(graph.add(GraphTask::new("one", "a", "q")).is_err());
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("one", "a", "ok"))
        .unwrap()
        .add(GraphTask::new("two", "missing", "q"))
        .unwrap();
    let mut app = App::new();
    let id = app.world_mut().spawn_with((ReactAgent::new("a", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    assert!(app.run(1).await.is_err());
    assert_eq!(
        app.world().get::<ReactAgent>(id).unwrap().status(),
        AgentStatus::Idle
    );
}

#[tokio::test]
async fn failed_nodes_retry_then_fall_back_or_block_descendants() {
    for fallback in [false, true] {
        let mut app = App::new();
        let model = MockProvider::with_script([
            Reply::fail(LlmError::config("offline")),
            Reply::fail(LlmError::config("offline")),
        ]);
        app.world_mut().spawn_with((
            ReactAgent::new("a", "").with_service(LlmService::from_provider(model.clone())),
        ));
        let backup = MockProvider::echo("ok");
        app.world_mut().spawn_with((
            ReactAgent::new("b", "").with_service(LlmService::from_provider(backup.clone())),
        ));
        let mut graph = TaskGraph::default();
        let root = GraphTask::new("start", "a", "q").retries(1);
        graph
            .add(if fallback { root.fallback("b") } else { root })
            .unwrap()
            .add(GraphTask::new("end", "b", "result").after("start"))
            .unwrap();
        app.insert_resource(graph)
            .add_system(SystemSpec::new("task_graph", GraphDriver));
        app.add(ReactPlugin::default()).await.unwrap();
        assert_eq!(app.run(10).await.unwrap(), StopReason::Settled);
        assert_eq!(model.call_count(), 2);
        let graph = app.world().resource::<TaskGraph>().unwrap();
        if fallback {
            assert_eq!(graph.state("end"), Some(&TaskState::Finished("ok".into())));
            assert_eq!(backup.call_count(), 2);
        } else {
            assert!(matches!(graph.state("end"), Some(TaskState::Failed(_))));
            assert_eq!(backup.call_count(), 0);
        }
    }
}

#[tokio::test]
async fn missing_children_retry_then_fall_back_before_releasing_dependents() {
    let mut app = App::new();
    let mut graph = TaskGraph::new(1);
    graph
        .add(
            GraphTask::child("job", "lead", "q")
                .retries(1)
                .fallback("backup"),
        )
        .unwrap()
        .add(GraphTask::new("join", "lead", "report").after("job"))
        .unwrap();
    let model = MockProvider::with_script([Reply::text("recovered"), Reply::text("done")]);
    app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
    app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
    app.insert_resource(graph)
        .insert_resource(LlmService::from_provider(model.clone()))
        .add_system(SystemSpec::new("task_graph", GraphDriver));
    // 在初次分派和重试后，分别模拟其他系统移除正在工作的子智能体。
    for _ in 0..2 {
        app.run(1).await.unwrap();
        let graph = app.world().resource::<TaskGraph>().unwrap();
        assert_eq!(graph.state("job"), Some(&TaskState::Running));
        assert_eq!(graph.state("join"), Some(&TaskState::Waiting));
        let (child, _) = app
            .world()
            .query::<(Entity, &ReactAgent)>()
            .find(|(_, a)| a.name() == "child/job")
            .unwrap();
        app.world_mut().despawn(child);
    }
    app.add(ReactPlugin::default()).await.unwrap();
    assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
    let graph = app.world().resource::<TaskGraph>().unwrap();
    assert_eq!(
        graph.state("job"),
        Some(&TaskState::Finished("recovered".into()))
    );
    assert_eq!(
        graph.state("join"),
        Some(&TaskState::Finished("done".into()))
    );
    let requests = model.requests();
    assert_eq!(requests[0].correlation.as_ref().unwrap().agent, "backup");
    assert_eq!(
        requests[1].messages.last().unwrap().content,
        "report\n[job] recovered"
    );
}

struct Topics;

#[async_trait]
impl Embedder for Topics {
    fn dimensions(&self) -> usize {
        2
    }
    fn id(&self) -> &str {
        "topics"
    }
    async fn embed(&self, text: &str) -> MemoryResult<Embedding> {
        Ok(Embedding::new(match text {
            "accounting" | "报销" => vec![2., 0.],
            "weather" | "雨伞" => vec![0., 1.],
            "" => vec![0., 0.],
            _ => vec![1., 1.],
        }))
    }
}

#[tokio::test]
async fn semantic_routing_honors_threshold_and_rejects_zero_vectors() {
    let mut world = World::new();
    let mut roster = Roster::new();
    roster.spawn(&mut world, "accounting", ReactAgent::new("finance", ""));
    roster.spawn(&mut world, "weather", ReactAgent::new("forecast", ""));
    let router = SemanticRouter::new(&roster, Arc::new(Topics), 0.9)
        .await
        .unwrap();
    assert_eq!(router.route("雨伞").await.unwrap(), Some(("forecast", 1.)));
    assert!(router.task("ticket", "报销").await.unwrap().is_some());
    assert!(router.route("other").await.unwrap().is_none());
    assert!(router.route("").await.is_err());
}

#[tokio::test]
async fn top_k_ties_are_stable_and_only_selected_records_are_reinforced() {
    let store = InMemoryStore::bare(2);
    let v = Embedding::new(vec![1., 0.]);
    for id in (1..101).rev() {
        store
            .insert(MemoryRecord::new(MemoryKind::Fact, "same", v.clone()).with_id(id))
            .await
            .unwrap();
    }
    let query = MemoryQuery::vector(v).with_top_k(3);
    let plain = store
        .clone()
        .with_options(SearchOptions::pure_relevance().without_reinforcement());
    let hits = plain.search(&query).await.unwrap();
    assert_eq!(
        hits.iter().map(|r| r.record.id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(store.snapshot().await.iter().all(|r| r.access_count == 0));
    store.search(&query).await.unwrap();
    assert_eq!(
        store
            .snapshot()
            .await
            .iter()
            .map(|r| r.access_count)
            .sum::<u32>(),
        3
    );
}

#[tokio::test]
async fn retried_children_do_not_reuse_a_previous_tool_result_or_response() {
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use xihe::agent_llm::ToolCall;
    for different_reply in [false, true] {
        let seen = Arc::new(AtomicUsize::new(0));
        let invoked = seen.clone();
        let mut registry = ToolRegistry::new();
        registry.register(FnTool::new("sample", "", move |ctx, _| {
            assert_eq!(ctx.session.as_deref(), Some("child/lookup"));
            ToolOutcome::text(format!("result-{}", invoked.fetch_add(1, Ordering::SeqCst)))
        }));
        let calls = Reply::tools(vec![ToolCall::new("same", "sample", json!({}))]);
        let provider = MockProvider::with_script([
            calls.clone(),
            Reply::fail(LlmError::config("first attempt failed")),
            if different_reply {
                Reply::text("new answer")
            } else {
                calls
            },
            Reply::text("new answer"),
        ]);
        let mut graph = TaskGraph::new(1);
        graph
            .add(GraphTask::child("lookup", "parent", "get sample").retries(1))
            .unwrap();
        let mut app = App::new();
        app.world_mut().spawn_with((ReactAgent::new("parent", ""),));
        app.insert_resource(graph)
            .insert_resource(registry)
            .insert_resource(Journal::new())
            .insert_resource(LlmService::from_provider(provider.clone()))
            .add_system(SystemSpec::new("task_graph", GraphDriver));
        app.add(ReactPlugin::new(4)).await.unwrap();
        assert_eq!(app.run(6).await.unwrap(), StopReason::Settled);
        assert_eq!(
            app.world().resource::<TaskGraph>().unwrap().state("lookup"),
            Some(&TaskState::Finished("new answer".into()))
        );
        let requests = provider.requests();
        assert_ne!(requests[0].correlation, requests[2].correlation);
        assert_eq!(
            seen.load(Ordering::SeqCst),
            if different_reply { 1 } else { 2 }
        );
        if !different_reply {
            assert_eq!(requests[3].messages.last().unwrap().content, "result-1");
        }
    }
}

#[tokio::test]
async fn a_replacement_child_is_neither_collected_nor_recycled() {
    for fallback in [false, true] {
        let mut app = App::new();
        let mut graph = TaskGraph::new(1);
        let task = GraphTask::child("job", "lead", "q").retries(1);
        graph
            .add(if fallback {
                task.fallback("backup")
            } else {
                task
            })
            .unwrap();
        app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
        let backup = app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
        app.insert_resource(graph)
            .add_system(SystemSpec::new("task_graph", GraphDriver));
        app.run(1).await.unwrap();
        let old = app
            .world()
            .query::<(Entity, &ReactAgent)>()
            .find(|(_, a)| a.name() == "child/job")
            .unwrap()
            .0;
        assert!(app.world_mut().despawn(old));
        let mut other = ReactAgent::new("child/job", "");
        other.finish("unrelated answer");
        let new = app.world_mut().spawn_with((other,));
        assert_eq!(new.index(), old.index());
        assert_ne!(new, old);
        app.run(1).await.unwrap();
        assert_eq!(
            app.world().get::<ReactAgent>(new).unwrap().answer(),
            Some("unrelated answer")
        );
        let state = app
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("job")
            .unwrap();
        if fallback {
            assert_eq!(state, &TaskState::Running);
            assert!(
                app.world()
                    .get::<ReactAgent>(backup)
                    .unwrap()
                    .awaits_model()
            );
        } else {
            assert!(matches!(state, TaskState::Failed(_)));
        }
    }
}

#[tokio::test]
async fn a_reused_agent_on_the_same_entity_no_longer_belongs_to_the_graph() {
    for replace in [false, true] {
        let mut graph = TaskGraph::new(1);
        graph
            .add(GraphTask::child("job", "lead", "original").retries(2))
            .unwrap();
        let mut app = App::new();
        app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
        app.insert_resource(graph)
            .add_system(SystemSpec::new("graph", GraphDriver));
        app.run(1).await.unwrap();
        let child = app
            .world()
            .query::<(Entity, &ReactAgent)>()
            .find(|(_, a)| a.name() == "child/job")
            .unwrap()
            .0;
        if replace {
            app.world_mut()
                .insert(child, ReactAgent::new("child/job", "").ask("unrelated"));
        } else {
            let worker = app.world_mut().get_mut::<ReactAgent>(child).unwrap();
            worker.finish("original answer");
            worker.push_question("unrelated");
        }
        app.world_mut()
            .get_mut::<ReactAgent>(child)
            .unwrap()
            .finish("other answer");
        app.run(1).await.unwrap();
        assert_eq!(
            app.world().get::<ReactAgent>(child).unwrap().answer(),
            Some("other answer")
        );
        assert!(matches!(
            app.world().resource::<TaskGraph>().unwrap().state("job"),
            Some(TaskState::Failed(_))
        ));
    }
}

#[tokio::test]
async fn losing_a_resident_or_parent_only_affects_nodes_that_still_need_it() {
    let mut graph = TaskGraph::new(1);
    graph
        .add(
            GraphTask::new("lost", "primary", "q")
                .retries(2)
                .fallback("backup"),
        )
        .unwrap()
        .add(GraphTask::child("child", "parent", "q"))
        .unwrap()
        .add(GraphTask::new("independent", "other", "q"))
        .unwrap()
        .add(GraphTask::new("later", "primary", "q").after("independent"))
        .unwrap();
    let mut app = App::new();
    let mut spawn = |name| app.world_mut().spawn_with((ReactAgent::new(name, ""),));
    let primary = spawn("primary");
    let parent = spawn("parent");
    let other = spawn("other");
    let backup = spawn("backup");
    app.insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.run(1).await.unwrap();
    let child = app
        .world()
        .query::<(Entity, &ReactAgent)>()
        .find(|(_, a)| a.name() == "child/child")
        .unwrap()
        .0;
    app.world_mut().despawn(primary);
    app.world_mut().despawn(parent);
    app.world_mut()
        .get_mut::<ReactAgent>(child)
        .unwrap()
        .finish("child answer");
    app.world_mut()
        .get_mut::<ReactAgent>(other)
        .unwrap()
        .finish("independent answer");
    app.run(1).await.unwrap();
    assert!(!app.world().is_alive(child));
    assert!(
        app.world()
            .get::<ReactAgent>(backup)
            .unwrap()
            .awaits_model()
    );
    app.world_mut()
        .get_mut::<ReactAgent>(backup)
        .unwrap()
        .finish("recovered");
    app.run(1).await.unwrap();
    let graph = app.world().resource::<TaskGraph>().unwrap();
    assert_eq!(
        graph.state("lost"),
        Some(&TaskState::Finished("recovered".into()))
    );
    assert_eq!(
        graph.state("child"),
        Some(&TaskState::Finished("child answer".into()))
    );
    assert_eq!(
        graph.state("independent"),
        Some(&TaskState::Finished("independent answer".into()))
    );
    assert!(matches!(graph.state("later"), Some(TaskState::Failed(_))));
}
