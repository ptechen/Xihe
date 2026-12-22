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
//! use xihe_ecs_agent::agent::{LlmService, React, ReactAgent, ToolRegistry, EchoTool};
//! use xihe_ecs_agent::ecs_core::World;
//! use xihe_ecs_agent::agent_llm::{MockProvider, Reply};
//! use xihe_ecs_agent::ecs_schedule::{System, SystemContext, WorldHandle};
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
mod index;
mod outcome;
mod planning;
mod scheduling;
#[cfg(feature = "persist")]
pub(crate) mod snapshot;

use super::ExecutionPool;
use crate::agent::pool::ModelPermit;
use crate::{Learning, TaskGraph};
use execution::{BatchProgress, Calls};
use folding::fold_one;
use outcome::apply;
use planning::plan_one;
use std::collections::HashMap;
use std::fmt::{self, Display, Formatter};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::agent_llm::{
    ChatClient, ChatMessage, GenerationRequest, GenerationResponse, StreamChunk, ToolCall,
    ToolDescriptor,
};
use crate::agent_memory::{ConversationWindow, HeuristicSummariser, Speaker, Summariser, Turn};
use crate::agent_observer::{EventKind, EventSender, Observer};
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
use crate::agent::replay::{Journal, PendingApproval, approval_key, resident_name};
use crate::agent::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};

// 按操作借用列。规划、调度与写回之间不保留守卫。
static INDEX_READ: LazyLock<Access> = LazyLock::new(Access::tracked_component::<ReactAgent>);
static ROUTING: LazyLock<Access> =
    LazyLock::new(|| Access::read_component::<ReactAgent>().and_read_resource::<LlmService>());
static PLANNING: LazyLock<Access> = LazyLock::new(|| {
    ROUTING
        .clone()
        .and_read_resource::<ToolRegistry>()
        .and_read_component::<Learning>()
        .and_read_resource::<MemoryService>()
        .and_read_resource::<Journal>()
});
static AGENT_WRITE: LazyLock<Access> = LazyLock::new(Access::write_component::<ReactAgent>);
static WRITEBACK: LazyLock<Access> = LazyLock::new(|| {
    AGENT_WRITE
        .clone()
        .and_write_component::<Learning>()
        .and_read_resource::<ExecutionPool>()
        .and_read_resource::<Journal>()
        .and_read_resource::<LlmService>()
});

// 每轮直接复用对应分片的访问声明，避免为每个智能体重复构建类型集合。
struct AgentAccess {
    routing: Access,
    planning: Access,
    writeback: Access,
    check_tool: Access,
    begin_effect: Access,
    commit_effect: Access,
    folding: Access,
    fold_writeback: Access,
}

