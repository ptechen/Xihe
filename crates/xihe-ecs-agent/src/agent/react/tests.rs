use super::*;
use crate::agent_llm::{MockProvider, Reply};
use crate::ecs_core::World;
use crate::ecs_schedule::{System, WorldHandle};
use serde_json::json;

use crate::agent::{
    AlwaysApprove, AlwaysReject, EchoTool, FnTool, LlmService, ResponseFormat, Tool, ToolRegistry,
};

fn world_with(provider: MockProvider, registry: ToolRegistry, agent: ReactAgent) -> SystemContext {
    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(LlmService::from_provider(provider));
    world.spawn_with((agent,));
    SystemContext::new(WorldHandle::new(world))
}

async fn only_agent(ctx: &SystemContext) -> ReactAgent {
    let world = ctx.world.read().await;
    let entity = world.single::<ReactAgent>().expect("one agent");
    world.get::<ReactAgent>(entity).expect("present").clone()
}

#[tokio::test]
async fn a_tool_round_then_an_answer() {
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    let ctx = world_with(
        MockProvider::tool_then_answer("echo", json!({"text": "hi"}), "echoed hi"),
        registry,
        ReactAgent::new("scribe", "be brief").ask("say hi"),
    );
    React::new().run(ctx.clone()).await.expect("the loop runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);
    assert_eq!(agent.answer(), Some("echoed hi"));
    assert_eq!(agent.turns(), 2);
    assert_eq!(agent.spend().tool_calls, 1);
    assert!(agent.conversation().render().contains("hi"));
}

#[tokio::test]
async fn a_tool_round_replays_the_assistant_tool_calls() {
    use crate::agent_llm::{LlmError, Provider, Role};
    use std::sync::Mutex;

    struct CapturingProvider {
        requests: Arc<Mutex<Vec<GenerationRequest>>>,
        calls: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for CapturingProvider {
        fn id(&self) -> &str {
            "capture"
        }
        fn default_model(&self) -> &str {
            "capture"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            self.requests.lock().unwrap().push(request.clone());
            let mut calls = self.calls.lock().unwrap();
            let response = if *calls == 0 {
                GenerationResponse::default().with_tool_calls(vec![ToolCall::new(
                    "call_1",
                    "echo",
                    json!({"text": "hi"}),
                )])
            } else {
                GenerationResponse::text("echoed hi")
            };
            *calls += 1;
            Ok(response)
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = CapturingProvider {
        requests: requests.clone(),
        calls: Mutex::new(0),
    };
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(LlmService::from_provider(provider));
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("say hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the loop runs");

    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2, "a tool round then an answer round");
    let second = &captured[1];
    let tool_msg = second
        .messages
        .iter()
        .find(|m| m.role == Role::Tool)
        .expect("a tool result is replayed");
    let call_id = tool_msg
        .tool_call_id
        .clone()
        .expect("the tool result names its call");
    let assistant = second
        .messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant)
        .expect("an assistant turn precedes the tool result");
    assert!(
        assistant.tool_calls.iter().any(|call| call.id == call_id),
        "the replayed assistant turn must carry the tool_calls its tool result answers: {assistant:?}"
    );
}

#[tokio::test]
async fn a_recorded_run_replays_identically() {
    use crate::agent_llm::{LlmError, Provider};
    use std::sync::Mutex;

    use crate::agent::replay::{Journal, ReplayProvider};

    // 一个每次调用回答都变的提供方。重新运行它不会复现第一次运行，
    // 因此一次相同的回放证明日志反馈了录制的响应，
    // 而非模型再次作答。
    struct VaryingProvider {
        calls: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for VaryingProvider {
        fn id(&self) -> &str {
            "varying"
        }
        fn default_model(&self) -> &str {
            "varying"
        }
        async fn generate(
            &self,
            _request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            let mut calls = self.calls.lock().unwrap();
            let n = *calls;
            *calls += 1;
            Ok(if n == 0 {
                GenerationResponse::default().with_tool_calls(vec![ToolCall::new(
                    "call_1",
                    "echo",
                    json!({"text": format!("v{n}")}),
                )])
            } else {
                GenerationResponse::text(format!("answer-{n}"))
            })
        }
    }

    let journal = Journal::new();
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);

    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(VaryingProvider {
        calls: Mutex::new(0),
    }));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("say hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the record run");
    let recorded = only_agent(&ctx).await;
    assert_eq!(recorded.status(), AgentStatus::Finished);
    assert!(journal.len() >= 2, "both model calls were journaled");

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(LlmService::from_provider(ReplayProvider::new(journal)));
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("say hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the replay run");
    let replayed = only_agent(&ctx).await;

    assert_eq!(replayed.status(), AgentStatus::Finished);
    assert_eq!(replayed.answer(), recorded.answer());
    assert_eq!(replayed.turns(), recorded.turns());
    assert_eq!(
        replayed.conversation().render(),
        recorded.conversation().render(),
        "replay must reproduce the transcript turn for turn"
    );
}

#[tokio::test]
async fn parallel_agents_with_identical_requests_replay_their_own_answers() {
    use crate::agent_llm::{LlmError, Provider};
    use std::sync::Mutex;

    use crate::agent::replay::{Journal, ReplayProvider};

    // 每次调用给出不同回答。两个指令相同、问题相同的智能体
    // 发出逐字节相同的请求，因此只有稳定的每智能体键
    // 才能把它们录制的回答分开。
    struct CountingProvider {
        calls: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for CountingProvider {
        fn id(&self) -> &str {
            "counting"
        }
        fn default_model(&self) -> &str {
            "counting"
        }
        async fn generate(
            &self,
            _request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            let mut calls = self.calls.lock().unwrap();
            let n = *calls;
            *calls += 1;
            Ok(GenerationResponse::text(format!("answer-{n}")))
        }
    }

    async fn answers(ctx: &SystemContext) -> (String, String) {
        let world = ctx.world.read().await;
        let mut alpha = None;
        let mut beta = None;
        for (_entity, agent) in world.query::<(Entity, &ReactAgent)>() {
            match agent.name() {
                "alpha" => alpha = Some(agent.answer().unwrap_or("").to_string()),
                "beta" => beta = Some(agent.answer().unwrap_or("").to_string()),
                _ => {}
            }
        }
        (alpha.expect("alpha answered"), beta.expect("beta answered"))
    }

    let journal = Journal::new();
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);

    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(CountingProvider {
        calls: Mutex::new(0),
    }));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("alpha", "be brief").ask("say hi"),));
    world.spawn_with((ReactAgent::new("beta", "be brief").ask("say hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the record run");
    let (recorded_alpha, recorded_beta) = answers(&ctx).await;
    assert_ne!(
        recorded_alpha, recorded_beta,
        "the provider must give the two agents different answers"
    );

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(LlmService::from_provider(ReplayProvider::new(journal)));
    world.spawn_with((ReactAgent::new("alpha", "be brief").ask("say hi"),));
    world.spawn_with((ReactAgent::new("beta", "be brief").ask("say hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the replay run");
    let (replayed_alpha, replayed_beta) = answers(&ctx).await;

    assert_eq!(
        replayed_alpha, recorded_alpha,
        "alpha must replay its own answer, not beta's"
    );
    assert_eq!(
        replayed_beta, recorded_beta,
        "beta must replay its own answer, not alpha's"
    );
}

#[tokio::test]
async fn replay_does_not_re_execute_tools() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::agent::replay::{Journal, ReplayProvider};

    let journal = Journal::new();
    let executions = Arc::new(AtomicUsize::new(0));

    let mut registry = ToolRegistry::new();
    let counter = executions.clone();
    registry.register(FnTool::new("deploy", "ship it", move |_ctx, _call| {
        counter.fetch_add(1, Ordering::SeqCst);
        ToolOutcome::ok(json!({"shipped": true}), "shipped to staging")
    }));

    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
        "deploy",
        json!({}),
        "staging is live",
    )));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the record run");
    let recorded = only_agent(&ctx).await;
    assert_eq!(recorded.answer(), Some("staging is live"));
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "the tool ran once while recording"
    );

    for world_journal in [Some(journal.clone()), None, Some(Journal::new())] {
        let mut world = World::new();
        world.insert_resource(registry.clone());
        if let Some(resource) = world_journal {
            world.insert_resource(resource);
        }
        world.insert_resource(LlmService::from_provider(ReplayProvider::new(
            journal.clone(),
        )));
        world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
        let ctx = SystemContext::new(WorldHandle::new(world));
        React::new().run(ctx.clone()).await.expect("the replay run");
        let replayed = only_agent(&ctx).await;

        assert_eq!(replayed.answer(), recorded.answer());
        assert_eq!(
            replayed.conversation().render(),
            recorded.conversation().render()
        );
        assert_eq!(
            executions.load(Ordering::SeqCst),
            1,
            "replay ran a real tool"
        );
    }
}

#[tokio::test]
async fn a_journal_survives_a_byte_round_trip_for_replay() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::agent::replay::{Journal, ReplayProvider};

    let executions = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = executions.clone();
    registry.register(FnTool::new("deploy", "ship it", move |_ctx, _call| {
        counter.fetch_add(1, Ordering::SeqCst);
        ToolOutcome::ok(json!({"shipped": true}), "shipped to staging")
    }));

    let journal = Journal::new();
    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
        "deploy",
        json!({}),
        "staging is live",
    )));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the record run");
    let recorded = only_agent(&ctx).await;
    assert_eq!(executions.load(Ordering::SeqCst), 1, "the tool ran once");

    // 持久化为字节，并仅从它们重建一个新日志：与录制日志
    // 不共享状态，正如第二个进程那样。
    let bytes = journal.to_bytes().expect("serialize the journal");
    drop(journal);
    let replay_journal = Journal::from_bytes(&bytes).expect("deserialize the journal");

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(replay_journal.clone());
    world.insert_resource(LlmService::from_provider(ReplayProvider::new(
        replay_journal,
    )));
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the replay run");
    let replayed = only_agent(&ctx).await;

    assert_eq!(replayed.answer(), recorded.answer());
    assert_eq!(
        replayed.conversation().render(),
        recorded.conversation().render()
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "replay from bytes must not re-run the tool"
    );
}

#[tokio::test]
async fn a_journal_saved_to_disk_replays_without_re_running_tools() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::agent::replay::{Journal, ReplayProvider};

    let executions = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = executions.clone();
    registry.register(FnTool::new("deploy", "ship it", move |_ctx, _call| {
        counter.fetch_add(1, Ordering::SeqCst);
        ToolOutcome::ok(json!({"shipped": true}), "shipped to staging")
    }));

    let journal = Journal::new();
    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
        "deploy",
        json!({}),
        "staging is live",
    )));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the record run");
    let recorded = only_agent(&ctx).await;
    assert_eq!(executions.load(Ordering::SeqCst), 1, "the tool ran once");

    // 持久化到一个真实文件，然后彻底丢弃录制日志。
    let path = std::env::temp_dir().join(format!("xihe-journal-{}.json", std::process::id()));
    journal.save(&path).expect("save to disk");
    drop(journal);

    // 从磁盘加载的新日志与录制者不共享任何东西。
    let replay_journal = Journal::load(&path).expect("load from disk");
    std::fs::remove_file(&path).ok();

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(replay_journal.clone());
    world.insert_resource(LlmService::from_provider(ReplayProvider::new(
        replay_journal,
    )));
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the replay run");
    let replayed = only_agent(&ctx).await;

    assert_eq!(replayed.answer(), recorded.answer());
    assert_eq!(
        replayed.conversation().render(),
        recorded.conversation().render()
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "replay from disk must not re-run the tool"
    );
}

