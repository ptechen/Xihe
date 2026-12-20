//! ReAct 调用者配额、超时和审批边界。
use async_trait::async_trait;
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};
use xihe_ecs_agent::{
    agent_llm::{
        GenerationRequest, GenerationResponse, LlmError, Provider, ToolCall, ToolDescriptor,
    },
    *,
};

#[derive(Default, Clone)]
struct Meter {
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
}

struct Active(Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

impl Meter {
    async fn sample(&self) {
        self.peak
            .fetch_max(self.active.fetch_add(1, SeqCst) + 1, SeqCst);
        let _active = Active(self.active.clone());
        sleep(Duration::from_millis(5)).await;
    }
}

#[async_trait]
impl Provider for Meter {
    fn id(&self) -> &str {
        "meter"
    }
    fn default_model(&self) -> &str {
        "test"
    }
    async fn generate(&self, request: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        self.sample().await;
        Ok(GenerationResponse::text(&request.model))
    }
}

#[async_trait]
impl Tool for Meter {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new("measure", "sample")
    }
    fn readonly(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
        self.sample().await;
        ToolOutcome::text("ok")
    }
}

async fn app_with(provider: impl Provider) -> App {
    let mut app = App::new();
    app.insert_resource(LlmService::from_provider(provider));
    app.add(ReactPlugin::new(4)).await.unwrap();
    app
}

#[tokio::test]
async fn callers_control_step_global_and_per_model_limits_independently() {
    for (steps, global, local, expected) in [(2, 6, 6, 2), (6, 3, 6, 3), (6, 6, 1, 1), (0, 0, 0, 1)]
    {
        let meter = Meter::default();
        let mut pool = ExecutionPool::new(steps, global, 2);
        pool.register("target", LlmService::from_provider(meter.clone()), local);
        let mut app = app_with(MockProvider::echo("wrong")).await;
        app.insert_resource(pool);
        for i in 0..10 {
            app.world_mut()
                .spawn_with((ReactAgent::new(i.to_string(), "")
                    .with_model("target")
                    .ask("hi"),));
        }
        assert_eq!(app.run(2).await.unwrap(), StopReason::Settled);
        assert_eq!(meter.peak.load(SeqCst), expected);
        assert_eq!(meter.active.load(SeqCst), 0);
        assert!(
            app.world()
                .query::<&ReactAgent>()
                .all(|a| a.answer() == Some("target"))
        );
    }
}

#[tokio::test]
async fn a_saturated_model_does_not_block_other_models_or_queued_timeouts() {
    let slow = MockProvider::echo("slow").with_latency(Duration::from_secs(60));
    let mut app = app_with(slow.clone()).await;
    let mut pool = ExecutionPool::new(2, 2, 1);
    pool.register("slow", LlmService::from_provider(slow.clone()), 1);
    pool.register(
        "idle",
        LlmService::from_provider(MockProvider::text("fast")),
        1,
    );
    app.insert_resource(pool);
    for i in 0..12 {
        let guard = Guardrails::new().with_time_limit(Duration::from_millis(150));
        app.world_mut()
            .spawn_with((ReactAgent::new(i.to_string(), "")
                .with_model("slow")
                .with_guardrails(guard)
                .ask("test"),));
    }
    let id = app.world_mut().spawn_with((ReactAgent::new("ready", "")
        .with_model("idle")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(80)))
        .ask("now"),));
    timeout(Duration::from_secs(2), app.run(4))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.world().get::<ReactAgent>(id).unwrap().answer(),
        Some("fast")
    );
    assert_eq!(
        app.world()
            .query::<&ReactAgent>()
            .filter(|a| a.error().is_some_and(|e| e.contains("time_ms")))
            .count(),
        12
    );
    app.insert_resource(LlmService::from_provider(MockProvider::text("reused")));
    let next = app
        .world_mut()
        .spawn_with((ReactAgent::new("new", "").ask("next"),));
    timeout(Duration::from_secs(1), app.run(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.world().get::<ReactAgent>(next).unwrap().answer(),
        Some("reused")
    );
}

