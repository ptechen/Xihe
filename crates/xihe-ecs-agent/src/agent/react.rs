//! ReAct 循环：推理、行动、观察——直到一个回答或一个限额。
//!
//! 一个智能体是携带 [`ReactAgent`] 组件的实体。该组件拥有对话、
//! 计数器与结果；[`React`] 是一个 [`crate::ecs_schedule::System`]，读取这些
//! 组件、调用提供方、运行工具并把结果写回。组件中没有任何东西
//! 与外部世界对话，这正是智能体可回放的原因：把一个
//! [`crate::agent_llm::MockProvider`] 指向它，
//! 同样的转录就会出来。
//!
//! # 锁纪律
//!
//! [`React`] 读取本轮所需的组件和资源后释放所有守卫，再等待提供方或工具。
//! 得到结果后仅借用写回所需的列，
//! 应用时检查它正写入的智能体就是它当初规划的那个（相同轮计数、
//! 相同状态）。若期间有别的任何东西移动了该智能体，步骤被丢弃，
//! 而非应用到过期状态。
//!
//! # 运行一个
//!
//! ```
//! use serde_json::json;
//! use xihe::agent::{LlmService, React, ReactAgent, ToolRegistry, EchoTool};
//! use xihe::ecs_core::World;
//! use xihe::agent_llm::{MockProvider, Reply};
//! use xihe::ecs_schedule::{System, SystemContext, WorldHandle};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let mut world = World::new();
//! let mut registry = ToolRegistry::default();
//! registry.register(EchoTool);
//! world.insert_resource(registry);
//! world.insert_resource(LlmService::from_provider(MockProvider::with_script([
//!     Reply::tool("echo", json!({"text": "hello"})),
//!     Reply::text("echoed hello"),
//! ])));
//! world.spawn_with((ReactAgent::new("scribe", "answer briefly").ask("say hello"),));
//!
//! let ctx = SystemContext::new(WorldHandle::new(world));
//! React::new().run(ctx.clone()).await?;
//!
//! let world = ctx.world.read().await;
//! let agent = world
//!     .single::<ReactAgent>()
//!     .and_then(|entity| world.get::<ReactAgent>(entity));
//! assert_eq!(agent.expect("an agent").answer(), Some("echoed hello"));
//! # Ok(())
//! # }
//! # tokio::runtime::Builder::new_current_thread()
//! #     .enable_all().build().unwrap().block_on(async { run().await.unwrap(); });
//! ```

mod execution;
mod folding;
mod generation;
mod outcome;
mod planning;
mod scheduling;
#[cfg(feature = "persist")]
pub(crate) mod snapshot;

use super::ExecutionPool;
use crate::agent::pool::ModelPermit;
use execution::{BatchProgress, Calls};
use folding::fold_one;
use outcome::apply;
use planning::plan_one;
use std::collections::HashMap;
use std::fmt::{self, Display, Formatter};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::agent_llm::{
    ChatClient, ChatMessage, GenerationRequest, GenerationResponse, StreamChunk, ToolCall,
    ToolDescriptor,
};
use crate::agent_memory::{ConversationWindow, HeuristicSummariser, Speaker, Summariser, Turn};
use crate::agent_observer::{EventKind, Observer};
use crate::ecs_core::{Entity, Shard};
use crate::ecs_schedule::{Access, SysResult, System, SystemContext, Work};
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use serde_json::Value;
use std::sync::LazyLock;

use crate::agent::error::AgentError;
use crate::agent::guardrail::{Guardrails, Spend};
use crate::agent::hitl::{ApprovalRequest, Approver, Decision};
use crate::agent::llm::LlmService;
use crate::agent::memory::MemoryService;
use crate::agent::output::ResponseFormat;
use crate::agent::replay::{Journal, approval_key};
use crate::agent::tool::{ToolContext, ToolOutcome, ToolRegistry};

// 按操作借用列。规划、调度与写回之间不保留守卫。
static ROUTING: LazyLock<Access> =
    LazyLock::new(|| Access::read_component::<ReactAgent>().and_read_resource::<LlmService>());
static PLANNING: LazyLock<Access> = LazyLock::new(|| {
    ROUTING
        .clone()
        .and_read_resource::<ToolRegistry>()
        .and_read_resource::<MemoryService>()
        .and_read_resource::<Journal>()
});
static AGENT_EVENTS: LazyLock<Access> =
    LazyLock::new(|| Access::write_component::<ReactAgent>().and_write_resource::<Observer>());