#[tokio::test]
async fn a_human_approved_tool_replays_without_re_running_or_re_approving() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::agent::replay::{Journal, ReplayProvider};

    let executions = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = executions.clone();
    registry.register(
        FnTool::new("deploy", "ship it", move |_ctx, _call| {
            counter.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::ok(json!({"shipped": true}), "shipped to staging")
        })
        .requiring_approval(),
    );

    let journal = Journal::new();
    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
        "deploy",
        json!({}),
        "staging is live",
    )));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .run(ctx.clone())
        .await
        .expect("the record run parks");
    assert_eq!(
        only_agent(&ctx).await.status(),
        AgentStatus::AwaitingApproval
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        0,
        "nothing runs before a human approves"
    );

    {
        let mut world = ctx.world.write().await;
        let entity = world.single::<ReactAgent>().expect("one agent");
        world
            .get_mut::<ReactAgent>(entity)
            .expect("present")
            .approve();
    }
    React::new().run(ctx.clone()).await.expect("the resume run");
    let recorded = only_agent(&ctx).await;
    assert_eq!(recorded.status(), AgentStatus::Finished);
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "the approved tool ran once while recording"
    );

    let bytes = journal.to_bytes().expect("serialize the journal");
    drop(journal);
    let replay_journal = Journal::from_bytes(&bytes).expect("deserialize the journal");

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(replay_journal.clone());
    world.insert_resource(LlmService::from_provider(ReplayProvider::new(
        replay_journal,
    )));
    world.spawn_with((ReactAgent::new("ops", "ship carefully").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the replay run");
    let replayed = only_agent(&ctx).await;

    assert_eq!(
        replayed.status(),
        AgentStatus::Finished,
        "replay must not park waiting for a human again"
    );
    assert_eq!(replayed.answer(), recorded.answer());
    assert_eq!(
        replayed.conversation().render(),
        recorded.conversation().render()
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "replay must feed the recorded approval result, not re-run the side effect"
    );
}

#[tokio::test]
async fn a_folded_run_replays_without_re_summarising() {
    use crate::agent_llm::{LlmError, Provider};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::agent::replay::{Journal, ReplayProvider};

    // 一个对生成调用（提供工具的那些）以几个工具轮然后一个回答
    // 作答、对折叠调用（无工具）以固定摘要作答的提供方。
    // 折叠摘要不同于启发式回退会产出的任何内容，因此一次
    // 重新摘要而非反馈录制摘要的回放会发散。
    struct FoldAwareProvider {
        generations: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for FoldAwareProvider {
        fn id(&self) -> &str {
            "fold-aware"
        }
        fn default_model(&self) -> &str {
            "fold-aware"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            if request.tools.is_empty() {
                return Ok(GenerationResponse::text(
                    "a folded summary of earlier turns",
                ));
            }
            let mut calls = self.generations.lock().unwrap();
            let n = *calls;
            *calls += 1;
            Ok(if n < 3 {
                GenerationResponse::default().with_tool_calls(vec![ToolCall::new(
                    format!("c{n}"),
                    "echo",
                    json!({"text": format!("t{n}")}),
                )])
            } else {
                GenerationResponse::text("all done")
            })
        }
    }

    let executions = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = executions.clone();
    registry.register(
        FnTool::new("echo", "echo it", move |_ctx, call| {
            counter.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text(call.string_argument("text").unwrap_or("").to_string())
        })
        .with_required_string("text", "the text to echo"),
    );

    let journal = Journal::new();
    let mut world = World::new();
    world.insert_resource(registry.clone());
    world.insert_resource(LlmService::from_provider(FoldAwareProvider {
        generations: Mutex::new(0),
    }));
    world.insert_resource(journal.clone());
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .with_fold(3, 2)
        .run(ctx.clone())
        .await
        .expect("the record run");
    let recorded = only_agent(&ctx).await;
    assert_eq!(recorded.status(), AgentStatus::Finished);
    assert_eq!(recorded.answer(), Some("all done"));
    assert!(
        recorded.conversation().fold_count() > 0,
        "the recording must actually have folded"
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        3,
        "three tool rounds ran"
    );

    let bytes = journal.to_bytes().expect("serialize the journal");
    drop(journal);
    let replay_journal = Journal::from_bytes(&bytes).expect("deserialize the journal");

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(replay_journal.clone());
    world.insert_resource(LlmService::from_provider(ReplayProvider::new(
        replay_journal,
    )));
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .with_fold(3, 2)
        .run(ctx.clone())
        .await
        .expect("the replay run");
    let replayed = only_agent(&ctx).await;

    assert_eq!(
        replayed.status(),
        AgentStatus::Finished,
        "a folded recording must replay, not drift: {:?}",
        replayed.error()
    );
    assert_eq!(replayed.answer(), recorded.answer());
    assert_eq!(
        replayed.conversation().render(),
        recorded.conversation().render(),
        "replay must reproduce the folded transcript turn for turn"
    );
    assert_eq!(
        executions.load(Ordering::SeqCst),
        3,
        "replay must not re-run the tools"
    );
}

#[tokio::test]
async fn a_failed_fold_is_visible_in_the_observer() {
    use crate::agent_llm::{LlmError, Provider};
    use std::sync::Mutex;

    // 折叠调用（无工具）以一个非重试错误失败，迫使 ChatSummariser
    // 回退启发式；生成调用（有工具）以工具轮然后回答作答，使智能体
    // 仍能完成。被容纳的折叠降级必须在 Observer 可见，而非仅 tracing。
    struct FailingFoldProvider {
        generations: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for FailingFoldProvider {
        fn id(&self) -> &str {
            "failing-fold"
        }
        fn default_model(&self) -> &str {
            "failing-fold"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            if request.tools.is_empty() {
                return Err(LlmError::decode("the summariser endpoint returned garbage"));
            }
            let mut calls = self.generations.lock().unwrap();
            let n = *calls;
            *calls += 1;
            Ok(if n < 3 {
                GenerationResponse::default().with_tool_calls(vec![ToolCall::new(
                    format!("c{n}"),
                    "echo",
                    json!({"text": format!("t{n}")}),
                )])
            } else {
                GenerationResponse::text("all done")
            })
        }
    }

    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("echo", "echo it", |_ctx, call| {
            ToolOutcome::text(call.string_argument("text").unwrap_or("").to_string())
        })
        .with_required_string("text", "the text to echo"),
    );

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(Observer::new());
    world.insert_resource(LlmService::from_provider(FailingFoldProvider {
        generations: Mutex::new(0),
    }));
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .with_fold(3, 2)
        .run(ctx.clone())
        .await
        .expect("the run");

    let agent = only_agent(&ctx).await;
    assert_eq!(
        agent.status(),
        AgentStatus::Finished,
        "the heuristic fallback keeps the agent working: {:?}",
        agent.error()
    );
    assert!(
        agent.conversation().fold_count() > 0,
        "the conversation must actually have folded"
    );

    let observer = {
        let world = ctx.world.read().await;
        world.resource::<Observer>().cloned().expect("an observer")
    };
    assert!(
        observer.snapshot().model_failures >= 1,
        "a failed fold model call must reach the Observer, not just tracing: {}",
        observer.render()
    );
    assert!(
        observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Model { provider, failed: true, .. } if provider == "failing-fold"
        )),
        "the degraded fold is recorded as a model failure: {}",
        observer.render()
    );
}

#[tokio::test]
async fn a_successful_fold_is_counted_in_the_observer() {
    use crate::agent_llm::{LlmError, Provider, TokenUsage};
    use std::sync::Mutex;

    // 折叠调用（无工具）以带 token 计量的摘要作答；生成调用（有工具）
    // 以几个工具轮然后回答作答。成功的折叠也是一次模型调用，必须像
    // 生成轮一样计入 Observer 的 model_calls 与 token 总量，而非被漏计。
    struct AccountingFoldProvider {
        generations: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for AccountingFoldProvider {
        fn id(&self) -> &str {
            "accounting-fold"
        }
        fn default_model(&self) -> &str {
            "accounting-fold"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            if request.tools.is_empty() {
                return Ok(
                    GenerationResponse::text("a folded summary of earlier turns")
                        .with_usage(TokenUsage::new(100, 20)),
                );
            }
            let mut calls = self.generations.lock().unwrap();
            let n = *calls;
            *calls += 1;
            Ok(if n < 3 {
                GenerationResponse::default().with_tool_calls(vec![ToolCall::new(
                    format!("c{n}"),
                    "echo",
                    json!({"text": format!("t{n}")}),
                )])
            } else {
                GenerationResponse::text("all done")
            })
        }
    }

    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("echo", "echo it", |_ctx, call| {
            ToolOutcome::text(call.string_argument("text").unwrap_or("").to_string())
        })
        .with_required_string("text", "the text to echo"),
    );

    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(Observer::new());
    world.insert_resource(LlmService::from_provider(AccountingFoldProvider {
        generations: Mutex::new(0),
    }));
    world.spawn_with((ReactAgent::new("scribe", "be brief").ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .with_fold(3, 2)
        .run(ctx.clone())
        .await
        .expect("the run");

    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished, "{:?}", agent.error());
    assert!(
        agent.conversation().fold_count() > 0,
        "the conversation must actually have folded"
    );

    let observer = {
        let world = ctx.world.read().await;
        world.resource::<Observer>().cloned().expect("an observer")
    };
    assert!(
        observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Model {
                input_tokens: 100,
                output_tokens: 20,
                failed: false,
                ..
            }
        )),
        "a successful fold must be counted with its token usage: {}",
        observer.render()
    );
    assert!(
        observer.snapshot().model_calls >= 5,
        "four generation turns plus at least one fold must all be counted: {}",
        observer.render()
    );
    assert_eq!(
        observer.snapshot().model_failures,
        0,
        "{}",
        observer.render()
    );
}

