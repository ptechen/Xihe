//! 任务图、路由和向量检索的端到端行为。
use async_trait::async_trait;
use std::sync::Arc;
use xihe_ecs_agent::{
    agent_llm::LlmError,
    agent_memory::{
        Embedder, Embedding, MemoryQuery, MemoryReader, MemoryRecord, MemoryResult, MemoryWriter,
        SearchOptions,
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
    assert_eq!(
        requests[0].correlation.as_ref().unwrap().agent,
        "graph/0/1/worker/3/job/backup"
    );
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
    use xihe_ecs_agent::agent_llm::ToolCall;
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

#[tokio::test]
async fn disappearing_primary_does_not_transfer_its_retry_budget_to_the_backup() {
    let mut app = App::new();
    let mut graph = TaskGraph::default();
    graph
        .add(
            GraphTask::new("job", "primary", "work")
                .retries(2)
                .fallback("backup"),
        )
        .unwrap();
    let primary = app
        .world_mut()
        .spawn_with((ReactAgent::new("primary", ""),));
    app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
    app.insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.run(1).await.unwrap();
    app.world_mut().despawn(primary);
    let model = MockProvider::with_script([
        Reply::fail(LlmError::config("backup failed")),
        Reply::text("unexpected retry"),
    ]);
    app.insert_resource(LlmService::from_provider(model.clone()));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(6).await.unwrap();
    assert_eq!(model.call_count(), 1);
    assert!(
        matches!(app.world().resource::<TaskGraph>().unwrap().state("job"),
        Some(TaskState::Failed(reason)) if reason.contains("backup failed"))
    );
}

#[tokio::test]
async fn a_committed_tool_batch_releases_the_graph_write_marker() {
    let mut app = App::new();
    let primary = app
        .world_mut()
        .spawn_with((ReactAgent::new("primary", ""),));
    app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("job", "primary", "go").fallback("backup"))
        .unwrap();
    let mut registry = ToolRegistry::new();
    registry.register(FnTool::new("write", "", |_, _| ToolOutcome::text("ok")));
    let model = MockProvider::tool_then_answer("write", serde_json::json!({}), "backup finished");
    app.insert_resource(registry)
        .insert_resource(LlmService::from_provider(model))
        .insert_resource(graph)
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.add(ReactPlugin::new(1)).await.unwrap();
    app.run(1).await.unwrap();
    assert_eq!(
        app.world()
            .get::<ReactAgent>(primary)
            .unwrap()
            .spend()
            .tool_calls,
        1
    );
    app.world_mut().despawn(primary);
    app.run(4).await.unwrap();
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("job"),
        Some(&TaskState::Finished("backup finished".into()))
    );
}

#[tokio::test]
async fn graph_approval_keys_separate_colons_in_node_and_call_ids() {
    use xihe_ecs_agent::agent_llm::ToolCall;
    let mut app = App::new();
    let mut graph = TaskGraph::new(2);
    let mut models = Vec::new();
    for (parent, node, call) in [("left", "a", "b:0:c"), ("right", "a:0:b", "c")] {
        let model = MockProvider::with_script([
            Reply::tools(vec![ToolCall::new(call, "write", serde_json::json!({}))]),
            Reply::text("ok"),
        ]);
        app.world_mut().spawn_with((
            ReactAgent::new(parent, "").with_service(LlmService::from_provider(model.clone())),
        ));
        graph.add(GraphTask::child(node, parent, "go")).unwrap();
        models.push((model, call));
    }
    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("write", "", |_, call| ToolOutcome::text(&call.id)).requiring_approval(),
    );
    let journal = Journal::new();
    app.insert_resource(graph)
        .insert_resource(registry)
        .insert_resource(journal.clone())
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(4).await.unwrap();
    let pending: Vec<_> = app
        .world()
        .query::<(Entity, &ReactAgent)>()
        .filter_map(|(id, agent)| agent.awaiting().map(|_| id))
        .collect();
    assert_eq!(pending.len(), 2);
    for id in pending {
        assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
    }
    app.run(4).await.unwrap();
    for (model, expected) in models {
        let (results, refused) = journal
            .lookup_tools(&model.requests()[0])
            .expect("own tool round");
        assert_eq!(refused, 0);
        assert_eq!(results[0].0.id, expected);
        assert_eq!(results[0].1.text, expected);
    }
}