static WRITEBACK: LazyLock<Access> = LazyLock::new(|| {
    AGENT_EVENTS
        .clone()
        .and_read_resource::<ExecutionPool>()
        .and_read_resource::<Journal>()
        .and_read_resource::<LlmService>()
});

// 每轮直接复用对应分片的访问声明，避免为每个智能体重复构建类型集合。
struct AgentAccess {
    routing: Access,
    planning: Access,
    writeback: Access,
    folding: Access,
    events: Access,
}

fn agent_access(entity: Entity) -> &'static AgentAccess {
    static SHARDS: LazyLock<Vec<AgentAccess>> = LazyLock::new(|| {
        Shard::all()
            .map(|shard| AgentAccess {
                routing: ROUTING.on_shard(shard),
                planning: PLANNING.on_shard(shard),
                writeback: WRITEBACK.on_shard(shard),
                folding: ROUTING.on_shard(shard).and_read_resource::<Journal>(),
                events: AGENT_EVENTS.on_shard(shard),
            })
            .collect()
    });
    &SHARDS[Shard::of(entity).index()]
}

fn interrupted_tool() -> AgentError {
    AgentError::config(
        "tool execution interrupted before the result was saved; verify its effects before retrying",
    )
}

#[derive(Clone)]
enum StreamSink {
    Legacy(tokio::sync::mpsc::UnboundedSender<StreamChunk>),
    Bounded(tokio::sync::mpsc::Sender<StreamChunk>),
}

impl StreamSink {
    async fn send(&self, chunk: StreamChunk) {
        match self {
            Self::Legacy(tx) => {
                let _ = tx.send(chunk);
            }
            Self::Bounded(tx) => {
                let _ = tx.send(chunk).await;
            }
        }
    }
}

/// 智能体在其任务中所处的位置。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum AgentStatus {
    /// 尚未向它请求任何事。
    #[default]
    Idle,
    /// 循环欠该智能体一次模型调用、一次工具运行，或两者。
    Working,
    /// 一个工具正在等待人；见 [`ReactAgent::awaiting`]。
    AwaitingApproval,
    /// 任务以一个回答结束。
    Finished,
    /// 任务没有回答就结束。
    Failed,
}

impl AgentStatus {
    /// 循环是否会不再管这个智能体。
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Failed)
    }

    /// 循环是否仍可对这个智能体行动。
    pub fn is_open(self) -> bool {
        !self.is_terminal()
    }

    /// 用于日志与指标的稳定小写名字。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Finished => "finished",
            Self::Failed => "failed",
        }
    }
}

impl Display for AgentStatus {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// 运行时唯一标识。恢复时先核对快照内的任务图，再映射到当前进程的新编号。
fn next_task_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct TaskKey {
    entity: Entity,
    id: u64,
}

/// 一个 ReAct 智能体携带的一切。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "persist", serde(remote = "Self"))]
pub struct ReactAgent {
    name: String,
    #[cfg_attr(feature = "persist", serde(default))]
    task_id: u64,
    #[cfg_attr(feature = "persist", serde(default))]
    attempt: usize,
    instructions: String,
    model: Option<String>,
    #[cfg_attr(feature = "persist", serde(skip))]
    service: Option<LlmService>,
    status: AgentStatus,
    conversation: ConversationWindow,
    guardrails: Guardrails,
    spend: Spend,
    #[cfg_attr(feature = "persist", serde(skip))]
    started: Option<Instant>,
    previous_elapsed: Duration,
    answer: Option<String>,
    parsed: Option<Value>,
    error: Option<String>,
    format: ResponseFormat,
    repairs_left: usize,
    awaiting: Option<ApprovalRequest>,
    #[cfg_attr(feature = "persist", serde(skip))]
    decision: Option<Decision>,
    tool_errors: usize,
    // 有副作用的工具开始后、结果写回前取消驱动器时，不得自动重放该步骤。
    effect_pending: bool,
    // 失败时仍有未确认的副作用。保留到任务图采集结果或启动新任务。
    #[cfg_attr(feature = "persist", serde(default))]
    effect_interrupted: bool,
}

impl ReactAgent {
    /// 一个空闲智能体，以 `instructions` 作为其常驻系统提示词。
    pub fn new(name: impl Into<String>, instructions: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            task_id: 0,
            attempt: 0,
            instructions: instructions.into(),
            model: None,
            service: None,
            status: AgentStatus::Idle,
            conversation: ConversationWindow::new(),
            guardrails: Guardrails::new(),
            spend: Spend::default(),
            started: None,
            previous_elapsed: Duration::ZERO,
            answer: None,
            parsed: None,
            error: None,
            format: ResponseFormat::Text,
            repairs_left: 0,
            awaiting: None,
            decision: None,
            tool_errors: 0,
            effect_pending: false,
            effect_interrupted: false,
        }
    }