#[tokio::test]
async fn readonly_batches_share_one_tool_limit() {
    let meter = Meter::default();
    let mut registry = ToolRegistry::new();
    registry.register(meter.clone());
    let mut app = app_with(MockProvider::echo("unused")).await;
    app.insert_resource(ExecutionPool::new(16, 8, 3))
        .insert_resource(registry);
    for i in 0..4 {
        let calls = (0..6)
            .map(|id| ToolCall::new(id.to_string(), "measure", json!({})))
            .collect();
        let llm = LlmService::from_provider(MockProvider::with_script([
            Reply::tools(calls),
            Reply::text("ok"),
        ]));
        app.world_mut()
            .spawn_with((ReactAgent::new(i.to_string(), "")
                .with_service(llm)
                .ask("go"),));
    }
    app.run(2).await.unwrap();
    assert_eq!(meter.peak.load(SeqCst), 3);
    assert!(
        app.world()
            .query::<&ReactAgent>()
            .all(|a| a.spend().tool_calls == 6 && a.answer() == Some("ok"))
    );
}

#[tokio::test]
async fn hidden_malformed_and_wrong_type_calls_never_reach_a_tool() {
    let mut registry = ToolRegistry::new();
    let count = Arc::new(AtomicUsize::new(0));
    for name in ["hidden", "read", "empty"] {
        let seen = count.clone();
        let tool = FnTool::new(name, "", move |_, _| {
            seen.fetch_add(1, SeqCst);
            ToolOutcome::text("ok")
        })
        .with_readonly();
        registry.register(if name == "read" {
            tool.with_required_string("key", "key")
        } else {
            tool
        });
    }
    let mut app = app_with(MockProvider::with_script([
        Reply::tools(vec![
            ToolCall::new("a", "hidden", json!({})),
            ToolCall::new("b", "read", json!({"key":3})),
            ToolCall::new("c", "read", json!({})),
            ToolCall::from_json_text("d", "empty", "{").0,
            ToolCall::new("e", "read", json!({"key":"ok"})),
        ]),
        Reply::text("done"),
    ]))
    .await;
    app.insert_resource(registry);
    let id = app.world_mut().spawn_with((ReactAgent::new("reader", "")
        .with_guardrails(Guardrails::new().allow_tools(["read", "empty"]))
        .ask("go"),));
    app.run(4).await.unwrap();
    let spend = app.world().get::<ReactAgent>(id).unwrap().spend();
    assert_eq!(
        (count.load(SeqCst), spend.denied, spend.tool_calls),
        (1, 4, 1)
    );
}

#[tokio::test]
async fn resumed_calls_recheck_permissions_and_share_the_remaining_budget() {
    for revoked in [false, true] {
        let count = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        for name in ["write", "next"] {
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
        let mut app = app_with(MockProvider::with_script([
            Reply::tools(vec![
                ToolCall::new("a", "write", json!({})),
                ToolCall::new("b", "next", json!({})),
            ]),
            Reply::text("done"),
        ]))
        .await;
        app.insert_resource(registry);
        let id = app.world_mut().spawn_with((ReactAgent::new("runner", "")
            .with_guardrails(Guardrails::new().with_tool_calls(1))
            .ask("go"),));
        app.run(4).await.unwrap();
        let agent = app.world_mut().get_mut::<ReactAgent>(id).unwrap();
        assert!(agent.approve());
        if revoked {
            *agent = agent
                .clone()
                .with_guardrails(Guardrails::new().allowing(vec![]));
        }
        app.run(4).await.unwrap();
        let spend = app.world().get::<ReactAgent>(id).unwrap().spend();
        let expected = usize::from(!revoked);
        assert_eq!(
            (count.load(SeqCst), spend.tool_calls, spend.denied),
            (expected, expected, 2 - expected)
        );
    }
}

#[tokio::test]
async fn a_full_stream_channel_is_bounded_by_the_task_deadline() {
    let mut app = App::new();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    app.insert_resource(LlmService::from_provider(MockProvider::text(
        "one two three four five six seven",
    )));
    app.add_system(SystemSpec::new(
        "react",
        React::new().with_bounded_stream(tx),
    ));
    let id = app.world_mut().spawn_with((ReactAgent::new("stream", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(60)))
        .ask("start"),));
    timeout(Duration::from_secs(2), app.run(1))
        .await
        .unwrap()
        .unwrap();
    assert!(rx.try_recv().is_ok());
    assert!(
        app.world()
            .get::<ReactAgent>(id)
            .unwrap()
            .error()
            .unwrap()
            .contains("time_ms")
    );
}