#[tokio::test]
async fn resident_graph_nodes_keep_distinct_recordings_when_history_is_truncated() {
    let journal = Journal::new();
    for replay in [false, true] {
        let mut app = App::new();
        let model = MockProvider::with_script([
            Reply::text("same"),
            Reply::text("same"),
            Reply::text("last"),
        ]);
        let service = if replay {
            LlmService::from_provider(ReplayProvider::new(
                Journal::from_bytes(&journal.to_bytes().unwrap()).unwrap(),
            ))
        } else {
            app.insert_resource(journal.clone());
            LlmService::from_provider(model.clone())
        };
        let mut graph = TaskGraph::default();
        for id in ["a", "b", "c"] {
            graph.add(GraphTask::new(id, "worker", "repeat")).unwrap();
        }
        app.world_mut()
            .spawn_with((ReactAgent::new("worker", "")
                .with_window(ConversationWindow::new().with_max_turns(2)),));
        app.insert_resource(graph)
            .insert_resource(service)
            .add_system(SystemSpec::new("graph", GraphDriver));
        app.add(ReactPlugin::default()).await.unwrap();
        app.run(8).await.unwrap();
        let graph = app.world().resource::<TaskGraph>().unwrap();
        assert_eq!(graph.state("c"), Some(&TaskState::Finished("last".into())));
        if !replay {
            let requests = model.requests();
            assert_eq!(requests[1].messages, requests[2].messages);
            assert_ne!(requests[1].correlation, requests[2].correlation);
            assert_eq!(journal.len(), 3);
        }
    }
}

#[tokio::test]
async fn resident_retries_have_distinct_keys_and_later_questions_leave_the_graph() {
    let mut app = App::new();
    let model = MockProvider::with_script([
        Reply::fail(LlmError::config("retry")),
        Reply::text("done"),
        Reply::text("direct"),
    ]);
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("task/a", "worker", "go").retries(1))
        .unwrap();
    let id = app.world_mut().spawn_with((ReactAgent::new("worker", ""),));
    app.insert_resource(graph)
        .insert_resource(LlmService::from_provider(model.clone()))
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.add(ReactPlugin::default()).await.unwrap();
    app.run(6).await.unwrap();
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("task/a"),
        Some(&TaskState::Finished("done".into()))
    );
    app.world_mut()
        .get_mut::<ReactAgent>(id)
        .unwrap()
        .push_question("independent");
    app.run(2).await.unwrap();
    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert_ne!(requests[0].correlation, requests[1].correlation);
    assert_eq!(requests[2].correlation.as_ref().unwrap().agent, "worker");
}

#[tokio::test]
async fn identical_graph_runs_record_and_replay_independent_tool_results() {
    check_graph_tool_replay(true).await;
}

#[tokio::test]
async fn identical_resident_graph_runs_do_not_reuse_previous_tool_results() {
    check_graph_tool_replay(false).await;
}