#[tokio::test]
async fn duplicate_agent_names_are_rejected_before_they_share_a_journal() {
    use crate::agent::replay::Journal;

    // 名字是关联标识（名字+轮）的一半。两个同名智能体共享日志键，
    // 会静默复用彼此的模型响应与工具结果。预防性守卫必须在任何
    // 模型调用之前就失败后来者，而非靠记录时检测兜底。
    let mut world = World::new();
    world.insert_resource(ToolRegistry::new());
    world.insert_resource(Journal::new());
    world.insert_resource(LlmService::from_provider(MockProvider::text("done")));
    world.spawn_with((ReactAgent::new("worker", "be brief").ask("go"),));
    world.spawn_with((ReactAgent::new("worker", "be brief").ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the loop runs");

    let world = ctx.world.read().await;
    let agents: Vec<ReactAgent> = world
        .query::<(Entity, &ReactAgent)>()
        .map(|(_, agent)| agent.clone())
        .collect();
    let failed = agents
        .iter()
        .filter(|agent| agent.status() == AgentStatus::Failed)
        .count();
    let finished = agents
        .iter()
        .filter(|agent| agent.status() == AgentStatus::Finished)
        .count();
    assert_eq!(failed, 1, "the later duplicate must fail loudly");
    assert_eq!(finished, 1, "the first owner keeps the name and finishes");
    let duplicate = agents
        .iter()
        .find(|agent| agent.status() == AgentStatus::Failed)
        .unwrap();
    let error = duplicate.error().unwrap_or("");
    assert!(
        error.contains("duplicate"),
        "must name the problem: {error}"
    );
    assert!(error.contains("worker"), "must name the agent: {error}");
}

#[tokio::test]
async fn a_name_owned_by_a_finished_agent_still_blocks_reuse() {
    use crate::agent::replay::Journal;

    // 一个已完成但仍留在世界中的智能体仍拥有其名字与日志键。
    // 复用该名字的新智能体会经 lookup_tools 静默复用旧轨迹，故
    // 名字所有权须按所有 lingering 实体判定，而非只看开放者。
    let mut world = World::new();
    world.insert_resource(ToolRegistry::new());
    world.insert_resource(Journal::new());
    world.insert_resource(LlmService::from_provider(MockProvider::text("done")));
    let first = world.spawn_with((ReactAgent::new("worker", "be brief").ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the first run");
    {
        let world = ctx.world.read().await;
        assert_eq!(
            world.get::<ReactAgent>(first).unwrap().status(),
            AgentStatus::Finished
        );
    }

    let second = {
        let mut world = ctx.world.write().await;
        world.spawn_with((ReactAgent::new("worker", "be brief").ask("go"),))
    };
    React::new().run(ctx.clone()).await.expect("the second run");

    let world = ctx.world.read().await;
    let duplicate = world.get::<ReactAgent>(second).unwrap();
    assert_eq!(
        duplicate.status(),
        AgentStatus::Failed,
        "reuse against a lingering finished agent must fail loudly"
    );
    assert!(
        duplicate.error().unwrap_or("").contains("duplicate"),
        "{:?}",
        duplicate.error()
    );
    assert_eq!(
        world.get::<ReactAgent>(first).unwrap().status(),
        AgentStatus::Finished,
        "the original owner is untouched"
    );
}

#[tokio::test]
async fn a_huge_tool_result_is_capped_in_the_prompt() {
    use crate::agent_llm::{LlmError, Provider, Role};
    use std::sync::Mutex;

    // 捕获每个请求，使回答轮的提示词——把工具结果带回给模型的
    // 那一个——可被测量。
    struct CapturingProvider {
        requests: Arc<Mutex<Vec<GenerationRequest>>>,
        calls: Mutex<usize>,
    }

    #[async_trait::async_trait]
    impl Provider for CapturingProvider {
        fn id(&self) -> &str {
            "capture"
        }
        fn default_model(&self) -> &str {
            "capture"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            self.requests.lock().unwrap().push(request.clone());
            let mut calls = self.calls.lock().unwrap();
            let n = *calls;
            *calls += 1;
            Ok(if n == 0 {
                GenerationResponse::default().with_tool_calls(vec![ToolCall::new(
                    "c1",
                    "dump",
                    json!({}),
                )])
            } else {
                GenerationResponse::text("done")
            })
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = CapturingProvider {
        requests: requests.clone(),
        calls: Mutex::new(0),
    };
    let mut registry = ToolRegistry::new();
    registry.register(FnTool::new("dump", "return a lot", |_ctx, _call| {
        ToolOutcome::text("x".repeat(100_000))
    }));
    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(LlmService::from_provider(provider));
    world.spawn_with((ReactAgent::new("reader", "be brief").ask("read it"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the loop runs");
    assert_eq!(only_agent(&ctx).await.status(), AgentStatus::Finished);

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2, "a tool round then an answer round");
    let answer_round = &captured[1];
    let tool_msg = answer_round
        .messages
        .iter()
        .find(|message| message.role == Role::Tool)
        .expect("the tool result is replayed to the model");
    assert!(
        tool_msg.content.chars().count() <= Guardrails::DEFAULT_TOOL_OUTPUT_CHARS + 64,
        "a single huge tool result must be capped, got {} chars",
        tool_msg.content.chars().count()
    );
    assert!(
        tool_msg.content.contains("truncated"),
        "the model must be told the output was cut: {}",
        tool_msg.content
    );
    assert!(
        answer_round.estimated_prompt_tokens() <= Guardrails::DEFAULT_TOOL_OUTPUT_CHARS / 4 + 512,
        "the answer-round prompt must stay bounded, got {} estimated tokens",
        answer_round.estimated_prompt_tokens()
    );
}

#[test]
fn tool_output_clamp_marks_the_dropped_tail() {
    assert_eq!(clamp_tool_output("short", 10), "short");
    assert_eq!(
        clamp_tool_output("anything", 0),
        "anything",
        "zero keeps everything"
    );
    let capped = clamp_tool_output("abcdef", 3);
    assert!(capped.starts_with("abc"), "{capped}");
    assert!(capped.contains("truncated"), "{capped}");
    assert!(capped.contains("3 more chars"), "{capped}");
    let multibyte = clamp_tool_output("日本語のテキスト", 3);
    assert!(multibyte.starts_with("日本語"), "{multibyte}");
}

#[tokio::test]
async fn a_fast_agent_finishes_without_waiting_for_a_slow_one() {
    use crate::agent_llm::{LlmError, Provider};
    use std::time::Duration;
    use tokio::sync::Notify;

    // 慢智能体的调用阻塞，直到快智能体被观察到 Finished。
    // 在轮屏障下，快智能体无法被落定（因而无法完成），直到
    // 慢调用返回，而那永远不会发生：死锁。独立推进让快智能体
    // 自行完成并打开慢智能体的闸门。
    struct GateProvider {
        gate: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl Provider for GateProvider {
        fn id(&self) -> &str {
            "gate"
        }
        fn default_model(&self) -> &str {
            "gate"
        }
        async fn generate(
            &self,
            request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            let name = request
                .correlation
                .as_ref()
                .map(|c| c.agent.as_str())
                .unwrap_or("");
            if name == "slow" {
                self.gate.notified().await;
            }
            Ok(GenerationResponse::text(format!("{name} done")))
        }
    }

    let gate = Arc::new(Notify::new());
    let mut world = World::new();
    world.insert_resource(ToolRegistry::new());
    world.insert_resource(LlmService::from_provider(GateProvider {
        gate: gate.clone(),
    }));
    let fast = world.spawn_with((ReactAgent::new("fast", "be brief").ask("hi"),));
    world.spawn_with((ReactAgent::new("slow", "be brief").ask("hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));

    // 在快智能体完成的那一刻打开慢智能体的闸门。
    let handle = ctx.world.clone();
    let watcher_gate = gate.clone();
    let watcher = tokio::spawn(async move {
        loop {
            {
                let world = handle.read().await;
                if let Some(agent) = world.get::<ReactAgent>(fast)
                    && agent.status() == AgentStatus::Finished
                {
                    watcher_gate.notify_one();
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });

    let ran = tokio::time::timeout(Duration::from_secs(3), React::new().run(ctx.clone())).await;
    watcher.abort();
    let ran = ran.expect("the fast agent must finish without waiting for the slow one");
    ran.expect("the loop runs");

    let world = ctx.world.read().await;
    for (_entity, agent) in world.query::<(Entity, &ReactAgent)>() {
        assert_eq!(agent.status(), AgentStatus::Finished, "{}", agent.name());
    }
}

#[tokio::test]
async fn a_turn_ceiling_stops_the_loop() {
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    let ctx = world_with(
        MockProvider::with_script([
            Reply::tool("echo", json!({"text": "a"})),
            Reply::tool("echo", json!({"text": "b"})),
            Reply::text("done"),
        ]),
        registry,
        ReactAgent::new("loop", "keep going")
            .with_guardrails(Guardrails::new().with_turns(1))
            .ask("go"),
    );
    React::new().run(ctx.clone()).await.expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Failed);
    assert!(
        agent.error().unwrap_or("").contains("max_turns"),
        "{:?}",
        agent.error()
    );
}

#[tokio::test]
async fn json_answers_are_repaired_then_accepted() {
    let ctx = world_with(
        MockProvider::with_script([
            Reply::text("sure, here you go"),
            Reply::text(r#"{"answer": 7}"#),
        ]),
        ToolRegistry::new(),
        ReactAgent::new("counter", "count")
            .with_format(ResponseFormat::json(json!({
                "type": "object",
                "required": ["answer"]
            })))
            .ask("how many?"),
    );
    React::new().run(ctx.clone()).await.expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);
    assert_eq!(agent.structured(), Some(&json!({"answer": 7})));
    assert_eq!(agent.repairs_left(), ResponseFormat::DEFAULT_REPAIRS - 1);
}

#[tokio::test]
async fn a_tool_without_an_approver_parks_the_agent() {
    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("deploy", "ship it", |_ctx, _call| {
            ToolOutcome::text("shipped")
        })
        .with_required_string("target", "where to ship")
        .requiring_approval(),
    );
    let ctx = world_with(
        MockProvider::with_script([Reply::tool("deploy", json!({"target": "prod"}))]),
        registry,
        ReactAgent::new("ops", "deploy carefully").ask("ship"),
    );
    React::new().run(ctx.clone()).await.expect("runs");
    let mut agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::AwaitingApproval);
    assert_eq!(
        agent.awaiting().map(|request| request.tool()),
        Some("deploy")
    );
    assert!(
        agent.approve(),
        "a parked agent accepts a decision even off the world"
    );
}

#[tokio::test]
async fn approving_a_parked_call_resumes_it() {
    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("deploy", "ship it", |_ctx, call| {
            let target = call.string_argument("target").unwrap_or("?");
            ToolOutcome::text(format!("shipped to {target}"))
        })
        .with_required_string("target", "where to ship")
        .requiring_approval(),
    );
    let ctx = world_with(
        MockProvider::with_script([
            Reply::tool("deploy", json!({"target": "staging"})),
            Reply::text("staging is live"),
        ]),
        registry,
        ReactAgent::new("ops", "deploy carefully").ask("ship"),
    );
    React::new().run(ctx.clone()).await.expect("parks");
    {
        let mut world = ctx.world.write().await;
        let entity = world.single::<ReactAgent>().expect("one");
        assert!(world.get_mut::<ReactAgent>(entity).unwrap().approve());
    }
    React::new()
        .with_approver(AlwaysApprove)
        .run(ctx.clone())
        .await
        .expect("resumes");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished, "{:?}", agent.error());
    assert_eq!(agent.answer(), Some("staging is live"));
    assert!(agent.conversation().render().contains("shipped to staging"));
}

#[tokio::test]
async fn a_rejection_is_shown_to_the_model() {
    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("deploy", "ship it", |_ctx, _call| ToolOutcome::text("nope"))
            .requiring_approval(),
    );
    let ctx = world_with(
        MockProvider::with_script([
            Reply::tool("deploy", json!({})),
            Reply::text("I will not deploy"),
        ]),
        registry,
        ReactAgent::new("ops", "ask first").ask("ship"),
    );
    React::new()
        .with_approver(AlwaysReject::new("frozen for the weekend"))
        .run(ctx.clone())
        .await
        .expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.answer(), Some("I will not deploy"));
    assert!(
        agent
            .conversation()
            .render()
            .contains("frozen for the weekend")
    );
    assert_eq!(agent.spend().denied, 1);
}

#[tokio::test]
async fn a_refused_tool_is_not_counted_as_a_tool_failure() {
    // 人工拒绝是策略拦截，不是工具故障：它根本没运行，故不该进
    // tool_calls/tool_failures，而应作为可审计的拒绝单独计数。
    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("deploy", "ship it", |_ctx, _call| ToolOutcome::text("nope"))
            .requiring_approval(),
    );
    let mut world = World::new();
    world.insert_resource(registry);
    world.insert_resource(Observer::new());
    world.insert_resource(LlmService::from_provider(MockProvider::with_script([
        Reply::tool("deploy", json!({})),
        Reply::text("I will not deploy"),
    ])));
    world.spawn_with((ReactAgent::new("ops", "ask first").ask("ship"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .with_approver(AlwaysReject::new("frozen for the weekend"))
        .run(ctx.clone())
        .await
        .expect("runs");

    let observer = {
        let world = ctx.world.read().await;
        world.resource::<Observer>().cloned().expect("an observer")
    };
    let snapshot = observer.snapshot();
    assert_eq!(
        snapshot.tool_failures,
        0,
        "a refusal is not a tool failure: {}",
        observer.render()
    );
    assert_eq!(
        snapshot.tool_calls,
        0,
        "a refused tool never ran: {}",
        observer.render()
    );
    assert_eq!(
        snapshot.tool_refusals,
        1,
        "the human refusal is counted separately: {}",
        observer.render()
    );
    assert!(
        observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Refused { name, .. } if name == "deploy"
        )),
        "the refusal is visible in the log: {}",
        observer.render()
    );
}

#[tokio::test]
async fn a_failed_model_call_records_the_requested_model() {
    use crate::agent_llm::{LlmError, Provider};

    // 失败的模型调用此前记空模型名，无法归因到具体模型。
    // 有效模型 = 智能体覆盖优先，否则服务默认；这里覆盖须胜出。
    struct FailingProvider;

    #[async_trait::async_trait]
    impl Provider for FailingProvider {
        fn id(&self) -> &str {
            "failing"
        }
        fn default_model(&self) -> &str {
            "provider-default"
        }
        async fn generate(
            &self,
            _request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            Err(LlmError::decode("the endpoint returned garbage"))
        }
    }

    let mut world = World::new();
    world.insert_resource(ToolRegistry::new());
    world.insert_resource(Observer::new());
    world.insert_resource(LlmService::from_provider(FailingProvider));
    world.spawn_with((ReactAgent::new("scribe", "be brief")
        .with_model("specific-model")
        .ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the run");

    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Failed);
    let observer = {
        let world = ctx.world.read().await;
        world.resource::<Observer>().cloned().expect("an observer")
    };
    assert!(
        observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Model { failed: true, model, .. } if model == "specific-model"
        )),
        "a failed call must name the requested model, not an empty string: {}",
        observer.render()
    );
}

#[tokio::test]
async fn agents_can_carry_their_own_provider() {
    // 基础架构：每个智能体可自带提供方，世界默认只是回退。
    // 两个 agent 绑不同脚本/模型的提供方，各自的答案与 Observer
    // 归因须来自各自的提供方，而非世界默认。
    let mut world = World::new();
    world.insert_resource(ToolRegistry::new());
    world.insert_resource(Observer::new());
    world.insert_resource(LlmService::from_provider(
        MockProvider::text("default answer").with_model("default-model"),
    ));
    world.spawn_with((ReactAgent::new("alpha", "be brief")
        .with_service(LlmService::from_provider(
            MockProvider::text("alpha answer").with_model("alpha-model"),
        ))
        .ask("go"),));
    world.spawn_with((ReactAgent::new("beta", "be brief")
        .with_service(LlmService::from_provider(
            MockProvider::text("beta answer").with_model("beta-model"),
        ))
        .ask("go"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new().run(ctx.clone()).await.expect("the run");

    let world = ctx.world.read().await;
    let answers: Vec<(String, String)> = world
        .query::<(Entity, &ReactAgent)>()
        .map(|(_, agent)| {
            (
                agent.name().to_string(),
                agent.answer().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert!(
        answers.contains(&("alpha".to_string(), "alpha answer".to_string())),
        "alpha must answer from its own provider: {answers:?}"
    );
    assert!(
        answers.contains(&("beta".to_string(), "beta answer".to_string())),
        "beta must answer from its own provider: {answers:?}"
    );

    let observer = world.resource::<Observer>().unwrap();
    assert!(
        observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Model { model, failed: false, .. } if model == "alpha-model"
        )),
        "alpha's call must be attributed to alpha-model: {}",
        observer.render()
    );
    assert!(
        observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Model { model, failed: false, .. } if model == "beta-model"
        )),
        "beta's call must be attributed to beta-model: {}",
        observer.render()
    );
    assert!(
        !observer.events().iter().any(|event| matches!(
            &event.kind,
            EventKind::Model { model, .. } if model == "default-model"
        )),
        "the world default must not be used when both agents carry their own: {}",
        observer.render()
    );
}

#[tokio::test]
async fn an_allowlist_hides_tools_the_model_must_not_see() {
    let mut registry = ToolRegistry::new();
    registry.register(EchoTool);
    registry.register(FnTool::new("deploy", "ship it", |_ctx, _call| {
        ToolOutcome::text("shipped")
    }));
    let provider = MockProvider::text("nothing to call");
    let ctx = world_with(
        provider.clone(),
        registry,
        ReactAgent::new("scribe", "echo only")
            .with_guardrails(Guardrails::new().allow_tools(["echo"]))
            .ask("hi"),
    );
    React::new().run(ctx.clone()).await.expect("runs");
    let names = provider
        .last_request()
        .expect("a request")
        .tool_names()
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert_eq!(names, ["echo"]);
}

#[tokio::test]
async fn no_service_fails_the_agent_instead_of_the_schedule() {
    let mut world = World::new();
    world.spawn_with((ReactAgent::new("orphan", "hello").ask("hi"),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    React::new()
        .run(ctx.clone())
        .await
        .expect("the system stays up");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Failed);
    assert!(agent.error().unwrap_or("").contains("LlmService"));
}

#[test]
fn asking_again_resets_a_finished_task() {
    let mut agent = ReactAgent::new("scribe", "be brief").ask("first");
    agent.finish("done".to_string());
    agent.spend.turns = 4;
    agent.push_question("second");
    assert_eq!(agent.status(), AgentStatus::Working);
    assert_eq!(agent.turns(), 0);
    assert!(agent.answer().is_none());
    assert!(agent.awaits_model());
}

#[tokio::test]
async fn folding_compresses_a_long_conversation_before_the_model_call() {
    let mut agent = ReactAgent::new("scribe", "be brief").ask("hi");
    for index in 0..20 {
        agent.conversation_mut().push_user(format!("turn {index}"));
    }
    let provider = MockProvider::echo("done");
    let ctx = world_with(provider.clone(), ToolRegistry::new(), agent);
    React::new()
        .with_fold(10, 2)
        .run(ctx.clone())
        .await
        .expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);
    assert!(agent.conversation().fold_count() > 0, "the fold ran");
    assert!(
        agent.conversation().turns().len() <= 10,
        "the window was compressed"
    );
    assert!(agent.conversation().summary().is_some());
    assert!(
        provider.call_count() >= 2,
        "one call for the summary, one for the answer"
    );
}

#[tokio::test]
async fn folding_is_disabled_by_default() {
    let mut agent = ReactAgent::new("scribe", "be brief").ask("hi");
    for index in 0..20 {
        agent.conversation_mut().push_user(format!("turn {index}"));
    }
    let ctx = world_with(MockProvider::echo("done"), ToolRegistry::new(), agent);
    React::new().run(ctx.clone()).await.expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.conversation().fold_count(), 0);
}

#[tokio::test]
async fn streaming_forwards_chunks_and_still_finishes() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = MockProvider::echo("hello world");
    let ctx = world_with(
        provider,
        ToolRegistry::new(),
        ReactAgent::new("scribe", "hi").ask("go"),
    );
    React::new()
        .with_stream_sink(tx)
        .run(ctx.clone())
        .await
        .expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);
    assert_eq!(agent.answer(), Some("hello world"));
    let mut chunks = Vec::new();
    while let Ok(chunk) = rx.try_recv() {
        chunks.push(chunk);
    }
    assert!(!chunks.is_empty(), "the sink received chunks");
    let text: String = chunks.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(text, "hello world");
}

#[tokio::test]
async fn readonly_tool_calls_run_concurrently() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SlowRead {
        concurrent: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl Tool for SlowRead {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("slow", "a slow read").with_required_string("id", "identifier")
        }
        async fn run(&self, _ctx: &ToolContext, call: &ToolCall) -> ToolOutcome {
            let now = self.concurrent.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            self.concurrent.fetch_sub(1, Ordering::SeqCst);
            ToolOutcome::text(call.string_argument("id").unwrap_or("?"))
        }
        fn readonly(&self) -> bool {
            true
        }
    }

    let concurrent = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(SlowRead {
        concurrent: concurrent.clone(),
        peak: peak.clone(),
    });
    let provider = MockProvider::with_script([
        Reply::tools(vec![
            ToolCall::new("1", "slow", json!({"id": "a"})),
            ToolCall::new("2", "slow", json!({"id": "b"})),
        ]),
        Reply::text("done"),
    ]);
    let ctx = world_with(
        provider,
        registry,
        ReactAgent::new("scribe", "hi").ask("go"),
    );
    React::new().run(ctx.clone()).await.expect("runs");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);
    assert!(
        peak.load(Ordering::SeqCst) >= 2,
        "both calls were in flight at once"
    );
}

#[tokio::test]
async fn a_stop_mid_generation_cancels_the_call_promptly() {
    use crate::agent_llm::{LlmError, Provider};
    use crate::ecs_schedule::StopToken;
    use async_trait::async_trait;
    use tokio::sync::Notify;

    struct SlowProvider {
        started: Arc<Notify>,
    }

    #[async_trait]
    impl Provider for SlowProvider {
        fn id(&self) -> &str {
            "slow"
        }
        fn default_model(&self) -> &str {
            "slow"
        }
        async fn generate(
            &self,
            _request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            self.started.notify_waiters();
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(GenerationResponse::default())
        }
    }

    let started = Arc::new(Notify::new());
    let mut world = World::new();
    world.insert_resource(ToolRegistry::new());
    world.insert_resource(LlmService::from_provider(SlowProvider {
        started: started.clone(),
    }));
    world.spawn_with((ReactAgent::new("slow", "be brief").ask("hi"),));
    let token = StopToken::new();
    let ctx = SystemContext::new(WorldHandle::new(world)).with_stop_token(token.clone());

    let run_ctx = ctx.clone();
    let handle = tokio::spawn(async move { React::new().run(run_ctx).await });

    // 在任务能运行前登记 interest，然后等到模型调用真正在飞，
    // 使停止落在调用中途，而非之前。
    let notified = started.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    notified.await;

    token.stop("user cancelled");
    let joined = tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("the run returns well before the 30s call would finish")
        .expect("the task joins");
    joined.expect("the system stays up");

    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Failed);
    assert!(
        agent.error().unwrap_or("").contains("stopped"),
        "{:?}",
        agent.error()
    );
}

#[tokio::test]
async fn a_panicking_tool_does_not_abort_the_agent() {
    struct Boom;

    #[async_trait::async_trait]
    impl Tool for Boom {
        fn descriptor(&self) -> ToolDescriptor {
            ToolDescriptor::new("boom", "explodes")
        }
        async fn run(&self, _ctx: &ToolContext, _call: &ToolCall) -> ToolOutcome {
            panic!("tool exploded")
        }
    }

    let mut registry = ToolRegistry::new();
    registry.register(Boom);
    let provider =
        MockProvider::with_script([Reply::tool("boom", json!({})), Reply::text("recovered")]);
    let ctx = world_with(
        provider,
        registry,
        ReactAgent::new("scribe", "be brief").ask("go"),
    );
    React::new()
        .run(ctx.clone())
        .await
        .expect("the loop survives a panicking tool");
    let agent = only_agent(&ctx).await;
    assert_eq!(agent.status(), AgentStatus::Finished);
    assert_eq!(agent.answer(), Some("recovered"));
    assert!(
        agent.conversation().render().contains("panicked"),
        "the model saw the failure as a tool result"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual scaling measurement; run with --ignored --nocapture"]
async fn measure_world_lock_scaling() {
    use crate::agent_llm::{LlmError, Provider};

    struct LatencyProvider {
        latency: Duration,
    }

    #[async_trait::async_trait]
    impl Provider for LatencyProvider {
        fn id(&self) -> &str {
            "latency"
        }
        fn default_model(&self) -> &str {
            "latency"
        }
        async fn generate(
            &self,
            _request: &GenerationRequest,
        ) -> Result<GenerationResponse, LlmError> {
            if !self.latency.is_zero() {
                tokio::time::sleep(self.latency).await;
            }
            Ok(GenerationResponse::text("done"))
        }
    }

    let latency = Duration::from_millis(50);
    println!("model latency per agent: {latency:?} (lock is released while it sleeps)");
    for (policy, pool) in [
        ("explicit pool (32/8/8)", ExecutionPool::default()),
        ("caller-managed", ExecutionPool::unlimited()),
    ] {
        println!("{policy}");
        for n in [1usize, 8, 32, 64] {
            let mut world = World::new();
            world.insert_resource(pool.clone());
            world.insert_resource(ToolRegistry::new());
            world.insert_resource(LlmService::from_provider(LatencyProvider { latency }));
            for index in 0..n {
                world
                    .spawn_with((ReactAgent::new(format!("agent-{index}"), "be brief").ask("hi"),));
            }
            let ctx = SystemContext::new(WorldHandle::new(world));
            let started = Instant::now();
            React::new().run(ctx.clone()).await.expect("the loop runs");
            let wall = started.elapsed();
            let finished = {
                let guard = ctx.world.read().await;
                guard
                    .query::<&ReactAgent>()
                    .filter(|agent| agent.status() == AgentStatus::Finished)
                    .count()
            };
            assert_eq!(
                finished, n,
                "every agent should finish for a valid measurement"
            );
            let serial = latency.as_secs_f64() * n as f64;
            println!(
                "agents={n:3}  wall={wall:>10?}  per-agent={:>10?}  speedup-vs-serial={:5.1}x",
                wall / n as u32,
                serial / wall.as_secs_f64()
            );
        }
    }
    // 零延迟剥去模型调用，使锁 + 调度开销成为唯一剩下的成本：
    // 理论吞吐上限。
    let latency = Duration::ZERO;
    println!("\nzero model latency: exposes lock + scheduling overhead alone");
    for n in [1usize, 8, 32, 64, 256] {
        let mut world = World::new();
        world.insert_resource(ToolRegistry::new());
        world.insert_resource(LlmService::from_provider(LatencyProvider { latency }));
        for index in 0..n {
            world.spawn_with((ReactAgent::new(format!("agent-{index}"), "be brief").ask("hi"),));
        }
        let ctx = SystemContext::new(WorldHandle::new(world));
        let started = Instant::now();
        React::new().run(ctx.clone()).await.expect("the loop runs");
        let wall = started.elapsed();
        println!(
            "agents={n:3}  wall={wall:>10?}  per-agent={:>10?}",
            wall / n as u32
        );
    }
}

#[tokio::test]
async fn streaming_replay_preserves_the_recorded_model_and_tool_round() {
    use crate::agent::ReplayProvider;
    let journal = Journal::new();
    let provider = MockProvider::tool_then_answer("echo", json!({"text":"hi"}), "done");
    let original = LlmService::from_provider(provider.clone());
    let recorded_model = original.model();
    let replay = LlmService::from_provider(ReplayProvider::new(journal.clone()));
    assert_ne!(recorded_model, replay.model());
    for service in [original, replay] {
        let mut world = World::new();
        let mut registry = ToolRegistry::new();
        registry.register(EchoTool);
        world.insert_resource(registry);
        world.insert_resource(service);
        world.insert_resource(journal.clone());
        world.spawn_with((ReactAgent::new("stream", "").ask("hello"),));
        let ctx = SystemContext::new(WorldHandle::new(world));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        React::new()
            .with_stream_sink(tx)
            .run(ctx.clone())
            .await
            .unwrap();
        let agent = only_agent(&ctx).await;
        assert_eq!(agent.answer(), Some("done"), "{:?}", agent.error());
        assert_eq!(agent.spend().tool_calls, 1);
        let mut models = vec![];
        while let Ok(chunk) = rx.try_recv() {
            if let Some(model) = chunk.model {
                models.push(model);
            }
        }
        assert_eq!(models, vec![recorded_model.clone(); 2]);
        assert_eq!(journal.len(), 2);
    }
    assert_eq!(provider.call_count(), 2);
}

#[tokio::test]
async fn expired_approval_closes_only_unanswered_calls_before_the_next_question() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    for name in ["read", "write"] {
        let invoked = count.clone();
        let tool = FnTool::new(name, "", move |_, _| {
            invoked.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text("completed")
        });
        registry.register(if name == "write" {
            tool.requiring_approval()
        } else {
            tool
        });
    }
    let provider = MockProvider::with_script([
        Reply::tools(vec![
            ToolCall::new("before", "read", json!({})),
            ToolCall::new("pending", "write", json!({})),
            ToolCall::new("after", "read", json!({})),
        ]),
        Reply::text("next"),
    ]);
    let journal = Journal::new();
    let agent = ReactAgent::new("operator", "")
        .with_guardrails(Guardrails::new().with_time_limit(Duration::from_secs(60)))
        .ask("first");
    let ctx = world_with(provider.clone(), registry, agent);
    ctx.with_world_mut(|world| world.insert_resource(journal.clone()))
        .await;
    let mut react = React::new();
    react.run(ctx.clone()).await.unwrap();
    let id = ctx
        .with_world(|world| world.single::<ReactAgent>().unwrap())
        .await;
    ctx.with_world_mut(|world| {
        let agent = world.get_mut::<ReactAgent>(id).unwrap();
        assert!(agent.approve());
        agent.previous_elapsed = Duration::from_secs(61);
    })
    .await;
    react.run(ctx.clone()).await.unwrap();
    let failed = only_agent(&ctx).await;
    assert!(failed.error().unwrap().contains("time_ms"));
    assert_eq!(failed.spend().tool_calls, 1);
    assert!(failed.awaiting().is_none());
    assert!(
        journal
            .take_pending(&approval_key("operator", 0, "pending"))
            .is_none()
    );
    ctx.with_world_mut(|world| {
        world
            .get_mut::<ReactAgent>(id)
            .unwrap()
            .push_question("second")
    })
    .await;
    react.run(ctx.clone()).await.unwrap();
    assert_eq!(only_agent(&ctx).await.answer(), Some("next"));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let messages = provider.last_request().unwrap().messages;
    let start = messages
        .iter()
        .position(|m| !m.tool_calls.is_empty())
        .unwrap();
    for (offset, call) in messages[start].tool_calls.iter().enumerate() {
        let result = &messages[start + 1 + offset];
        assert_eq!(result.tool_call_id.as_deref(), Some(call.id.as_str()));
        if offset == 0 {
            assert_eq!(result.content, "completed");
        } else {
            assert!(result.content.contains("terminated"));
        }
    }
    assert_eq!(messages[start + 4].content, "second");
}

#[tokio::test]
async fn timeout_during_approved_tool_dispatch_discards_the_pending_journal() {
    let mut registry = ToolRegistry::new();
    registry.register(
        FnTool::new("manual", "", |_, _| panic!("expired tool must not run")).requiring_approval(),
    );
    let ctx = world_with(
        MockProvider::tool_then_answer("manual", json!({}), "done"),
        registry,
        ReactAgent::new("operator", "")
            .with_guardrails(Guardrails::new().with_time_limit(Duration::from_secs(60)))
            .ask("go"),
    );
    let pool = ExecutionPool::new(1, 1, 1);
    let journal = Journal::new();
    ctx.insert_resource(pool.clone()).await;
    ctx.insert_resource(journal.clone()).await;
    let mut react = React::new();
    react.run(ctx.clone()).await.unwrap();
    let (id, key) = ctx
        .with_world_mut(|world| {
            let id = world.single::<ReactAgent>().unwrap();
            let agent = world.get_mut::<ReactAgent>(id).unwrap();
            let pending = agent.awaiting().unwrap();
            let key = approval_key(
                &agent.correlation_name(),
                pending.turn as usize,
                &pending.call.id,
            );
            assert!(agent.approve());
            (id, key)
        })
        .await;
    assert!(journal.pending_approval(&key).is_some());

    // 在恢复批次已开始、仍等待工具许可时耗尽时间预算。
    let permit = pool.tool().await;
    let mut run = Box::pin(react.run(ctx.clone()));
    assert!(futures::poll!(&mut run).is_pending());
    ctx.with_world_mut(|world| {
        world.get_mut::<ReactAgent>(id).unwrap().previous_elapsed = Duration::from_secs(61);
    })
    .await;
    drop(permit);
    run.await.unwrap();
    let agent = only_agent(&ctx).await;
    assert!(agent.error().unwrap().contains("time_ms"));
    assert!(agent.awaiting().is_none());
    assert_eq!(
        agent
            .conversation()
            .render()
            .matches("task terminated")
            .count(),
        1
    );
    assert!(journal.pending_approval(&key).is_none());
}

#[tokio::test]
async fn a_manual_approval_cannot_authorize_a_replacement_tool() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    for before_approval in [false, true] {
        let invoked = Arc::new(AtomicUsize::new(0));
        let make_tool = || {
            let counter = invoked.clone();
            FnTool::new("write", "", move |_, _| {
                counter.fetch_add(1, SeqCst);
                ToolOutcome::text("unexpected")
            })
            .requiring_approval()
        };
        let mut registry = ToolRegistry::new();
        registry.register(make_tool());
        let provider = MockProvider::tool_then_answer("write", json!({}), "done");
        let ctx = world_with(
            provider.clone(),
            registry,
            ReactAgent::new("worker", "").ask("go"),
        );
        let journal = Journal::new();
        ctx.insert_resource(journal.clone()).await;
        let mut react = React::new();
        react.run(ctx.clone()).await.unwrap();
        ctx.with_world_mut(|world| {
            let id = world.single::<ReactAgent>().unwrap();
            if before_approval {
                world
                    .resource_mut::<ToolRegistry>()
                    .unwrap()
                    .register(make_tool());
            }
            assert!(world.get_mut::<ReactAgent>(id).unwrap().approve());
            if !before_approval {
                world
                    .resource_mut::<ToolRegistry>()
                    .unwrap()
                    .register(make_tool());
            }
        })
        .await;
        react.run(ctx.clone()).await.unwrap();
        let worker = only_agent(&ctx).await;
        assert_eq!(invoked.load(SeqCst), 0);
        assert_eq!((worker.spend().denied, worker.spend().tool_calls), (1, 0));
        let (results, denied) = journal.lookup_tools(&provider.requests()[0]).unwrap();
        assert!(results[0].1.is_refused());
        assert_eq!(denied, 1);
    }
}

#[tokio::test]
async fn revoking_approval_while_waiting_for_a_tool_permit_prevents_execution() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for readonly in [false, true] {
        let invoked = Arc::new(AtomicUsize::new(0));
        let counter = invoked.clone();
        let mut registry = ToolRegistry::new();
        let tool = FnTool::new("manual", "", move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text("unexpected")
        })
        .requiring_approval();
        registry.register(if readonly { tool.with_readonly() } else { tool });
        let ctx = world_with(
            MockProvider::tool_then_answer("manual", json!({}), "done"),
            registry,
            ReactAgent::new("agent", "").ask("go"),
        );
        let pool = ExecutionPool::new(1, 1, 1);
        ctx.insert_resource(pool.clone()).await;
        let mut react = React::new();
        react.run(ctx.clone()).await.unwrap();
        let id = ctx
            .with_world(|world| world.single::<ReactAgent>().unwrap())
            .await;
        assert!(
            ctx.with_world_mut(|world| world.get_mut::<ReactAgent>(id).unwrap().approve())
                .await
        );
        let permit = pool.tool().await;
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        assert!(
            ctx.with_world_mut(|world| world
                .get_mut::<ReactAgent>(id)
                .unwrap()
                .reject("withdrawn"))
                .await
        );
        drop(permit);
        run.await.unwrap();
        let agent = only_agent(&ctx).await;
        assert_eq!(agent.answer(), Some("done"));
        assert_eq!(agent.spend().denied, 1);
        assert_eq!(invoked.load(Ordering::SeqCst), 0);
        assert!(agent.conversation().render().contains("withdrawn"));
    }
}

#[tokio::test]
async fn cancelling_a_queued_approval_preserves_the_journal_for_resume() {
    let mut registry = ToolRegistry::new();
    registry
        .register(FnTool::new("manual", "", |_, _| ToolOutcome::text("ok")).requiring_approval());
    let provider = MockProvider::tool_then_answer("manual", json!({}), "done");
    let ctx = world_with(
        provider.clone(),
        registry,
        ReactAgent::new("agent", "").ask("go"),
    );
    let pool = ExecutionPool::new(1, 1, 1);
    let journal = Journal::new();
    ctx.insert_resource(pool.clone()).await;
    ctx.insert_resource(journal.clone()).await;
    let mut react = React::new();
    react.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|world| {
        let id = world.single::<ReactAgent>().unwrap();
        assert!(world.get_mut::<ReactAgent>(id).unwrap().approve());
    })
    .await;

    let permit = pool.tool().await;
    let mut run = Box::pin(react.run(ctx.clone()));
    assert!(futures::poll!(&mut run).is_pending());
    drop(run);
    drop(permit);
    react.run(ctx.clone()).await.unwrap();
    assert_eq!(only_agent(&ctx).await.answer(), Some("done"));
    let (results, refused) = journal.lookup_tools(&provider.requests()[0]).unwrap();
    assert_eq!(refused, 0);
    assert_eq!(results[0].1.text, "ok");
}