fn agent_access(entity: Entity) -> &'static AgentAccess {
    static SHARDS: LazyLock<Vec<AgentAccess>> = LazyLock::new(|| {
        Shard::all()
            .map(|shard| AgentAccess {
                routing: ROUTING.on_shard(shard),
                planning: PLANNING.on_shard(shard),
                writeback: WRITEBACK.on_shard(shard),
                check_tool: Access::read_shard::<ReactAgent>(shard)
                    .and_read_resource::<ToolRegistry>(),
                begin_effect: Access::write_component::<ReactAgent>()
                    .on_shard(shard)
                    .and_read_resource::<ToolRegistry>()
                    .and_read_resource::<TaskGraph>(),
                commit_effect: WRITEBACK.on_shard(shard).and_read_resource::<TaskGraph>(),
                folding: ROUTING.on_shard(shard).and_read_resource::<Journal>(),
                fold_writeback: AGENT_WRITE.on_shard(shard),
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

// 弱引用只标识发起审批的实现，不延长已注销工具的生命周期。
// 检查点只保存原始请求，恢复时重新绑定本进程的工具并要求重新审批。
#[derive(Clone, Debug)]
#[cfg_attr(
    feature = "persist",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
struct ParkedApproval {
    request: ApprovalRequest,
    #[cfg_attr(feature = "persist", serde(skip))]
    // 缺少键表示恢复后尚待安装。显式 None 表示原始规划中工具就不存在。
    tools: Arc<HashMap<String, Option<Weak<dyn Tool>>>>,
}

impl ParkedApproval {
    fn new(request: ApprovalRequest, registry: &ToolRegistry, prior: Option<&Self>) -> Self {
        // 后续审批沿用同一批工具的原始身份。初次挂起时也记录尚未注册的名称。
        let tools = match prior {
            Some(prior) => prior.tools.clone(),
            None => Arc::new(
                std::iter::once(&request.call)
                    .chain(&request.remaining)
                    .map(|call| {
                        (
                            call.name.clone(),
                            registry.get(&call.name).map(Arc::downgrade),
                        )
                    })
                    .collect(),
            ),
        };
        Self { request, tools }
    }

    fn tool(&self) -> Option<&Weak<dyn Tool>> {
        self.tools.get(self.request.tool())?.as_ref()
    }

    fn needs_binding(&self) -> bool {
        std::iter::once(&self.request.call)
            .chain(&self.request.remaining)
            .any(|call| !self.tools.contains_key(&call.name))
    }

    fn bind_if_missing(&mut self, registry: Option<&ToolRegistry>) {
        let Some(registry) = registry else { return };
        // 检查点恢复后允许分批安装，已绑定、被撤销和原本不存在的工具均不可替换。
        for call in std::iter::once(&self.request.call).chain(&self.request.remaining) {
            if !self.tools.contains_key(&call.name)
                && let Some(tool) = registry.get(&call.name)
            {
                Arc::make_mut(&mut self.tools)
                    .insert(call.name.clone(), Some(Arc::downgrade(tool)));
            }
        }
    }

    fn matches_tool(&self, registry: &ToolRegistry, name: &str) -> bool {
        self.tools
            .get(name)
            .and_then(Option::as_ref)
            .zip(registry.get(name))
            .is_some_and(|(original, live)| original.ptr_eq(&Arc::downgrade(live)))
    }
}

/// 一个 ReAct 智能体携带的一切。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "persist", serde(remote = "Self"))]
pub struct ReactAgent {
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub(crate) workflow: Option<Box<crate::agent_skill::workflow::WorkflowRun>>,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub(crate) workflow_input: Option<serde_json::Value>,
    name: String,
    #[cfg_attr(feature = "persist", serde(default = "ReactAgent::missing_task_id"))]
    task_id: u64,
    // 仅作节点索引。恢复时由核对过实体世代和任务编号的分派重新绑定。
    #[cfg_attr(feature = "persist", serde(skip))]
    pub(crate) graph_node: Option<String>,
    #[cfg_attr(feature = "persist", serde(default))]
    attempt: usize,
    #[cfg_attr(feature = "persist", serde(default))]
    pub(crate) child_run: Option<u64>,
    // 与运行时的节点绑定分开存储。恢复审批时需在实体重映射之前找到原始日志。
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    resident_session: Option<String>,
    instructions: String,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    output_limit: Option<std::num::NonZeroU32>,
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
    awaiting: Option<ParkedApproval>,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Vec::is_empty")
    )]
    deferred_input: Vec<String>,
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
    // 仅反序列化旧快照时使用，恢复到 World 之前会重新编号。0 是新建空闲组件的合法编号。
    #[cfg(feature = "persist")]
    pub(crate) fn missing_task_id() -> u64 {
        u64::MAX
    }

    /// 一个空闲智能体，以 `instructions` 作为其常驻系统提示词。
    pub fn new(name: impl Into<String>, instructions: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            task_id: 0,
            workflow: None,
            workflow_input: None,
            graph_node: None,
            attempt: 0,
            child_run: None,
            resident_session: None,
            instructions: instructions.into(),
            output_limit: None,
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
            deferred_input: Vec::new(),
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
        child.output_limit = self.output_limit;
        child
    }

    pub(crate) fn assign_graph_node(&mut self, node: &str, run: u64, attempt: usize, child: bool) {
        self.graph_node = Some(node.to_owned());
        self.attempt = attempt;
        self.child_run = child.then_some(run);
        // 节点和工作者都可含斜线。用字节长度界定节点，避免分隔符歧义。
        self.resident_session = (!child).then(|| {
            format!(
                "graph/{run}/{attempt}/worker/{}/{node}/{}",
                node.len(),
                self.name
            )
        });
    }

    // 工具和外部绑定仍使用原名。常驻智能体若使用内部前缀，连同转义前缀本身一起转义，
    // 使生成、折叠和审批的日志键始终与图运行和子任务重试区分开。
    fn correlation_name(&self) -> String {
        match self.child_run {
            Some(0) if self.attempt != 0 => format!("retry/{}/{}", self.attempt, self.name),
            Some(run) => format!("graph/{run}/{}/{}", self.attempt, self.name),
            None => self
                .resident_session
                .clone()
                .unwrap_or_else(|| resident_name(&self.name)),
        }
    }

    pub(crate) fn switch_strategy(&mut self, model: &str, instructions: &str, guard: Guardrails) {
        if self.awaits_model() && self.turns() == 0 {
            self.conversation.retain_task_inputs();
        } else {
            self.conversation = ConversationWindow::new();
        }
        self.instructions = instructions.into();
        self.model = Some(model.into());
        self.guardrails = guard;
    }

    /// 为每次生成请求指定输出预算。未设置时沿用服务默认值。
    #[must_use]
    pub fn with_output_limit(mut self, tokens: std::num::NonZeroU32) -> Self {
        self.output_limit = Some(tokens);
        self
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
        self.service_for(Some(pool), world.resource())
    }

    fn service_for(
        &self,
        pool: Option<&ExecutionPool>,
        default: Option<&LlmService>,
    ) -> Option<LlmService> {
        self.service
            .clone()
            .or_else(|| pool?.service(self.model.as_deref()))
            .or_else(|| default.cloned())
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
        self.push_question(question);
        self
    }

    /// 只为本次新任务允许已独立验证的只读流程。参数不写入学习记录。
    pub fn ask_workflow(&mut self, question: impl Into<String>, input: serde_json::Value) -> bool {
        if self.status != AgentStatus::Idle && !self.status.is_terminal() {
            return false;
        }
        self.push_question(question);
        self.workflow_input = Some(input);
        true
    }

    /// 追加问题。审批期间保留原调用和决定，整批工具结束后按顺序提交新输入。
    pub fn push_question(&mut self, question: impl Into<String>) {
        if self.awaiting.is_none() {
            let fresh = self.begin();
            self.status = AgentStatus::Working;
            if fresh {
                self.conversation.push_task_question(question);
                return;
            }
        }
        self.observe(question);
    }

    /// 追加模型在回答前应看到的内容。
    pub fn observe(&mut self, content: impl Into<String>) {
        if self.awaiting.is_some() {
            self.deferred_input.push(content.into());
        } else {
            self.conversation.push_user(content);
        }
    }

    fn flush_input(&mut self) {
        for question in self.deferred_input.drain(..) {
            self.conversation.push_user(question);
        }
    }

    /// 清零计数器并启动时钟，除非一个任务仍未结。
    fn begin(&mut self) -> bool {
        let fresh = self.status.is_terminal() || self.status == AgentStatus::Idle;
        if fresh {
            self.task_id = next_task_id();
            self.workflow = None;
            self.workflow_input = None;
            self.graph_node = None;
            self.resident_session = None;
            self.child_run = None;
            self.attempt = 0;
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
        fresh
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
        self.awaiting.as_ref().map(|pending| &pending.request)
    }

    /// 模型做出、正在等待人的那次调用。
    pub fn pending_call(&self) -> Option<&ToolCall> {
        self.awaiting().map(|request| &request.call)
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
    /// 恢复后若工具尚未绑定，首次绑定时需要重新确认，旧决定不会放行新实现。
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
        let mut request = GenerationRequest::new(self.model.clone().unwrap_or_default())
            .with_messages(messages)
            .with_tools(descriptors);
        request.params.max_output_tokens = self.output_limit.map(std::num::NonZeroU32::get);
        request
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
        if let Some(run) = &mut self.workflow {
            run.observe(call, outcome);
        }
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
        self.close_pending();
    }

    /// 接受一个已被解析的模型回答。
    fn finish_parsed(&mut self, answer: String, value: Value) {
        self.status = AgentStatus::Finished;
        self.answer = Some(answer);
        self.parsed = Some(value);
        self.close_pending();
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
        self.close_pending();
    }

    fn close_pending(&mut self) {
        // 终态时间只计算到本任务结束，不包含同帧内其他智能体的运行或等待。
        self.previous_elapsed = self.elapsed();
        self.started = None;
        // 助手已宣告整批调用。只补齐缺少的结果，既不重复已完成的调用，
        // 也不把中断当成执行成功或确认未执行。
        if let Some(pending) = self.awaiting.take() {
            let request = pending.request;
            for call in std::iter::once(request.call).chain(request.remaining) {
                self.record_missing_tool(call);
            }
        }
        self.decision = None;
        self.flush_input();
    }

    fn record_missing_tool(&mut self, call: ToolCall) {
        self.conversation.push(Turn::tool(
            call.id,
            "error: task terminated before a tool result was available",
        ));
    }

    fn discard_pending(&self, journal: Option<&Journal>) {
        if let (Some(request), Some(journal)) = (self.awaiting(), journal) {
            journal.take_pending(&approval_key(
                &self.correlation_name(),
                request.turn as usize,
                &request.call.id,
            ));
        }
    }

    /// 把循环挂起在 `request` 上，记住该调用以便恢复。
    fn park(&mut self, request: ParkedApproval) {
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
    index: Box<index::AgentIndex>,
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
            index: Box::default(),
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

// 只在本次激活开始时取得发送端，分片写回不再借用 Observer。
struct ReactFrame {
    ctx: SystemContext,
    events: Option<EventSender>,
}

impl std::ops::Deref for ReactFrame {
    type Target = SystemContext;

    fn deref(&self) -> &SystemContext {
        &self.ctx
    }
}

impl ReactFrame {
    fn emit(&self, events: Vec<EventKind>) {
        if let Some(sender) = &self.events
            && !events.is_empty()
        {
            // 外部替换/移除观察器后，不把旧事件发送给新实例。
            let _ = sender.send(events);
        }
    }

    async fn publish(&self) {
        if self
            .events
            .as_ref()
            .is_some_and(|sender| !sender.is_closed())
        {
            self.world
                .with_access(&Access::write_resource::<Observer>(), |view| {
                    if let Some(observer) = view.resource_mut::<Observer>() {
                        observer.flush();
                    }
                })
                .await;
        }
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
            .and_read_resource::<TaskGraph>()
            .and_write_resource::<Observer>()
            .and_write_resource::<Work>()
    }

    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        #[cfg(feature = "persist")]
        let mut ctx = ctx;
        let (limits, events) = ctx
            .world
            .clone()
            .with_access(
                &Access::read_resource::<ExecutionPool>().and_read_resource::<Observer>(),
                |world| {
                    #[cfg(feature = "persist")]
                    ctx.extend_effect_barriers(world.checkpoint.get());
                    (
                        world
                            .resource::<ExecutionPool>()
                            .cloned()
                            .unwrap_or_else(ExecutionPool::unlimited),
                        world.resource::<Observer>().map(Observer::sender),
                    )
                },
            )
            .await;
        let ctx = ReactFrame { ctx, events };
        self.index.prepare(&ctx, &limits).await;
        if ctx.stop_token().is_stopped() {
            stop_agents(&ctx).await;
        } else {
            self.schedule(&ctx, &limits).await;
        }
        ctx.publish().await;
        update_work(&ctx, &self.name, &mut self.index).await;
        Ok(())
    }
}

enum Advance {
    Completed(Outcome, Option<bool>),
    Expired(Duration),
    Reroute,
}

impl React {
    async fn advance(
        &self,
        ctx: &ReactFrame,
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
    let replay = match &step {
        Step::Generate(generation) => Some(
            crate::agent::ReplayProvider::source(generation.client.provider().as_ref()).is_some(),
        ),
        Step::Resume(resume) => Some(resume.replay.is_some()),
        Step::Fail { .. } => None,
    };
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
    Advance::Completed(outcome, replay)
}

/// 欠世界一次模型调用的步骤。
struct Generation {
    scripted: Option<ToolCall>,
    entity: Entity,
    turn: usize,
    client: Arc<ChatClient>,
    request: GenerationRequest,
    guidance: Option<crate::agent::replay::Guidance>,
    calls: Calls,
    format: ResponseFormat,
    repairs_left: usize,

    stream_sink: Option<StreamSink>,
    journal: Option<Journal>,
}

/// 继续一个人类已回答之挂起调用的步骤。
struct Resume {
    entity: Entity,
    turn: usize,
    pending: ParkedApproval,
    decision: Decision,
    replay: Option<(Journal, PendingApproval)>,
    calls: Calls,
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
        reused: bool,
        entity: Entity,
        turn: usize,
        response: Box<GenerationResponse>,
        results: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
        parked: Option<ParkedApproval>,
    },
    /// 一个挂起的调用已被决定；其结果已准备好追加。
    Observed {
        entity: Entity,
        turn: usize,
        results: Vec<(ToolCall, ToolOutcome)>,
        refused: usize,
        parked: Option<ParkedApproval>,
    },
    /// 任务已结束且未产出回答。
    Failed { entity: Entity, error: AgentError },
}

async fn update_work(ctx: &SystemContext, label: &str, index: &mut index::AgentIndex) {
    let busy = ctx
        .world
        .with_access(&INDEX_READ, |view| {
            index.refresh(view);
            index.busy()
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
async fn stop_agents(ctx: &ReactFrame) {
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
            ctx.emit(events);
        })
        .await;
}

#[cfg(test)]
mod tests;