#[tokio::test]
async fn stream_timeout_counts_usage_before_waiting_for_the_receiver() {
    use xihe_ecs_agent::agent_llm::TokenUsage;

    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let response = GenerationResponse::text("done").with_usage(TokenUsage::new(21, 4));
    let provider = MockProvider::with_script([Reply::Response(response)]);
    let mut app = App::new();
    app.insert_resource(LlmService::from_provider(provider))
        .insert_resource(Observer::new())
        .insert_resource(Journal::new())
        .add_system(SystemSpec::new(
            "react",
            React::new().with_bounded_stream(tx),
        ));
    let id = app.world_mut().spawn_with((ReactAgent::new("worker", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(100)))
        .ask("start"),));

    timeout(Duration::from_secs(2), app.run(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().text, "done");
    let agent = app.world().get::<ReactAgent>(id).unwrap();
    assert!(agent.error().unwrap().contains("time_ms"));
    assert_eq!(agent.answer(), None);
    assert_eq!(agent.conversation().turns().len(), 1);
    assert!(app.world().resource::<Journal>().unwrap().is_empty());
    let spend = agent.spend();
    assert_eq!(
        (spend.turns, spend.input_tokens, spend.output_tokens),
        (1, 21, 4)
    );
    let metrics = app.world().resource::<Observer>().unwrap().snapshot();
    assert_eq!(
        (
            metrics.model_calls,
            metrics.input_tokens,
            metrics.output_tokens
        ),
        (1, 21, 4)
    );
}

#[tokio::test]
async fn stream_usage_is_billed_once_even_if_the_provider_fails_after_reporting_it() {
    use xihe_ecs_agent::agent_llm::{StreamBox, StreamChunk, TokenUsage};
    struct Reporter(bool);
    #[async_trait]
    impl Provider for Reporter {
        fn id(&self) -> &str {
            "reporter"
        }
        fn default_model(&self) -> &str {
            "sample"
        }
        async fn generate(&self, _: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
            unreachable!("stream only")
        }
        async fn stream(&self, _: &GenerationRequest) -> Result<StreamBox, LlmError> {
            let mut chunks = vec![Ok(StreamChunk {
                usage: Some(TokenUsage::new(13, 2)),
                ..StreamChunk::text("done")
            })];
            if self.0 {
                chunks.push(Err(LlmError::config("stream failed")));
            }
            Ok(Box::pin(futures::stream::iter(chunks)))
        }
    }
    for failed in [false, true] {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let mut app = App::new();
        app.insert_resource(LlmService::from_provider(Reporter(failed)))
            .insert_resource(Observer::new())
            .add_system(SystemSpec::new(
                "react",
                React::new().with_bounded_stream(tx),
            ));
        let id = app
            .world_mut()
            .spawn_with((ReactAgent::new("worker", "").ask("start"),));
        app.run(1).await.unwrap();
        let agent = app.world().get::<ReactAgent>(id).unwrap();
        assert_eq!(agent.answer(), (!failed).then_some("done"));
        assert_eq!((agent.turns(), agent.spend().total_tokens()), (1, 15));
        let metrics = app.world().resource::<Observer>().unwrap().snapshot();
        assert_eq!(
            (metrics.model_calls, metrics.model_failures),
            (1, u64::from(failed))
        );
        assert_eq!((metrics.input_tokens, metrics.output_tokens), (13, 2));
    }
}