    /// 派生独立会话。只继承角色、模型、输出格式和权限预算，不复制对话和审批。
    pub fn child(&self, name: impl Into<String>) -> Self {
        let mut child = Self::new(name, self.instructions.clone());
        child.service = self.service.clone();
        child.model = self.model.clone();
        child.guardrails = self.guardrails.clone();
        child.format = self.format.clone();
        child
    }

    pub(crate) fn with_attempt(mut self, attempt: usize) -> Self {
        self.attempt = attempt;
        self
    }

    // 重建子智能体时轮号从零开始。只区分日志身份，工具和外部绑定仍使用原名。
    fn correlation_name(&self) -> String {
        if self.attempt == 0 {
            self.name.clone()
        } else {
            format!("retry/{}/{}", self.attempt, self.name)
        }
    }

    /// 请求一个不同于服务默认的模型。
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// 自带一个提供方客户端，覆盖世界默认的 [`LlmService`]。
    ///
    /// 多提供方基础架构：每个智能体可绑不同厂商/endpoint/重试策略，
    /// 世界默认只是不自带客户端者的回退。模型名仍可由 [`Self::with_model`]
    /// 在此提供方内进一步覆盖。
    #[must_use]
    pub fn with_service(mut self, service: LlmService) -> Self {
        self.service = Some(service);
        self
    }

    fn resolve_service(&self, world: &crate::World, pool: &ExecutionPool) -> Option<LlmService> {
        self.service
            .clone()
            .or_else(|| pool.service(self.model.as_deref()))
            .or_else(|| LlmService::from_world(world))
    }

    /// 替换上限。
    #[must_use]
    pub fn with_guardrails(mut self, guardrails: Guardrails) -> Self {
        self.guardrails = guardrails;
        self
    }

    /// 要求最终回答匹配 `format`。
    #[must_use]
    pub fn with_format(mut self, format: ResponseFormat) -> Self {
        self.repairs_left = format.repairs();
        self.format = format;
        self
    }

    /// 替换对话窗口，例如更改其 token 预算。
    #[must_use]
    pub fn with_window(mut self, conversation: ConversationWindow) -> Self {
        self.conversation = conversation;
        self
    }

    /// 问智能体某事，若上一个任务已结束则开始一个新任务。
    #[must_use]
    pub fn ask(mut self, question: impl Into<String>) -> Self {
        self.begin();
        self.conversation.push_user(question);
        self.status = AgentStatus::Working;
        self
    }

    /// 排入一个问题，而不推进构建器链。
    pub fn push_question(&mut self, question: impl Into<String>) {
        self.begin();
        self.conversation.push_user(question);
        self.status = AgentStatus::Working;
    }

    /// 追加模型在回答前应看到的内容。
    pub fn observe(&mut self, content: impl Into<String>) {
        self.conversation.push_user(content);
    }

    /// 清零计数器并启动时钟，除非一个任务仍未结。
    fn begin(&mut self) {
        let fresh = self.status.is_terminal() || self.status == AgentStatus::Idle;
        if fresh {
            self.task_id = next_task_id();
            self.spend = Spend::default();
            self.previous_elapsed = Duration::ZERO;
            self.answer = None;
            self.parsed = None;
            self.error = None;
            self.awaiting = None;
            self.decision = None;
            self.tool_errors = 0;
            self.effect_pending = false;
            self.effect_interrupted = false;
            self.repairs_left = self.format.repairs();
            self.started = Some(Instant::now());
        } else if self.started.is_none() {
            self.started = Some(Instant::now());
        }
    }

    pub(crate) fn task_id(&self) -> u64 {
        self.task_id
    }

    pub(crate) fn interrupted_effect(&self) -> bool {
        self.effect_interrupted
    }

    /// 智能体的名字。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 循环所处的位置。
    pub fn status(&self) -> AgentStatus {
        self.status
    }