#[tokio::test]
async fn queued_tools_must_still_be_registered_with_the_same_implementation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for readonly in [false, true] {
        for replace in [false, true] {
            let invoked = Arc::new(AtomicUsize::new(0));
            let tool = || {
                let count = invoked.clone();
                let work = FnTool::new("work", "", move |_, _| {
                    count.fetch_add(1, Ordering::SeqCst);
                    ToolOutcome::text("unexpected")
                });
                if readonly { work.with_readonly() } else { work }
            };
            let mut registry = ToolRegistry::new();
            registry.register(tool());
            let provider = MockProvider::tool_then_answer("work", json!({}), "done");
            let ctx = world_with(
                provider.clone(),
                registry,
                ReactAgent::new("worker", "").ask("go"),
            );
            let pool = ExecutionPool::new(1, 1, 1);
            ctx.insert_resource(pool.clone()).await;
            let permit = pool.tool().await;
            let mut react = React::new();
            let mut run = Box::pin(react.run(ctx.clone()));
            assert!(futures::poll!(&mut run).is_pending());
            assert_eq!(provider.call_count(), 1);
            ctx.with_world_mut(|world| {
                let registry = world.resource_mut::<ToolRegistry>().unwrap();
                if replace {
                    registry.register(tool()).unwrap();
                } else {
                    registry.unregister("work").unwrap();
                }
            })
            .await;
            drop(permit);
            run.await.unwrap();
            let agent = only_agent(&ctx).await;
            assert_eq!(invoked.load(Ordering::SeqCst), 0);
            assert_eq!((agent.spend().denied, agent.spend().tool_calls), (1, 0));
            assert_eq!(agent.answer(), Some("done"));
        }
    }
}