#[tokio::test]
async fn cancelling_the_driver_keeps_the_world_and_releases_model_permits() {
    let mut app = app_with(MockProvider::echo("slow").with_latency(Duration::from_secs(60))).await;
    app.insert_resource(ExecutionPool::new(1, 1, 1));
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("job", "").ask("start"),));
    assert!(
        timeout(Duration::from_millis(30), app.run(2))
            .await
            .is_err()
    );
    app.recover_world().await;
    assert_eq!(app.world().get::<ReactAgent>(id).unwrap().name(), "job");
    app.insert_resource(LlmService::from_provider(MockProvider::text("done")));
    timeout(Duration::from_secs(1), app.run(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.world().get::<ReactAgent>(id).unwrap().answer(),
        Some("done")
    );
}

struct InterruptedWrite(Arc<AtomicUsize>);

#[async_trait]
impl Tool for InterruptedWrite {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new("write", "test")
    }
    async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
        self.0.fetch_add(1, SeqCst);
        std::future::pending().await
    }
}

#[tokio::test]
async fn a_cancelled_write_is_never_replayed_on_the_next_run() {
    let count = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(InterruptedWrite(count.clone()));
    let model = MockProvider::tool_then_answer("write", json!({}), "unexpected");
    let mut app = app_with(model.clone()).await;
    app.insert_resource(tools);
    let id = app
        .world_mut()
        .spawn_with((ReactAgent::new("writer", "").ask("go"),));
    assert!(
        timeout(Duration::from_millis(50), app.run(1))
            .await
            .is_err()
    );
    timeout(Duration::from_secs(1), app.run(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(model.call_count(), 1);
    assert_eq!(count.load(SeqCst), 1);
    assert!(
        app.world()
            .get::<ReactAgent>(id)
            .unwrap()
            .error()
            .unwrap()
            .contains("interrupted")
    );
}

#[tokio::test]
async fn tools_time_out_and_return_the_pool_slot() {
    let mut app = app_with(MockProvider::with_script([
        Reply::tool("write", json!({})),
        Reply::tool("measure", json!({})),
        Reply::text("ok"),
    ]))
    .await;
    let mut tools = ToolRegistry::new();
    let count = Arc::new(AtomicUsize::new(0));
    tools.register(InterruptedWrite(count.clone()));
    tools.register(Meter::default());
    app.insert_resource(tools)
        .insert_resource(ExecutionPool::new(1, 1, 1));
    let first = app.world_mut().spawn_with((ReactAgent::new("writer", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(50)))
        .ask("go"),));
    timeout(Duration::from_secs(1), app.run(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count.load(SeqCst), 1);
    assert!(
        app.world()
            .get::<ReactAgent>(first)
            .unwrap()
            .error()
            .unwrap()
            .contains("time_ms")
    );
    let second = app
        .world_mut()
        .spawn_with((ReactAgent::new("reader", "").ask("go"),));
    timeout(Duration::from_secs(1), app.run(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.world().get::<ReactAgent>(second).unwrap().answer(),
        Some("ok")
    );
}

#[tokio::test]
async fn recovery_can_wait_for_an_external_world_reader_after_cancellation() {
    let mut app = App::new();
    app.insert_resource(42u32);
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    app.add_system(SystemSpec::new(
        "reader",
        xihe_ecs_agent::ecs_schedule::system("reader", move |ctx| {
            let sender = tx.clone();
            async move {
                let guard = ctx.world.inner().clone().read_owned().await;
                assert!(sender.send(guard).await.is_ok());
                std::future::pending().await
            }
        }),
    ));
    let read = tokio::select! {
        result = app.run(1) => panic!("unexpected termination: {result:?}"),
        guard = rx.recv() => guard.unwrap(),
    };
    assert!(app.needs_recovery());
    assert_eq!(read.resource::<u32>(), Some(&42));
    drop(read);
    app.recover_world().await;
    assert!(!app.needs_recovery());
    assert_eq!(app.world().resource::<u32>(), Some(&42));
}

struct StalledApprover;

#[async_trait]
impl xihe_ecs_agent::agent::hitl::Approver for StalledApprover {
    async fn decide(
        &self,
        _: &xihe_ecs_agent::agent::hitl::ApprovalRequest,
    ) -> xihe_ecs_agent::agent::hitl::Decision {
        std::future::pending().await
    }
}

#[tokio::test]
async fn the_task_deadline_includes_async_approval() {
    let mut app = App::new();
    let mut tools = ToolRegistry::new();
    tools.register(
        FnTool::new("write", "", |_, _| ToolOutcome::text("unexpected")).requiring_approval(),
    );
    app.insert_resource(tools)
        .insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
            "write",
            json!({}),
            "unexpected",
        )));
    app.add_system(SystemSpec::new(
        "react",
        React::new().with_approver(StalledApprover),
    ));
    let agent = ReactAgent::new("approval", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(50)))
        .ask("q");
    let id = app.world_mut().spawn_with((agent,));
    timeout(Duration::from_secs(2), app.run(1))
        .await
        .unwrap()
        .unwrap();
    let agent = app.world().get::<ReactAgent>(id).unwrap();
    assert!(agent.error().unwrap().contains("time_ms"));
    assert_eq!(agent.spend().tool_calls, 0);
}