    /// 最终回答，一旦任务完成。
    pub fn answer(&self) -> Option<&str> {
        self.answer.as_deref()
    }

    /// 解析为 JSON 的回答，当格式要求一个时。
    pub fn structured(&self) -> Option<&Value> {
        self.parsed.as_ref()
    }

    /// 任务为何失败。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 迄今花费的模型调用。
    pub fn turns(&self) -> usize {
        self.spend.turns
    }

    /// 智能体已花费什么。
    pub fn spend(&self) -> Spend {
        self.spend
    }

    /// 生效的上限。
    pub fn guardrails(&self) -> &Guardrails {
        &self.guardrails
    }

    /// 生效的回答格式。
    pub fn format(&self) -> &ResponseFormat {
        &self.format
    }

    /// 智能体据以工作的转录。
    pub fn conversation(&self) -> &ConversationWindow {
        &self.conversation
    }

    /// 可变的转录，供直接播种或裁剪它的调用者。
    pub fn conversation_mut(&mut self) -> &mut ConversationWindow {
        &mut self.conversation
    }

    /// 循环挂起时，正在等待人的请求。
    pub fn awaiting(&self) -> Option<&ApprovalRequest> {
        self.awaiting.as_ref()
    }

    /// 模型做出、正在等待人的那次调用。
    pub fn pending_call(&self) -> Option<&ToolCall> {
        match self.awaiting.as_ref() {
            Some(request) => Some(&request.call),
            None => None,
        }
    }

    /// 当前任务花费的墙钟时间。
    pub fn elapsed(&self) -> Duration {
        self.started
            .map_or(Duration::ZERO, |started| started.elapsed())
            .saturating_add(self.previous_elapsed)
    }

    /// 返回时失败的工具调用。
    pub fn tool_errors(&self) -> usize {
        self.tool_errors
    }

    /// 畸形回答剩余的修复机会。
    pub fn repairs_left(&self) -> usize {
        self.repairs_left
    }

    /// 用于日志的一行摘要。
    pub fn summary(&self) -> String {
        format!(
            "{}: {} turns={}, tools={}",
            self.name, self.status, self.spend.turns, self.spend.tool_calls
        )
    }

    /// 实际发送的系统提示词：指令加上回答格式。
    pub fn system_text(&self) -> String {
        match self.format.instruction() {
            Some(extra) if !self.instructions.is_empty() => {
                format!("{}\n{extra}", self.instructions)
            }
            Some(extra) => extra,
            None => self.instructions.clone(),
        }
    }

    /// 是否欠一次模型调用：说了某事而模型尚未回答。
    pub fn awaits_model(&self) -> bool {
        if self.status != AgentStatus::Working {
            return false;
        }
        self.conversation
            .turns()
            .last()
            .is_some_and(|turn| matches!(turn.speaker, Speaker::User | Speaker::Tool))
    }

    /// 循环是否挂起在一个人类此后已回答的调用上。
    pub fn has_decision(&self) -> bool {
        self.status == AgentStatus::AwaitingApproval && self.decision.is_some()
    }

    /// 批准挂起的调用；无挂起或已开始执行时为 `false`。
    pub fn approve(&mut self) -> bool {
        self.decide(Decision::Approved)
    }

    /// 以 `reason` 拒绝挂起的调用；无挂起或已开始执行时为 `false`。
    pub fn reject(&mut self, reason: impl Into<String>) -> bool {
        self.decide(Decision::reject(reason))
    }

    fn decide(&mut self, decision: Decision) -> bool {
        if self.awaiting.is_none() || self.effect_pending {
            return false;
        }
        self.decision = Some(decision);
        true
    }

    /// 给定提供的工具，下一次模型调用的请求。
    pub fn build_request(&self, descriptors: Vec<ToolDescriptor>) -> GenerationRequest {
        let mut messages = Vec::with_capacity(self.conversation.turns().len() + 1);
        let system = self.system_text();
        if !system.is_empty() {
            messages.push(ChatMessage::system(system));
        }
        messages.extend(self.conversation.as_messages());
        GenerationRequest::new(self.model.clone().unwrap_or_default())
            .with_messages(messages)
            .with_tools(descriptors)
    }