async fn check_graph_tool_replay(child: bool) {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use xihe_ecs_agent::agent_llm::ToolCall;
    let calls = Arc::new(AtomicUsize::new(0));
    let journal = Journal::new();
    for replay in [false, true] {
        let mut app = App::new();
        let counter = calls.clone();
        let mut tools = ToolRegistry::new();
        tools.register(FnTool::new("sample", "", move |_, _| {
            ToolOutcome::text(format!("value-{}", counter.fetch_add(1, SeqCst)))
        }));
        let call = Reply::tools(vec![ToolCall::new("same", "sample", serde_json::json!({}))]);
        let provider = MockProvider::with_script([
            call.clone(),
            Reply::text("first"),
            call,
            Reply::text("second"),
        ]);
        let model = if replay {
            LlmService::from_provider(ReplayProvider::new(
                Journal::from_bytes(&journal.to_bytes().unwrap()).unwrap(),
            ))
        } else {
            app.insert_resource(journal.clone());
            LlmService::from_provider(provider.clone())
        };
        let lead = app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
        app.insert_resource(model)
            .insert_resource(tools)
            .add_system(SystemSpec::new("graph", GraphDriver));
        app.add(ReactPlugin::new(4)).await.unwrap();
        for answer in ["first", "second"] {
            let mut graph = TaskGraph::default();
            let task = if child {
                GraphTask::child("job", "lead", "same")
            } else {
                // 重置会话，让两个运行的请求除关联标识外完全相同。
                *app.world_mut()
                    .get_mut::<ReactAgent>(lead)
                    .unwrap()
                    .conversation_mut() = ConversationWindow::new();
                GraphTask::new("job", "lead", "same")
            };
            graph.add(task).unwrap();
            app.insert_resource(graph);
            app.run(5).await.unwrap();
            assert_eq!(
                app.world().resource::<TaskGraph>().unwrap().state("job"),
                Some(&TaskState::Finished(answer.into()))
            );
        }
        assert_eq!(calls.load(SeqCst), 2);
        if !replay {
            let req = provider.requests();
            assert_eq!(req[0].messages, req[2].messages);
            assert_ne!(req[0].correlation, req[2].correlation);
            assert_eq!(req[3].messages.last().unwrap().content, "value-1");
        }
    }
}

#[tokio::test]
async fn one_model_slot_follows_graph_priority_and_node_id_not_entity_creation_order() {
    let mut app = App::new();
    let model = MockProvider::text("done");
    app.insert_resource(ExecutionPool::new(1, 1, 1))
        .insert_resource(LlmService::from_provider(model.clone()));
    for name in ["low", "speaker", "last", "first", "high"] {
        let mut agent = ReactAgent::new(name, "");
        if name == "speaker" {
            agent.push_question("independent");
        }
        app.world_mut().spawn_with((agent,));
    }
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("low", "low", "low").priority(i32::MIN))
        .unwrap()
        .add(GraphTask::new("z", "last", "z"))
        .unwrap()
        .add(GraphTask::new("a", "first", "a"))
        .unwrap()
        .add(GraphTask::new("high", "high", "high").priority(i32::MAX))
        .unwrap();
    app.insert_resource(graph);
    app.add_system(SystemSpec::new("task_graph", GraphDriver));
    app.add(ReactPlugin::default()).await.unwrap();
    assert_eq!(app.run(4).await.unwrap(), StopReason::Settled);
    let calls = model.requests();
    let order: Vec<_> = calls
        .iter()
        .map(|r| r.messages.last().unwrap().content.as_str())
        .collect();
    assert_eq!(order, ["high", "independent", "a", "z", "low"]);
}

#[tokio::test]
async fn graph_priority_survives_consecutive_jobs_on_the_same_model() {
    for (active, local) in [(1, 1), (4, 1), (4, 4)] {
        let mut app = App::new();
        let model = MockProvider::text("done");
        let mut graph = TaskGraph::default();
        for (name, route, priority) in [
            ("low", "b", 1),
            ("middle", "a", 2),
            ("high", "a", 3),
            ("first", "a", 4),
        ] {
            app.world_mut()
                .spawn_with((ReactAgent::new(name, "").with_model(route),));
            graph
                .add(GraphTask::new(name, name, name).priority(priority))
                .unwrap();
        }
        let mut pool = ExecutionPool::new(active, 1, 1);
        for id in ["a", "b"] {
            pool.register(id, LlmService::from_provider(model.clone()), local);
        }
        app.insert_resource(graph)
            .insert_resource(pool)
            .add_system(SystemSpec::new("task_graph", GraphDriver));
        app.add(ReactPlugin::default()).await.unwrap();
        assert_eq!(app.run(4).await.unwrap(), StopReason::Settled);
        let calls = model.requests();
        let order: Vec<_> = calls
            .iter()
            .map(|r| r.messages.last().unwrap().content.as_str())
            .collect();
        assert_eq!(
            order,
            ["first", "high", "middle", "low"],
            "active={active}, local={local}"
        );
    }
}