struct Rendezvous(tokio::sync::Barrier);

#[async_trait]
impl Provider for Rendezvous {
    fn id(&self) -> &str {
        "rendezvous"
    }
    fn default_model(&self) -> &str {
        "test"
    }
    async fn generate(&self, _: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        self.0.wait().await;
        Ok(GenerationResponse::text("ok"))
    }
}

#[tokio::test]
async fn a_caller_without_a_pool_can_start_more_than_32_requests() {
    let mut app = app_with(Rendezvous(tokio::sync::Barrier::new(64))).await;
    for id in 0..64 {
        app.world_mut()
            .spawn_with((ReactAgent::new(id.to_string(), "").ask("go"),));
    }
    assert_eq!(
        timeout(Duration::from_secs(2), app.run(1))
            .await
            .unwrap()
            .unwrap(),
        StopReason::Settled
    );
    assert_eq!(
        app.world()
            .query::<&ReactAgent>()
            .filter(|a| a.answer() == Some("ok"))
            .count(),
        64
    );
}

#[tokio::test]
async fn immediate_responses_cannot_stall_world_writeback() {
    for limited in [false, true] {
        let mut app = app_with(MockProvider::echo("ok")).await;
        if limited {
            app.insert_resource(ExecutionPool::new(128, 128, 4));
        }
        for i in 0..256 {
            app.world_mut()
                .spawn_with((ReactAgent::new(i.to_string(), "").ask("run"),));
        }
        assert_eq!(
            timeout(Duration::from_secs(2), app.run(1))
                .await
                .expect("writeback stalled")
                .unwrap(),
            StopReason::Settled
        );
        assert_eq!(
            app.world()
                .query::<&ReactAgent>()
                .filter(|a| a.answer() == Some("ok"))
                .count(),
            256
        );
    }
}