    /// 计费一次模型调用并追加其回答，把调用记录为转录所需的文本。
    fn record_response(&mut self, response: &GenerationResponse) {
        self.spend.record_response(response);
        let content = if response.content.trim().is_empty() {
            if response.tool_calls.is_empty() {
                String::new()
            } else {
                let names = response
                    .tool_calls
                    .iter()
                    .map(|call| call.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("(calling tools: {names})")
            }
        } else {
            response.content.clone()
        };
        if !content.is_empty() {
            self.conversation
                .push(Turn::assistant(content).with_tool_calls(response.tool_calls.clone()));
        }
    }

    /// 追加一个工具结果，无论工具运行了还是拒绝了。
    pub fn record_tool_result(&mut self, call: &ToolCall, outcome: &ToolOutcome) {
        if !outcome.is_refused() {
            if !outcome.ok {
                self.tool_errors += 1;
            }
            self.spend.record_tool_call();
        }
        let text = clamp_tool_output(
            &outcome.transcript_text(),
            self.guardrails.max_tool_output_chars,
        );
        self.conversation.push(Turn::tool(call.id.clone(), text));
    }

    /// 接受一个模型回答为最终答案，当格式要求时解析它。
    pub fn finish(&mut self, answer: impl Into<String>) {
        self.finish_text(answer.into());
    }

    fn finish_text(&mut self, answer: String) {
        self.status = AgentStatus::Finished;
        self.parsed = match &self.format {
            ResponseFormat::Text => None,
            ResponseFormat::Json { .. } => serde_json::from_str(&answer).ok(),
        };
        self.answer = Some(answer);
        self.awaiting = None;
        self.decision = None;
    }

    /// 接受一个已被解析的模型回答。
    fn finish_parsed(&mut self, answer: String, value: Value) {
        self.status = AgentStatus::Finished;
        self.answer = Some(answer);
        self.parsed = Some(value);
        self.awaiting = None;
        self.decision = None;
    }

    /// 以调用者可读的原因停止任务。
    pub fn fail(&mut self, error: &AgentError) {
        self.fail_with(error.to_string());
    }

    /// 以一条不是 [`AgentError`] 的消息停止任务。
    pub fn fail_with(&mut self, message: impl Into<String>) {
        self.status = AgentStatus::Failed;
        self.effect_interrupted |= std::mem::take(&mut self.effect_pending);
        self.error = Some(message.into());
        // 助手已宣告整批调用。只补齐缺少的结果，既不重复已完成的调用，
        // 也不把中断当成执行成功或确认未执行。
        if let Some(pending) = self.awaiting.take() {
            for call in std::iter::once(pending.call).chain(pending.remaining) {
                self.record_missing_tool(call);
            }
        }
        self.decision = None;
    }

    fn record_missing_tool(&mut self, call: ToolCall) {
        self.conversation.push(Turn::tool(
            call.id,
            "error: task terminated before a tool result was available",
        ));
    }

    fn discard_pending(&self, journal: Option<&Journal>) {
        if let (Some(request), Some(journal)) = (&self.awaiting, journal) {
            journal.take_pending(&approval_key(
                &self.correlation_name(),
                request.turn as usize,
                &request.call.id,
            ));
        }
    }

    /// 把循环挂起在 `request` 上，记住该调用以便恢复。
    fn park(&mut self, request: ApprovalRequest) {
        self.status = AgentStatus::AwaitingApproval;
        self.awaiting = Some(request);
        self.decision = None;
    }
}

/// 运行循环的系统。
///
/// 一次激活把每个忙碌的智能体推进至多 [`React::steps`] 个
/// 推理-行动轮。智能体独立推进：每次调用在释放视图后运行，
/// 完成的那一刻即被写回，因此快的智能体绝不等慢的。
/// 同时在飞的调用被逐个应用，日志以稳定的每智能体身份为每个键，
/// 因此最终状态是确定的，尽管完成顺序不是。
pub struct React {
    name: String,
    steps: usize,
    approver: Option<Arc<dyn Approver>>,
    fold_threshold: usize,
    keep_last: usize,
    stream_sink: Option<StreamSink>,
}

impl Default for React {
    fn default() -> Self {
        Self::new()
    }
}

impl React {
    /// 每次激活把每个忙碌智能体推进至多 8 轮。
    pub fn new() -> Self {
        Self {
            name: "react".to_string(),
            steps: 8,
            approver: None,
            fold_threshold: 0,
            keep_last: 4,
            stream_sink: None,
        }
    }