#[tokio::test]
#[cfg(feature = "persist")]
async fn nested_barriers_run_once_and_revocation_during_recording_prevents_the_call() {
    use crate::ecs_schedule::{
        Schedule, SystemSpec,
        system::{EffectBarrier, EffectSink},
    };
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    #[derive(Default)]
    struct Marker {
        count: AtomicUsize,
        revoke: bool,
    }
    #[async_trait::async_trait]
    impl EffectSink for Marker {
        async fn record(&self, world: &WorldHandle, _: Entity, _: u64) -> SysResult {
            self.count.fetch_add(1, SeqCst);
            if self.revoke {
                world
                    .with_resource_or_default::<ToolRegistry, _>(|tools| {
                        tools.unregister("write");
                    })
                    .await;
            }
            Ok(())
        }
    }
    struct Checkpoint(EffectBarrier);
    #[async_trait::async_trait]
    impl System for Checkpoint {
        fn effect_barrier(&self) -> Option<EffectBarrier> {
            Some(self.0.clone())
        }
        async fn run(&mut self, _: SystemContext) -> SysResult {
            Ok(())
        }
    }
    let called = Arc::new(AtomicUsize::new(0));
    let written = called.clone();
    let mut tools = ToolRegistry::new();
    tools.register(FnTool::new("write", "", move |_, _| {
        written.fetch_add(1, SeqCst);
        ToolOutcome::text("unexpected")
    }));
    let mut ctx = world_with(
        MockProvider::tool_then_answer("write", json!({}), "done"),
        tools,
        ReactAgent::new("worker", "").ask("go"),
    );
    let inherited = Arc::new(Marker::default());
    let shared = Arc::new(Marker::default());
    let local = Arc::new(Marker {
        revoke: true,
        ..Default::default()
    });
    ctx.extend_effect_barriers([inherited.clone() as EffectBarrier, shared.clone()]);
    let mut inner = Schedule::new();
    inner
        .add(SystemSpec::new("react", React::new()))
        .add(SystemSpec::new("shared", Checkpoint(shared.clone())))
        .add(SystemSpec::new("local", Checkpoint(local.clone())));
    inner.execute(&ctx).await.unwrap();
    for sink in [inherited, shared, local] {
        assert_eq!(sink.count.load(SeqCst), 1);
    }
    assert_eq!(ctx.effect_barriers.len(), 2);
    assert_eq!(called.load(SeqCst), 0);
    assert_eq!(only_agent(&ctx).await.spend().denied, 1);
}