#[tokio::test]
async fn timed_out_tool_batch_never_replays_the_completed_write() {
    let writes = Arc::new(AtomicUsize::new(0));
    let seen = writes.clone();
    let stalled = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(FnTool::new("commit", "", move |_, _| {
        seen.fetch_add(1, SeqCst);
        ToolOutcome::text("committed")
    }));
    registry.register(InterruptedWrite(stalled.clone()));
    let model = MockProvider::with_script([Reply::tools(vec![
        ToolCall::new("first", "commit", json!({})),
        ToolCall::new("second", "write", json!({})),
    ])]);
    let journal = Journal::new();
    let agent = ReactAgent::new("worker", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(100)))
        .ask("go");
    let mut recording = app_with(model.clone()).await;
    recording
        .insert_resource(journal.clone())
        .insert_resource(registry.clone());
    let id = recording.world_mut().spawn_with((agent.clone(),));
    recording.run(1).await.unwrap();
    assert!(
        recording
            .world()
            .get::<ReactAgent>(id)
            .unwrap()
            .error()
            .unwrap()
            .contains("time_ms")
    );
    let worker = recording.world().get::<ReactAgent>(id).unwrap();
    assert_eq!((worker.turns(), worker.spend().tool_calls), (1, 1));
    assert!(worker.spend().input_tokens > 0);
    let metrics = recording.world().resource::<Observer>().unwrap().snapshot();
    assert_eq!((metrics.model_calls, metrics.tool_calls), (1, 1));
    assert_eq!(metrics.input_tokens, worker.spend().input_tokens);
    let messages = worker.conversation().turns();
    assert_eq!(messages[2].call_id.as_deref(), Some("first"));
    assert_eq!(messages[2].content, "committed");
    assert_eq!(messages[3].call_id.as_deref(), Some("second"));
    assert!(messages[3].content.contains("terminated"));
    assert_eq!(writes.load(SeqCst), 1);
    assert_eq!(stalled.load(SeqCst), 1);
    let req = &model.requests()[0];
    assert!(journal.lookup(req).is_some());
    assert!(journal.lookup_tools(req).is_none());
    let restored = Journal::from_bytes(&journal.to_bytes().unwrap()).unwrap();
    for shared in [false, true] {
        let mut replay = app_with(ReplayProvider::new(restored.clone())).await;
        if shared {
            replay.insert_resource(restored.clone());
        }
        replay.insert_resource(registry.clone());
        let id = replay
            .world_mut()
            .spawn_with((ReactAgent::new("worker", "").ask("go"),));
        timeout(Duration::from_secs(2), replay.run(1))
            .await
            .unwrap()
            .unwrap();
        let error = replay
            .world()
            .get::<ReactAgent>(id)
            .unwrap()
            .error()
            .unwrap();
        assert!(error.contains("incomplete tool round"), "{error}");
    }
    assert_eq!(writes.load(SeqCst), 1);
    assert_eq!(stalled.load(SeqCst), 1);
}

#[tokio::test]
async fn cancelled_graph_write_never_retries_or_falls_back_in_process() {
    for (retry, remove) in [(0, false), (2, false), (0, true), (2, true)] {
        let count = Arc::new(AtomicUsize::new(0));
        let mut tools = ToolRegistry::new();
        tools.register(InterruptedWrite(count.clone()));
        let model = MockProvider::tool_then_answer("write", json!({}), "unexpected retry");
        let mut graph = TaskGraph::new(1);
        graph
            .add(
                GraphTask::child("job", "lead", "go")
                    .retries(retry)
                    .fallback("backup"),
            )
            .unwrap();
        let mut app = App::new();
        app.world_mut().spawn_with((ReactAgent::new("lead", ""),));
        app.world_mut().spawn_with((ReactAgent::new("backup", ""),));
        app.insert_resource(graph)
            .insert_resource(Journal::new())
            .insert_resource(tools)
            .insert_resource(LlmService::from_provider(model.clone()))
            .add_system(SystemSpec::new("graph", GraphDriver));
        app.add(ReactPlugin::default()).await.unwrap();
        assert!(
            timeout(Duration::from_millis(50), app.run(2))
                .await
                .is_err()
        );
        assert_eq!(count.load(SeqCst), 1);
        if remove {
            let child = app
                .world()
                .query::<(Entity, &ReactAgent)>()
                .find(|(_, a)| a.name() == "child/job")
                .unwrap()
                .0;
            app.world_mut().despawn(child);
            #[cfg(feature = "persist")]
            {
                // 已删除的工作者不会出现在下一次全量快照中，分派仍须保留写入标记。
                let db = SqliteCheckpoint::open(":memory:", "lost").unwrap();
                db.save(app.world()).await.unwrap();
                let mut restored = App::new();
                db.restore(restored.world_mut()).await.unwrap();
                restored.add_system(SystemSpec::new("graph", GraphDriver));
                restored.run(1).await.unwrap();
                assert!(
                    matches!(restored.world().resource::<TaskGraph>().unwrap().state("job"),
                    Some(TaskState::Failed(reason)) if reason.contains("interrupted"))
                );
            }
        }
        timeout(Duration::from_secs(1), app.run(6))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(model.call_count(), 1);
        assert!(
            matches!(app.world().resource::<TaskGraph>().unwrap().state("job"),
            Some(TaskState::Failed(reason)) if reason.contains("interrupted"))
        );
        assert_eq!(app.world().query::<&ReactAgent>().count(), 2);
    }
}