    /// 命名系统，一旦多个循环共享一个调度器这就重要了。
    #[must_use]
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// 每次激活的轮数；`0` 被视为一。
    #[must_use]
    pub fn with_steps(mut self, steps: usize) -> Self {
        self.steps = steps.max(1);
        self
    }

    /// 回答审批请求而非挂起。
    #[must_use]
    pub fn with_approver<A: Approver + 'static>(mut self, approver: A) -> Self {
        self.approver = Some(Arc::new(approver));
        self
    }

    /// 共享一个审批器句柄，例如多个循环前的同一道闸。
    #[must_use]
    pub fn with_shared_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = Some(approver);
        self
    }

    /// 折叠长于 `threshold` 轮的对话，逐字保留最后 `keep_last` 轮。
    /// `0` 禁用折叠。
    ///
    /// 当存在 [`LlmService`] 时，折叠请模型做摘要；
    /// 否则回退到句子排名。
    #[must_use]
    pub fn with_fold(mut self, threshold: usize, keep_last: usize) -> Self {
        self.fold_threshold = threshold;
        self.keep_last = keep_last.max(1);
        self
    }

    /// 每个流式块到达时即转发给 `sink`。
    ///
    /// 设置后，循环使用 [`ChatClient::stream`] 而非
    /// [`ChatClient::generate`]，为自身决策累积完整响应，
    /// 同时调用者增量地观察 token。
    #[must_use]
    pub fn with_stream_sink(
        mut self,
        sink: tokio::sync::mpsc::UnboundedSender<StreamChunk>,
    ) -> Self {
        self.stream_sink = Some(StreamSink::Legacy(sink));
        self
    }

    /// 有界流通道，消费端落后时暂停读取。调用方须并发消费。
    #[must_use]
    pub fn with_bounded_stream(mut self, sink: tokio::sync::mpsc::Sender<StreamChunk>) -> Self {
        self.stream_sink = Some(StreamSink::Bounded(sink));
        self
    }

    /// 本系统每次激活愿意运行的轮数。
    pub fn steps(&self) -> usize {
        self.steps
    }
}

impl fmt::Debug for React {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("React")
            .field("name", &self.name)
            .field("steps", &self.steps)
            .field("approver", &self.approver.as_ref().map(|a| a.name()))
            .field("fold_threshold", &self.fold_threshold)
            .finish()
    }
}

#[async_trait::async_trait]
impl System for React {
    fn name(&self) -> &str {
        &self.name
    }

    fn access(&self) -> Access {
        PLANNING
            .clone()
            .merged(&WRITEBACK)
            .and_write_resource::<Work>()
    }

    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        #[cfg(feature = "persist")]
        let mut ctx = ctx;
        let limits = ctx
            .world
            .with_access(&Access::read_resource::<ExecutionPool>(), |world| {
                #[cfg(feature = "persist")]
                if let Some(manual) = world.checkpoint.get()
                    && !ctx
                        .effect_barriers
                        .iter()
                        .any(|other| Arc::ptr_eq(other, &manual))
                {
                    let mut sinks = ctx.effect_barriers.to_vec();
                    sinks.push(manual);
                    ctx.effect_barriers = sinks.into();
                }
                world.resource::<ExecutionPool>().cloned()
            })
            .await
            .unwrap_or_else(ExecutionPool::unlimited);
        reject_duplicate_names(&ctx).await;
        if ctx.stop_token().is_stopped() {
            stop_agents(&ctx).await;
        } else {
            self.schedule(&ctx, &limits).await;
        }
        update_work(&ctx, &self.name).await;
        Ok(())
    }
}

enum Advance {
    Completed(Outcome),
    Expired(Duration),
    Reroute,
}

impl React {
    async fn advance(
        &self,
        ctx: &SystemContext,
        task: TaskKey,
        limits: &ExecutionPool,
        permit: Option<ModelPermit>,
        batch: &mut Option<BatchProgress>,
    ) -> Option<Advance> {
        let remaining = ctx
            .world
            .with_component::<ReactAgent, _>(task.entity, |agent| {
                let agent = agent.filter(|a| a.task_id == task.id)?;
                Some(
                    agent
                        .guardrails
                        .time_limit()
                        .map(|limit| (limit, limit.saturating_sub(agent.elapsed()))),
                )
            })
            .await?;
        let work = async {
            if self.fold_threshold > 0
                && let Some(permit) = &permit
            {
                fold_one(
                    ctx,
                    task,
                    self.fold_threshold,
                    self.keep_last,
                    limits,
                    &permit.id,
                )
                .await;
            }
            let step = plan_one(
                ctx,
                task,
                self.approver.clone(),
                self.stream_sink.clone(),
                limits,
            )
            .await?;
            Some(run_step(step, permit, batch).await)
        };
        if let Some((limit, remaining)) = remaining {
            if remaining.is_zero() {
                Some(Advance::Expired(limit))
            } else {
                tokio::time::timeout(remaining, work)
                    .await
                    .unwrap_or(Some(Advance::Expired(limit)))
            }
        } else {
            work.await
        }
    }
}