#[tokio::test]
async fn deadline_is_checked_again_after_a_tool_permit_becomes_available() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for readonly in [false, true] {
        let invoked = Arc::new(AtomicUsize::new(0));
        let counter = invoked.clone();
        let mut registry = ToolRegistry::new();
        let tool = FnTool::new("work", "", move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text("unexpected")
        });
        registry.register(if readonly { tool.with_readonly() } else { tool });
        let provider = MockProvider::tool_then_answer("work", json!({}), "unused");
        let ctx = world_with(
            provider.clone(),
            registry,
            ReactAgent::new("agent", "")
                .with_guardrails(Guardrails::new().with_time_limit(Duration::from_secs(60)))
                .ask("go"),
        );
        let pool = ExecutionPool::new(1, 1, 1);
        ctx.insert_resource(pool.clone()).await;
        let permit = pool.tool().await;
        let mut react = React::new();
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        assert_eq!(provider.call_count(), 1);
        // 不依赖计时器唤醒顺序，模拟拿到名额时墙钟已过期。
        ctx.with_world_mut(|world| {
            let id = world.single::<ReactAgent>().unwrap();
            world.get_mut::<ReactAgent>(id).unwrap().previous_elapsed = Duration::from_secs(61);
        })
        .await;
        drop(permit);
        run.await.unwrap();
        assert_eq!(invoked.load(Ordering::SeqCst), 0);
        let agent = only_agent(&ctx).await;
        assert!(agent.error().unwrap().contains("time_ms"));
        assert_eq!(agent.spend().tool_calls, 0);
    }
}

#[tokio::test]
async fn an_old_queue_deadline_cannot_fail_a_new_or_extended_task() {
    for replace in [true, false] {
        let mut pool = ExecutionPool::new(1, 1, 1);
        let provider = MockProvider::text("done");
        pool.register("busy", LlmService::from_provider(provider.clone()), 1);
        let held = pool.model("busy").await;
        let mut world = World::new();
        world.insert_resource(pool);
        let entity = world.spawn_with((ReactAgent::new("worker", "")
            .with_model("busy")
            .with_guardrails(Guardrails::new().with_time_limit(Duration::from_millis(50)))
            .ask("first"),));
        let ctx = SystemContext::new(WorldHandle::new(world));
        let mut react = React::new();
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        ctx.world
            .with_component_mut::<ReactAgent, _>(entity, |agent| {
                let agent = agent.unwrap();
                if replace {
                    agent.finish("first answer");
                    agent.push_question("second");
                } else {
                    agent.guardrails = Guardrails::new().with_time_limit(Duration::from_secs(60));
                }
            })
            .await;
        // 旧时限到期后，新任务仍等待下一帧，延长时限的原任务则继续等许可。
        tokio::time::sleep(Duration::from_millis(60)).await;
        if !replace {
            assert!(futures::poll!(&mut run).is_pending());
        }
        let current = only_agent(&ctx).await;
        assert_eq!(current.status(), AgentStatus::Working);
        assert!(current.error().is_none());
        assert_eq!(provider.call_count(), 0);
        drop(held);
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
        let current = only_agent(&ctx).await;
        if replace {
            assert_eq!(current.status(), AgentStatus::Working);
            assert_eq!(provider.call_count(), 0);
        } else {
            assert_eq!(current.answer(), Some("done"));
            assert_eq!(provider.call_count(), 1);
        }
    }
}

#[tokio::test]
async fn changing_models_while_queued_reacquires_a_permit_before_folding_or_generating() {
    for fold in [false, true] {
        let a = MockProvider::text("a");
        let b = MockProvider::echo("b");
        let mut pool = ExecutionPool::new(1, 3, 1);
        pool.register("a", LlmService::from_provider(a.clone()), 1);
        pool.register("b", LlmService::from_provider(b.clone()), 1);
        let held_a = pool.model("a").await;
        let held_b = pool.model("b").await;
        let mut world = World::new();
        world.insert_resource(pool.clone());
        let mut agent = ReactAgent::new("worker", "")
            .with_model("a")
            .ask("question");
        let mut react = React::new().with_steps(1);
        if fold {
            for i in 0..10 {
                agent.observe(format!("turn {i}"));
            }
            react = react.with_fold(4, 2);
        }
        let entity = world.spawn_with((agent,));
        let ctx = SystemContext::new(WorldHandle::new(world));
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        ctx.world
            .with_component_mut::<ReactAgent, _>(entity, |agent| {
                agent.unwrap().model = Some("b".into());
            })
            .await;
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut run)
                .await
                .is_err()
        );
        assert_eq!(a.call_count() + b.call_count(), 0);
        drop(held_b);
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap()
            .unwrap();
        drop(held_a);
        let result = only_agent(&ctx).await;
        assert_eq!(result.status(), AgentStatus::Finished);
        assert_eq!(result.conversation().fold_count() > 0, fold);
        assert_eq!(a.call_count(), 0);
        assert_eq!(b.call_count(), 1 + usize::from(fold));
    }
}

#[tokio::test]
async fn cancelled_generation_before_a_write_can_resume_with_a_new_or_repeated_reply() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Wait;
    #[async_trait::async_trait]
    impl Approver for Wait {
        async fn decide(&self, _: &ApprovalRequest) -> Decision {
            std::future::pending().await
        }
    }

    for (wait_for_slot, next_id) in [(true, "original"), (false, "new")] {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mut registry = ToolRegistry::new();
        registry.register(
            FnTool::new("write", "", move |_, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                ToolOutcome::text("ok")
            })
            .requiring_approval(),
        );
        let reply = |id: &str| Reply::tools(vec![ToolCall::new(id, "write", json!({}))]);
        let provider =
            MockProvider::with_script([reply("original"), reply(next_id), Reply::text("done")]);
        let ctx = world_with(
            provider.clone(),
            registry,
            ReactAgent::new("a", "").ask("go"),
        );
        let pool = ExecutionPool::new(1, 1, 1);
        let journal = Journal::new();
        ctx.insert_resource(pool.clone()).await;
        ctx.insert_resource(journal.clone()).await;
        let permit = pool.tool().await;
        let mut react = if wait_for_slot {
            React::new().with_approver(AlwaysApprove)
        } else {
            React::new().with_approver(Wait)
        };
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        assert_eq!(journal.len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        drop(run);
        drop(permit);
        React::new()
            .with_approver(AlwaysApprove)
            .run(ctx.clone())
            .await
            .unwrap();
        let agent = only_agent(&ctx).await;
        assert_eq!(agent.answer(), Some("done"), "{:?}", agent.error());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let (results, _) = journal.lookup_tools(&provider.requests()[0]).unwrap();
        assert_eq!(results[0].0.id, next_id);
    }
}

#[tokio::test]
async fn legacy_echo_journal_replays_both_the_response_and_tool_results() {
    use crate::agent::ReplayProvider;
    // 由 df80a347 的 EchoTool、MockProvider 和 Journal::to_bytes 生成。
    for (bytes, mixed) in [
        (
            include_bytes!("../../../tests/fixtures/echo-df80a347.json").as_slice(),
            false,
        ),
        (
            include_bytes!("../../../tests/fixtures/mixed-df80a347.json").as_slice(),
            true,
        ),
    ] {
        let journal = Journal::from_bytes(bytes).unwrap();
        let journal = Journal::from_bytes(&journal.to_bytes().unwrap()).unwrap();
        let mut registry = ToolRegistry::new();
        registry.register(EchoTool);
        if mixed {
            registry.register(
                FnTool::new("custom", "", |_, _| panic!("must replay")).with_parameters(
                    json!({"type":"object","properties":{},"additionalProperties":false}),
                ),
            );
            registry.register(
                FnTool::new("open", "", |_, _| panic!("must replay"))
                    .with_parameters(json!({"type":"object","properties":{}})),
            );
        }
        let mut world = World::new();
        world.insert_resource(registry);
        world.insert_resource(LlmService::from_provider(ReplayProvider::new(journal)));
        world.spawn_with((ReactAgent::new("scribe", "").ask("echo"),));
        let ctx = SystemContext::new(WorldHandle::new(world));
        React::new().run(ctx.clone()).await.unwrap();
        let agent = only_agent(&ctx).await;
        assert_eq!(agent.answer(), Some("recorded"), "{:?}", agent.error());
        assert_eq!(agent.spend().tool_calls, 1);
    }
}