#[tokio::test]
async fn an_approval_timeout_keeps_earlier_results_without_double_counting() {
    let mut registry = ToolRegistry::new();
    registry.register(FnTool::new("first", "", |_, _| {
        ToolOutcome::text("first result")
    }));
    registry.register(
        FnTool::new("approved", "", |_, _| ToolOutcome::text("approved result"))
            .requiring_approval(),
    );
    registry.register(InterruptedWrite(Arc::new(AtomicUsize::new(0))));
    let model = MockProvider::with_script([Reply::tools(vec![
        ToolCall::new("a", "first", json!({})),
        ToolCall::new("b", "approved", json!({})),
        ToolCall::new("c", "write", json!({})),
    ])]);
    let journal = Journal::new();
    let mut app = app_with(model.clone()).await;
    app.insert_resource(registry)
        .insert_resource(journal.clone());
    let id = app.world_mut().spawn_with((ReactAgent::new("worker", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(150)))
        .ask("go"),));
    app.run(1).await.unwrap();
    assert!(app.world_mut().get_mut::<ReactAgent>(id).unwrap().approve());
    app.run(1).await.unwrap();
    let worker = app.world().get::<ReactAgent>(id).unwrap();
    assert_eq!(worker.status(), AgentStatus::Failed);
    assert!(worker.awaiting().is_none());
    assert_eq!((worker.turns(), worker.spend().tool_calls), (1, 2));
    let metrics = app.world().resource::<Observer>().unwrap().snapshot();
    assert_eq!((metrics.model_calls, metrics.tool_calls), (1, 2));
    assert!(journal.lookup_tools(&model.requests()[0]).is_none());
    let turns = worker.conversation().turns();
    assert_eq!(turns.len(), 5);
    assert_eq!(turns[2].content, "first result");
    assert_eq!(turns[3].content, "approved result");
    assert!(turns[4].content.contains("terminated"));
}

#[tokio::test]
async fn parallel_timeout_counts_results_completed_out_of_order() {
    struct SlowRead;
    #[async_trait]
    impl Tool for SlowRead {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("slow", "")
        }
        fn readonly(&self) -> bool {
            true
        }
        async fn run(&self, _: &ToolContext, _: &ToolCall) -> ToolOutcome {
            std::future::pending().await
        }
    }
    let mut registry = ToolRegistry::new();
    registry.register(SlowRead);
    registry
        .register(FnTool::new("fast", "", |_, _| ToolOutcome::text("fast result")).with_readonly());
    let mut app = app_with(MockProvider::with_script([Reply::tools(vec![
        ToolCall::new("a", "slow", json!({})),
        ToolCall::new("b", "fast", json!({})),
    ])]))
    .await;
    app.insert_resource(registry);
    let id = app.world_mut().spawn_with((ReactAgent::new("worker", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(80)))
        .ask("go"),));
    app.run(1).await.unwrap();
    let worker = app.world().get::<ReactAgent>(id).unwrap();
    assert_eq!(worker.status(), AgentStatus::Failed);
    assert_eq!((worker.turns(), worker.spend().tool_calls), (1, 1));
    let turns = worker.conversation().turns();
    assert_eq!(turns[2].call_id.as_deref(), Some("a"));
    assert!(turns[2].content.contains("terminated"));
    assert_eq!(turns[3].call_id.as_deref(), Some("b"));
    assert_eq!(turns[3].content, "fast result");
}