/// 释放组件视图后执行已规划的步骤。路由改变时归还旧许可，再按新模型排队。
async fn run_step(
    step: Step,
    permit: Option<ModelPermit>,
    batch: &mut Option<BatchProgress>,
) -> Advance {
    let outcome = match step {
        Step::Generate(generation) => {
            let Some(permit) = permit else {
                return Advance::Reroute;
            };
            if permit.id != generation::model_name(&generation.request, &generation.client) {
                return Advance::Reroute;
            }
            (*generation).execute(permit, batch).await
        }
        Step::Resume(resume) => {
            drop(permit);
            (*resume).execute(batch).await
        }
        Step::Fail { entity, error } => Outcome::Failed { entity, error },
    };
    Advance::Completed(outcome)
}

/// 欠世界一次模型调用的步骤。
struct Generation {
    entity: Entity,
    turn: usize,
    client: Arc<ChatClient>,
    request: GenerationRequest,
    calls: Calls,
    format: ResponseFormat,
    repairs_left: usize,

    stream_sink: Option<StreamSink>,
    journal: Option<Journal>,
}

/// 继续一个人类已回答之挂起调用的步骤。
struct Resume {
    entity: Entity,
    correlation_name: String,
    turn: usize,
    request: ApprovalRequest,
    decision: Decision,
    calls: Calls,
    journal: Option<Journal>,
}

enum Step {
    Generate(Box<Generation>),
    Resume(Box<Resume>),
    Fail { entity: Entity, error: AgentError },
}

/// 一个步骤产出了什么，已准备好写回。
enum Outcome {
    /// 一个最终文本回答。
    Answered {
        entity: Entity,
        turn: usize,
        response: Box<GenerationResponse>,
        parsed: Option<Value>,
    },
    /// 一个看起来可用、却被格式拒绝的回答；再问一次。
    Repaired {
        entity: Entity,
        turn: usize,
        response: Box<GenerationResponse>,
        repair: String,
    },
    /// 模型调用了工具；其结果已准备好追加。
    Acted {
        entity: Entity,
        turn: usize,
        response: Box<GenerationResponse>,
        results: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
        parked: Option<ApprovalRequest>,
    },
    /// 一个挂起的调用已被决定；其结果已准备好追加。
    Observed {
        entity: Entity,
        turn: usize,
        results: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
        parked: Option<ApprovalRequest>,
    },
    /// 任务已结束且未产出回答。
    Failed { entity: Entity, error: AgentError },
}

async fn update_work(ctx: &SystemContext, label: &str) {
    let busy = ctx
        .world
        .with_access(&Access::read_component::<ReactAgent>(), |world| {
            // 挂起的智能体等待的是人，而非算力；只有人类已决定的
            // 挂起仍欠一次恢复。
            world
                .query::<&ReactAgent>()
                .any(|agent| agent.status == AgentStatus::Working || agent.has_decision())
        })
        .await;
    ctx.world
        .with_resource_or_default::<Work, _>(|work| {
            #[cfg(feature = "persist")]
            work.end_owned("agents", snapshot::RESTORED_OWNER);
            work.set_owned("agents", busy, label);
        })
        .await;
}

fn outcome_entity(outcome: &Outcome) -> Entity {
    match outcome {
        Outcome::Answered { entity, .. }
        | Outcome::Repaired { entity, .. }
        | Outcome::Acted { entity, .. }
        | Outcome::Observed { entity, .. }
        | Outcome::Failed { entity, .. } => *entity,
    }
}

/// 此结果是否必须匹配它当初规划所针对的轮。
fn outcome_turns(outcome: &Outcome) -> bool {
    !matches!(outcome, Outcome::Failed { .. })
}