#[tokio::test]
async fn full_steps_do_not_reserve_a_shared_model_permit_during_approval() {
    use tokio::sync::Semaphore;
    struct Wait {
        started: Arc<Semaphore>,
        resume: Arc<Semaphore>,
    }
    #[async_trait::async_trait]
    impl Approver for Wait {
        async fn decide(&self, _: &ApprovalRequest) -> Decision {
            self.started.add_permits(1);
            self.resume.acquire().await.unwrap().forget();
            Decision::Approved
        }
    }
    let pool = ExecutionPool::new(2, 1, 1);
    let mut world = World::new();
    let model = MockProvider::with_script((0..3).map(|_| Reply::tool("write", json!({}))));
    let mut registry = ToolRegistry::new();
    registry
        .register(FnTool::new("write", "", |_, _| ToolOutcome::text("ok")).requiring_approval());
    world.insert_resource(registry);
    world.insert_resource(LlmService::from_provider(model.clone()));
    world.insert_resource(pool.clone());
    for name in ["a", "b", "c"] {
        world.spawn_with((ReactAgent::new(name, "").with_model(name).ask("go"),));
    }
    let ctx = SystemContext::new(WorldHandle::new(world));
    let started = Arc::new(Semaphore::new(0));
    let resume = Arc::new(Semaphore::new(0));
    let mut react = React::new().with_steps(1).with_approver(Wait {
        started: started.clone(),
        resume: resume.clone(),
    });
    let mut first = Box::pin(react.run(ctx));
    tokio::select! {
        result = &mut first => panic!("unexpected completion: {result:?}"),
        permit = started.acquire_many(2) => permit.unwrap().forget(),
        _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("approvals never started"),
    }
    assert_eq!(model.call_count(), 2);
    let other = world_with(
        MockProvider::text("ready"),
        ToolRegistry::new(),
        ReactAgent::new("other", "").ask("go"),
    );
    other.insert_resource(pool).await;
    tokio::time::timeout(Duration::from_secs(1), React::new().run(other.clone()))
        .await
        .expect("a queued lane reserved the other world's model permit")
        .unwrap();
    assert_eq!(only_agent(&other).await.answer(), Some("ready"));
    resume.add_permits(3);
    tokio::time::timeout(Duration::from_secs(2), first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(model.call_count(), 3);
}

#[tokio::test]
async fn an_approval_cannot_follow_a_component_to_another_entity() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    for name in ["approved", "tail"] {
        let count = count.clone();
        let tool = FnTool::new(name, "", move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text("unexpected")
        });
        registry.register(if name == "approved" {
            tool.requiring_approval()
        } else {
            tool
        });
    }
    let provider = MockProvider::with_script([Reply::tools(vec![
        ToolCall::new("1", "approved", json!({})),
        ToolCall::new("2", "tail", json!({})),
    ])]);
    let ctx = world_with(provider, registry, ReactAgent::new("worker", "").ask("go"));
    let mut react = React::new();
    react.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|world| {
        let id = world.single::<ReactAgent>().unwrap();
        let mut worker = world.get::<ReactAgent>(id).unwrap().clone();
        assert!(worker.approve());
        world.despawn(id);
        assert_ne!(id, world.spawn_with((worker,)));
    })
    .await;
    react.run(ctx.clone()).await.unwrap();
    let agent = only_agent(&ctx).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(agent.status(), AgentStatus::Failed);
    assert!(agent.error().unwrap().contains("approval"));
}

#[tokio::test]
async fn queued_work_observes_repeated_model_changes_and_default_service_replacement() {
    for replace_service in [false, true] {
        let mut pool = ExecutionPool::new(1, 3, 1);
        let a = MockProvider::text("a").with_model("a");
        let b = MockProvider::text("b").with_model("b");
        let c = MockProvider::text("c").with_model("c");
        pool.register("a", LlmService::from_provider(a.clone()), 1);
        pool.register("b", LlmService::from_provider(b.clone()), 1);
        pool.register("c", LlmService::from_provider(c.clone()), 1);
        let _held_a = pool.model("a").await;
        let _held_b = pool.model("b").await;
        let agent = ReactAgent::new("worker", "").ask("go");
        let ctx = world_with(a.clone(), ToolRegistry::new(), agent);
        ctx.insert_resource(pool).await;
        let id = ctx.world.read().await.single::<ReactAgent>().unwrap();
        let mut react = React::new();
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        if replace_service {
            ctx.world
                .insert_resource(LlmService::from_provider(c.clone()))
                .await;
        } else {
            for name in ["b", "c"] {
                ctx.world
                    .with_component_mut::<ReactAgent, _>(id, |agent| {
                        agent.unwrap().model = Some(name.into());
                    })
                    .await;
                if name == "b" {
                    assert!(futures::poll!(&mut run).is_pending());
                }
            }
        }
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("a free route must wake the queue")
            .unwrap();
        assert_eq!(only_agent(&ctx).await.answer(), Some("c"));
        assert_eq!(a.call_count() + b.call_count(), 0);
        assert_eq!(c.call_count(), 1);
    }
}

#[tokio::test]
async fn queued_work_honors_an_added_or_shortened_deadline() {
    for initial in [
        Guardrails::new(),
        Guardrails::new().with_time_limit(Duration::from_secs(60)),
    ] {
        let provider = MockProvider::text("unexpected");
        let pool = ExecutionPool::new(1, 1, 1);
        let _held = pool.model("busy").await;
        let ctx = world_with(
            provider.clone(),
            ToolRegistry::new(),
            ReactAgent::new("worker", "")
                .with_guardrails(initial)
                .ask("go"),
        );
        ctx.insert_resource(pool).await;
        let id = ctx.world.read().await.single::<ReactAgent>().unwrap();
        let mut react = React::new();
        let mut run = Box::pin(react.run(ctx.clone()));
        assert!(futures::poll!(&mut run).is_pending());
        ctx.world
            .with_component_mut::<ReactAgent, _>(id, |agent| {
                agent.unwrap().guardrails =
                    Guardrails::new().with_time_limit(Duration::from_millis(80));
            })
            .await;
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .expect("new deadline did not wake the queue")
            .unwrap();
        assert!(only_agent(&ctx).await.error().unwrap().contains("time_ms"));
        assert_eq!(provider.call_count(), 0);
    }
}

#[tokio::test]
async fn a_locked_route_refresh_does_not_block_other_shards_or_their_deadlines() {
    let mut pool = ExecutionPool::new(1, 4, 1);
    let mut world = World::new();
    let mut agents = Vec::new();
    let mut held = Vec::new();
    for id in ["locked", "free", "limited"] {
        let model = MockProvider::text("finished").with_model(id);
        pool.register(id, LlmService::from_provider(model), 1);
        let limit = if id == "limited" {
            Guardrails::new().with_time_limit(Duration::from_millis(100))
        } else {
            Guardrails::new()
        };
        agents.push(
            world.spawn_with((ReactAgent::new(id, "")
                .with_model(id)
                .with_guardrails(limit)
                .ask("go"),)),
        );
        held.push(pool.model(id).await);
    }
    assert_ne!(Shard::of(agents[0]), Shard::of(agents[1]));
    assert_ne!(Shard::of(agents[0]), Shard::of(agents[2]));
    world.insert_resource(pool);
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut react = React::new();
    let mut run = Box::pin(react.run(ctx.clone()));
    assert!(futures::poll!(&mut run).is_pending());
    let mut view = ctx
        .world
        .view(&Access::write_shard::<ReactAgent>(Shard::of(agents[0])))
        .await;
    view.get_mut::<ReactAgent>(agents[0])
        .unwrap()
        .observe("editing");
    assert!(futures::poll!(&mut run).is_pending());
    drop(held.remove(1));
    let check = async {
        loop {
            let done = ctx
                .world
                .with_component::<ReactAgent, _>(agents[1], |a| {
                    a.unwrap().status() == AgentStatus::Finished
                })
                .await;
            let expired = ctx
                .world
                .with_component::<ReactAgent, _>(agents[2], |a| {
                    a.unwrap().error().is_some_and(|e| e.contains("time_ms"))
                })
                .await;
            if done && expired {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        result = &mut run => panic!("unexpected completion: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(1), check) => result.expect("unrelated shard was stalled"),
    }
    drop(view);
    drop(held);
    tokio::time::timeout(Duration::from_secs(1), run)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn stop_releases_a_blocked_route_read_before_writing_all_agents() {
    let pool = ExecutionPool::new(1, 1, 1);
    let _held = pool.model("busy").await;
    let ctx = world_with(
        MockProvider::text("unexpected"),
        ToolRegistry::new(),
        ReactAgent::new("a", "").ask("go"),
    );
    ctx.insert_resource(pool).await;
    let id = ctx.world.read().await.single::<ReactAgent>().unwrap();
    let mut react = React::new();
    let mut run = Box::pin(react.run(ctx.clone()));
    assert!(futures::poll!(&mut run).is_pending());
    let mut view = ctx
        .world
        .view(&Access::write_shard::<ReactAgent>(Shard::of(id)))
        .await;
    view.get_mut::<ReactAgent>(id).unwrap().observe("changed");
    assert!(futures::poll!(&mut run).is_pending());
    ctx.stop_token().stop("stop during refresh");
    assert!(futures::poll!(&mut run).is_pending());
    drop(view);
    tokio::time::timeout(Duration::from_secs(1), run)
        .await
        .expect("stale reader blocked shutdown")
        .unwrap();
    assert!(only_agent(&ctx).await.error().unwrap().contains("stopped"));
}

#[tokio::test]
async fn an_edit_of_a_shard_neighbor_cannot_consume_the_only_step() {
    let mut pool = ExecutionPool::new(1, 3, 1);
    let mut world = World::new();
    let free = MockProvider::text("ready");
    pool.register(
        "locked",
        LlmService::from_provider(MockProvider::text("released")),
        1,
    );
    pool.register("free", LlmService::from_provider(free.clone()), 1);
    let held_a = pool.model("locked").await;
    let held_b = pool.model("free").await;
    let a = world.spawn_with((ReactAgent::new("a", "").with_model("locked").ask("go"),));
    world.spawn_with((ReactAgent::new("b", "").with_model("free").ask("go"),));
    world.spawn_many(Shard::COUNT - 2);
    let other = world.spawn_with((ReactAgent::new("other", ""),));
    assert_eq!(Shard::of(a), Shard::of(other));
    world.insert_resource(pool);
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut react = React::new();
    let mut run = Box::pin(react.run(ctx.clone()));
    assert!(futures::poll!(&mut run).is_pending());
    let mut view = ctx
        .world
        .view(&Access::write_shard::<ReactAgent>(Shard::of(other)))
        .await;
    view.get_mut::<ReactAgent>(other)
        .unwrap()
        .observe("editing");
    drop(held_a);
    assert!(futures::poll!(&mut run).is_pending());
    drop(held_b);
    tokio::select! {
        result = &mut run => panic!("unexpected completion: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(1), async {
            while free.call_count() == 0 { tokio::task::yield_now().await; }
        }) => result.expect("unrelated model could not run"),
    }
    drop(view);
    tokio::time::timeout(Duration::from_secs(1), run)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn resident_names_cannot_shadow_generated_graph_correlations() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (run, attempt, name) in [
        (0, 0, "child/job"),
        (0, 0, "graph/0/0/child/job"),
        (0, 1, "retry/1/child/job"),
        (1, 0, "graph/1/0/child/job"),
    ] {
        let count = Arc::new(AtomicUsize::new(0));
        let invoked = count.clone();
        let mut tools = ToolRegistry::new();
        tools.register(FnTool::new("sample", "", move |_, _| {
            invoked.fetch_add(1, Ordering::SeqCst);
            ToolOutcome::text("same")
        }));
        let reply = Reply::tools(vec![ToolCall::new("1", "sample", json!({}))]);
        let model = MockProvider::with_script([reply.clone(), reply]);
        let ctx = world_with(model.clone(), tools, ReactAgent::new(name, "").ask("go"));
        ctx.insert_resource(Journal::new()).await;
        let mut react = React::new().with_steps(1);
        react.run(ctx.clone()).await.unwrap();
        ctx.with_world_mut(|world| {
            let old = world.single::<ReactAgent>().unwrap();
            world.despawn(old);
            let mut child = ReactAgent::new("child/job", "").ask("go");
            child.assign_graph_node("job", run, attempt, true);
            world.spawn_with((child,));
        })
        .await;
        react.run(ctx.clone()).await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2, "{name}");
        let requests = model.requests();
        assert_ne!(requests[0].correlation, requests[1].correlation);
    }
}

#[test]
fn unversioned_recordings_keep_reserved_names_and_first_graph_results_distinct() {
    let old = Journal::new();
    let request = |name: &str| {
        GenerationRequest::new("")
            .with_user("go")
            .with_correlation(name, 0)
    };
    let names = [
        "agent/a",
        "agent/agent/a",
        "graph/0/0/child/job",
        "retry/a",
        "child/job",
    ];
    for name in names {
        let input = request(name);
        old.record(&input, &GenerationResponse::text(name)).unwrap();
        old.record_tools(
            &input,
            vec![(
                ToolCall::new("1", "sample", json!({})),
                ToolOutcome::text(name),
            )],
            0,
        )
        .unwrap();
    }
    let mut data: Value = serde_json::from_slice(&old.to_bytes().unwrap()).unwrap();
    data.as_object_mut().unwrap().remove("correlation_version");
    data.as_object_mut().unwrap().remove("descriptor_version");
    let loaded = Journal::from_bytes(&serde_json::to_vec(&data).unwrap()).unwrap();
    for journal in [
        loaded.clone(),
        Journal::from_bytes(&loaded.to_bytes().unwrap()).unwrap(),
    ] {
        for name in names {
            let mut agent = ReactAgent::new(name, "");
            if name == "child/job" {
                agent.assign_graph_node("job", 0, 0, true);
            }
            let req = request(&agent.correlation_name());
            assert_eq!(journal.lookup(&req).unwrap().content, name);
            assert_eq!(journal.lookup_tools(&req).unwrap().0[0].1.text, name);
        }
    }
}

#[tokio::test]
async fn all_queued_tools_keep_their_identity_across_multiple_manual_approvals() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    for approve in [false, true] {
        let replacement_calls = Arc::new(AtomicUsize::new(0));
        let mut tools = ToolRegistry::new();
        for name in ["first", "second", "last"] {
            tools.register(
                FnTool::new(name, "", |_, _| ToolOutcome::text("ok")).requiring_approval(),
            );
        }
        let model = MockProvider::with_script([
            Reply::tools(vec![
                ToolCall::new("1", "first", json!({})),
                ToolCall::new("2", "second", json!({})),
                ToolCall::new("3", "last", json!({})),
                ToolCall::new("4", "missing", json!({})),
            ]),
            Reply::text("done"),
        ]);
        let ctx = world_with(
            model.clone(),
            tools,
            ReactAgent::new("worker", "").ask("go"),
        );
        let journal = Journal::new();
        ctx.insert_resource(journal.clone()).await;
        let mut react = React::new();
        react.run(ctx.clone()).await.unwrap();
        ctx.with_world_mut(|world| {
            for name in ["last", "missing"] {
                let calls = replacement_calls.clone();
                world
                    .resource_mut::<ToolRegistry>()
                    .unwrap()
                    .register(FnTool::new(name, "", move |_, _| {
                        calls.fetch_add(1, SeqCst);
                        ToolOutcome::text("unauthorized")
                    }));
            }
            let id = world.single::<ReactAgent>().unwrap();
            let worker = world.get_mut::<ReactAgent>(id).unwrap();
            assert!(if approve {
                worker.approve()
            } else {
                worker.reject("no")
            });
        })
        .await;
        react.run(ctx.clone()).await.unwrap();
        ctx.with_world_mut(|world| {
            let id = world.single::<ReactAgent>().unwrap();
            let worker = world.get_mut::<ReactAgent>(id).unwrap();
            assert_eq!(worker.awaiting().unwrap().tool(), "second");
            assert!(worker.approve());
        })
        .await;
        react.run(ctx.clone()).await.unwrap();
        let worker = only_agent(&ctx).await;
        assert_eq!(worker.answer(), Some("done"));
        assert_eq!(replacement_calls.load(SeqCst), 0);
        let (results, denied) = journal.lookup_tools(&model.requests()[0]).unwrap();
        assert_eq!(denied, if approve { 2 } else { 3 });
        assert!(results[1].1.ok);
        assert!(results[2..].iter().all(|(_, result)| result.is_refused()));
    }
}

#[test]
fn terminal_agents_stop_the_clock_and_restart_for_a_fresh_task() {
    for status in ["text", "parsed", "failure"] {
        let mut agent = ReactAgent::new("worker", "").ask("first");
        agent.previous_elapsed = Duration::from_secs(10);
        match status {
            "text" => agent.finish("done"),
            "parsed" => agent.finish_parsed("{}".into(), json!({})),
            _ => agent.fail_with("failure"),
        }
        let elapsed = agent.elapsed();
        assert!(elapsed >= Duration::from_secs(10));
        assert!(agent.started.is_none());
        assert_eq!(agent.elapsed(), elapsed);
        agent.push_question("next");
        assert!(agent.started.is_some());
        assert_eq!(agent.previous_elapsed, Duration::ZERO);
    }
}

#[tokio::test]
async fn writeback_and_tool_intents_progress_while_observer_and_graph_are_shared() {
    use crate::{GraphDriver, GraphTask};
    let mut world = World::new();
    let entity = world.spawn_with((ReactAgent::new("worker", ""),));
    let mut graph = TaskGraph::default();
    graph.add(GraphTask::new("job", "worker", "go")).unwrap();
    world.insert_resource(graph);
    world.insert_resource(Work::new());
    world.insert_resource(Observer::new().with_retention(3));
    world.insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
        "write",
        json!({}),
        "done",
    )));
    let mut tools = ToolRegistry::new();
    tools.register(FnTool::new("write", "", |_, _| ToolOutcome::text("saved")));
    world.insert_resource(tools);
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut driver = GraphDriver;
    driver.run(ctx.clone()).await.unwrap();
    let shared = ctx
        .world
        .view(&Access::read_resource::<Observer>().and_read_resource::<TaskGraph>())
        .await;
    let mut react = React::new();
    let mut run = Box::pin(react.run(ctx.clone()));
    let completed = async {
        loop {
            if ctx
                .world
                .with_component::<ReactAgent, _>(entity, |agent| {
                    agent.unwrap().answer() == Some("done")
                })
                .await
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        result = &mut run => panic!("publication must wait for the observer view: {result:?}"),
        _ = completed => (),
        _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("global resource blocked a shard write"),
    }
    assert_eq!(
        shared
            .resource::<Observer>()
            .unwrap()
            .snapshot()
            .model_calls,
        0
    );
    drop(shared);
    run.await.unwrap();
    driver.run(ctx.clone()).await.unwrap();
    let world = ctx.world.read().await;
    assert_eq!(
        world.resource::<TaskGraph>().unwrap().state("job"),
        Some(&crate::TaskState::Finished("done".into()))
    );
    let observer = world.resource::<Observer>().unwrap();
    assert_eq!(observer.snapshot().model_calls, 2);
    assert_eq!(observer.snapshot().tool_calls, 1);
    assert_eq!(observer.snapshot().agent_events, 1);
    assert_eq!(observer.len(), 3);
    assert!(
        observer
            .events()
            .windows(2)
            .all(|w| w[0].seq + 1 == w[1].seq)
    );
}

#[tokio::test]
async fn cancelled_publication_preserves_completed_events_exactly_once() {
    let ctx = world_with(
        MockProvider::text("ok"),
        ToolRegistry::new(),
        ReactAgent::new("worker", "").ask("go"),
    );
    ctx.insert_resource(Observer::new()).await;
    let held = ctx.world.view(&Access::read_resource::<Observer>()).await;
    let mut react = React::new();
    let mut run = Box::pin(react.run(ctx.clone()));
    assert!(futures::poll!(&mut run).is_pending());
    drop(run);
    drop(held);
    assert_eq!(only_agent(&ctx).await.answer(), Some("ok"));
    ctx.world
        .with_resource_or_default::<Observer, _>(|observer| {
            observer.note("next", "after cancellation");
            observer.flush();
            assert_eq!(observer.snapshot().model_calls, 1);
            assert_eq!(observer.snapshot().agent_events, 1);
            assert_eq!(observer.len(), 3);
            assert!(matches!(
                observer.events().last().unwrap().kind,
                EventKind::Note { .. }
            ));
        })
        .await;
}

#[test]
fn independent_agent_writebacks_share_no_exclusive_resources() {
    let a = agent_access(Entity::from_raw(0, 0));
    let b = agent_access(Entity::from_raw(1, 0));
    for left in [
        &a.writeback,
        &a.begin_effect,
        &a.commit_effect,
        &a.fold_writeback,
    ] {
        for right in [
            &b.writeback,
            &b.begin_effect,
            &b.commit_effect,
            &b.fold_writeback,
        ] {
            assert!(!left.conflicts(right));
        }
        assert!(!left.conflicts(&Access::write_resource::<Observer>()));
    }
    assert!(
        a.commit_effect
            .conflicts(&Access::write_resource::<TaskGraph>())
    );
}

#[test]
fn child_inherits_the_output_limit_without_sharing_the_session() {
    let parent = ReactAgent::new("parent", "")
        .with_output_limit(64.try_into().unwrap())
        .ask("private");
    let child = parent.child("child");
    assert!(child.conversation().is_empty());
    assert_eq!(
        child.build_request(vec![]).params.max_output_tokens,
        Some(64)
    );
}

#[tokio::test]
async fn incomplete_generation_never_dispatches_or_creates_a_success() {
    use crate::agent_llm::FinishReason;
    for reason in [
        FinishReason::Length,
        FinishReason::ContentFilter,
        FinishReason::Aborted,
        FinishReason::Stop,
    ] {
        let mut response = GenerationResponse::text("  ");
        if reason != FinishReason::Stop {
            response =
                response.with_tool_calls(vec![ToolCall::new("1", "echo", json!({"text":"bad"}))]);
        }
        response.finish_reason = Some(reason);
        response.usage = crate::agent_llm::TokenUsage::new(7, 11);
        let mut registry = ToolRegistry::new();
        registry.register(EchoTool);
        let agent = ReactAgent::new("w", "")
            .with_output_limit(1024.try_into().unwrap())
            .ask("q");
        assert_eq!(
            agent.build_request(vec![]).params.max_output_tokens,
            Some(1024)
        );
        let ctx = world_with(
            MockProvider::with_script([Reply::Response(response)]),
            registry,
            agent,
        );
        ctx.world.write().await.insert_resource(Observer::new());
        React::new().run(ctx.clone()).await.unwrap();
        let observer = ctx
            .world
            .read()
            .await
            .resource::<Observer>()
            .unwrap()
            .clone();
        assert!(observer.events().iter().any(|e| matches!(
            &e.kind, EventKind::Model {
                input_tokens: 7, output_tokens: 11, failed: true, model, ..
            } if !model.is_empty()
        )));
        let a = only_agent(&ctx).await;
        assert_eq!(a.status(), AgentStatus::Failed);
        assert_eq!(a.spend().tool_calls, 0);
        assert_eq!(a.turns(), 1);
        assert!(a.answer().is_none());
    }
}

#[tokio::test]
async fn managed_cancellation_discards_the_approval_and_prevents_redispatch() {
    use crate::{AgentRuntime, GraphTask, Learning, TaskGraph, TaskState, WorkerProfile};
    let provider =
        MockProvider::with_script([Reply::tool("write", json!({})), Reply::text("retried")]);
    let mut registry = ToolRegistry::new();
    registry
        .register(FnTool::new("write", "", |_, _| ToolOutcome::text("ok")).requiring_approval());
    let mut builder =
        AgentRuntime::configure(LlmService::from_provider(provider.clone()), registry);
    let id = builder
        .register(
            ReactAgent::new("primary", ""),
            Learning::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    builder
        .register(
            ReactAgent::new("spare", ""),
            Learning::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let mut graph = TaskGraph::default();
    graph
        .add(
            GraphTask::new("job", "primary", "write")
                .retries(1)
                .fallback("spare"),
        )
        .unwrap();
    let mut rt = builder.task_graph(graph).build().await.unwrap();
    let journal = Journal::new();
    rt.app_mut().insert_resource(journal.clone());
    rt.run(4).await.unwrap();
    let agent = rt.app().world().get::<ReactAgent>(id).unwrap();
    let pending = agent.awaiting().unwrap();
    let key = approval_key(
        &agent.correlation_name(),
        pending.turn as usize,
        &pending.call.id,
    );
    assert!(journal.pending_approval(&key).is_some());
    assert!(rt.cancel(id));
    assert!(!rt.cancel(id));
    assert!(journal.pending_approval(&key).is_none());
    rt.run(5).await.unwrap();
    assert_eq!(provider.call_count(), 1);
    assert_eq!(
        rt.app()
            .world()
            .resource::<TaskGraph>()
            .unwrap()
            .state("job"),
        Some(&TaskState::Failed("cancelled by host".into()))
    );
    rt.submit(id, "fresh").unwrap();
    assert!(
        !rt.app()
            .world()
            .get::<ReactAgent>(id)
            .unwrap()
            .host_cancelled()
    );
}