/// 回答文本，当模型什么也没说时回退到所做的调用。
fn answer_text(response: &GenerationResponse) -> String {
    if response.content.trim().is_empty() {
        let names = response
            .tool_calls
            .iter()
            .map(|call| call.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return if names.is_empty() {
            String::new()
        } else {
            format!("(called tools: {names})")
        };
    }
    response.content.clone()
}

/// 限制单个工具结果的转录文本，标记被丢弃的尾部，使模型知道
/// 输出不完整。`0` 保留全部。完整结果仍在日志中传输；只有面向
/// 提示词的副本被裁剪，录制与回放时完全一致。
fn clamp_tool_output(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return text.to_string();
    }
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars).collect();
    format!(
        "{kept}\n[output truncated: {} more chars omitted]",
        total - max_chars
    )
}

/// 运行工具时所带的上下文：谁请求、哪一轮、什么记忆。
fn tool_context(entity: Entity, agent: &ReactAgent, store: Option<&MemoryService>) -> ToolContext {
    let context = ToolContext::new(entity)
        .with_session(agent.name.clone())
        .with_turn(agent.spend.turns as u64);
    match store {
        Some(store) => context.with_store(store.shared()),
        None => context,
    }
}

/// 告知每个忙碌的智能体：运行时正在关停。
async fn stop_agents(ctx: &SystemContext) {
    let reason = ctx
        .stop_token()
        .reason()
        .map(|reason| reason.into_owned())
        .unwrap_or_else(|| "the runtime stopped".to_string());
    ctx.world
        .with_access(&WRITEBACK, |world| {
            let busy: Vec<Entity> = world
                .query::<(Entity, &ReactAgent)>()
                .filter(|(_, agent)| agent.status != AgentStatus::Idle && agent.status.is_open())
                .map(|(entity, _)| entity)
                .collect();
            let mut events = Vec::new();
            let journal = world.resource::<Journal>().cloned();
            for entity in busy {
                if let Some(agent) = world.get_mut::<ReactAgent>(entity) {
                    agent.discard_pending(journal.as_ref());
                    agent.fail_with(format!("stopped: {reason}"));
                    events.push(EventKind::Agent {
                        name: agent.name().to_string(),
                        status: agent.status.as_str().to_string(),
                    });
                }
            }
            if let Some(observer) = world.resource_mut::<Observer>() {
                for event in events {
                    observer.record(event);
                }
            }
        })
        .await;
}

/// 失败重名的开放智能体。名字是关联标识（名字+轮）的一半，重名会让
/// 两个智能体共享日志键，静默复用彼此的模型响应与工具结果——记录时
/// 的冲突守卫只兜得住并发覆盖，兜不住顺序复用。名字所有权按所有
/// lingering 实体判定（含终态者）：一个跑完仍留在世界中的智能体依旧
/// 拥有其名字与日志键，复用它的新智能体会经 lookup_tools 静默接管旧
/// 轨迹。按实体顺序保留每个名字的首个拥有者，只失败开放的后来者
/// （终态者不被二次失败），使冲突在任何模型调用之前就响亮可见。
/// 合法复用须先 despawn 旧实体或改名。
async fn reject_duplicate_names(ctx: &SystemContext) {
    use std::collections::hash_map::Entry;
    ctx.world
        .with_access(&AGENT_EVENTS, |world| {
            let mut agents: Vec<(Entity, String)> = world
                .query::<(Entity, &ReactAgent)>()
                .map(|(entity, agent)| (entity, agent.name().to_string()))
                .collect();
            agents.sort_by_key(|(entity, _)| *entity);
            let mut owners: HashMap<String, Entity> = HashMap::new();
            let mut events = Vec::new();
            for (entity, name) in agents {
                match owners.entry(name.clone()) {
                    Entry::Vacant(slot) => {
                        slot.insert(entity);
                    }
                    Entry::Occupied(_) => {
                        if let Some(agent) = world.get_mut::<ReactAgent>(entity)
                            && agent.status.is_open()
                        {
                            agent.fail(&AgentError::config(format!(
                                "duplicate agent name `{name}`: agent names must be unique, \
                             so their correlation keys do not collide and share a journal"
                            )));
                            events.push(EventKind::Agent {
                                name: agent.name().to_string(),
                                status: agent.status.as_str().to_string(),
                            });
                        }
                    }
                }
            }
            if let Some(observer) = world.resource_mut::<Observer>() {
                for event in events {
                    observer.record(event);
                }
            }
        })
        .await;
}

#[cfg(test)]
mod tests;
