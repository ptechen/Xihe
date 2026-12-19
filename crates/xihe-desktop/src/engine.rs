//! 交互引擎：GUI 经通道驱动一个持有 xihe `App` 的 tokio 工作线程。
//!
//! 终端 App 里的 agent 模式：单个智能体通过 `run_command` 把命令注入
//! 真实 PTY（每次都要人批准），命令输出以块的形式回到终端，工具等到
//! 对应块落定后把输出交回智能体。

use crate::pty::PtyWriter;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot, watch};
use xihe::agent::{
    ApprovalRequest, Approver, Decision, Guardrails, LlmService, React, ReactAgent, ToolRegistry,
};
use xihe::agent_llm::{MockProvider, OpenAiConfig, OpenAiProvider, Reply, StreamChunk, ToolCall};
use xihe::agent_observer::{Observer, Snapshot};
use xihe::ecs_core::Entity;
use xihe::{
    AgentRuntime, AgentStatus, App, ExecutionPool, ExperienceId, Feedback, Learning, LearningStats,
    ObserverPlugin, StopReason, ToolsPlugin,
};

use crate::blocks::Block;
use crate::config::{ModelConfig, ModelMode};
use crate::tools::{ListDir, ReadFile, RunInTerminal};

/// 每回合的帧预算。
const FRAME_BUDGET: u64 = 64;

const AGENT_INSTRUCTIONS: &str = "You are a terminal assistant embedded in the user's shell. \
    Use run_command to run shell commands in the user's terminal; every command needs human \
    approval. Prefer short, safe commands. Use read_file and list_dir for inspection without \
    approval. When you know enough, answer briefly in plain text.";

/// 引擎与终端之间的桥：写端注入命令，块快照供工具等待命令落定。
#[derive(Clone)]
pub struct TerminalLink {
    /// PTY 写端。
    pub writer: PtyWriter,
    /// UI 在块切换、状态或输入变化时发布快照，输出在命令结束时完整提供。
    pub blocks: watch::Receiver<Arc<Vec<Block>>>,
}

#[path = "learning_store.rs"]
mod learning_store;

/// GUI 发给引擎的命令。
#[derive(Debug)]
pub enum UiCommand {
    /// 在宿主授权的队列和能力内执行。
    Cluster(xihe::agent_cluster::ClusterAction),
    /// 一条新的用户消息。
    Ask(String),
    /// 按会话启用学习，关闭时删除学习数据。
    Learning(bool),
    /// 将当前项目与模型的学习状态写入本机。
    SaveLearning,
    /// 恢复当前项目与模型的学习状态。
    LoadLearning,
    /// 删除本机保存的学习快照。
    ForgetLearning,
    /// 只验收对应回答，不授予执行权限。
    Review(ExperienceId, Feedback),
    /// 控制自适应门槛。
    Adaptive(bool),
    /// 回退当前学习版本。
    Rollback,
    /// 对某次审批的决定。
    Decide {
        /// 审批请求编号。
        id: u64,
        /// 批准或拒绝。
        decision: Decision,
    },
    /// 更换模型配置，下一回合生效。
    Reconfigure(ModelConfig),
    /// 取消当前回合，保留对话和引擎。
    Cancel,
    /// 停止引擎。
    Shutdown,
}

/// 引擎发给 GUI 的事件。
#[derive(Clone, Debug)]
pub enum UiEvent {
    /// 只返回进度与容量。
    Cluster(String),
    /// 智能体状态变化。
    Status {
        /// 智能体名。
        agent: String,
        /// 新状态。
        status: AgentStatus,
    },
    /// 一段流式回答文本。
    Stream {
        /// 正在回答的智能体。
        agent: String,
        /// 新增文本。
        text: String,
    },
    /// 一次工具调用开始运行（已通过审批）。
    ToolStarted {
        /// 调用者。
        agent: String,
        /// 调用本身。
        call: ToolCall,
    },
    /// 一次工具调用结束。
    ToolFinished {
        /// 调用者。
        agent: String,
        /// 工具名。
        name: String,
        /// 是否成功。
        ok: bool,
        /// 输出文本。
        output: String,
    },
    /// 一次工具调用在等待人。
    ApprovalNeeded {
        /// 用于回传决定的编号。
        id: u64,
        /// 请求者。
        agent: String,
        /// 想运行的调用。
        call: ToolCall,
        /// 工具为何需要人。
        reason: String,
    },
    /// 智能体给出了最终回答。
    Answer {
        /// 回答者。
        agent: String,
        /// 回答全文。
        text: String,
    },
    /// 当前会话的学习状态及可验收的回答。
    Learning {
        /// 任务统计。
        stats: LearningStats,
        /// 当前工具建议，未启用时为空。
        skill: Vec<String>,
        /// 最近一条可验收回答的凭据。
        key: Option<ExperienceId>,
    },

    /// 快照操作结果。
    Storage(String),
    /// 一回合结束。
    EpisodeDone {
        /// 端到端任务监控。
        health: xihe::RuntimeHealth,
        /// 末帧耗时，毫秒，含等待。
        last_frame_ms: Option<f32>,
        /// 停止原因。
        reason: StopReason,
        /// 观测快照。
        snapshot: Snapshot,
    },
    /// 引擎侧的错误。
    Error(String),
}

/// 事件总线：发送即请求 GUI 重绘。
#[derive(Clone)]
pub struct EventBus {
    tx: mpsc::UnboundedSender<UiEvent>,
    repaint: Option<eframe::egui::Context>,
    names: Arc<HashMap<Entity, String>>,
}

impl EventBus {
    /// 测试用总线：无重绘、无名字表。
    pub fn for_test(tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            tx,
            repaint: None,
            names: Arc::new(HashMap::new()),
        }
    }

    /// 发一个事件并唤醒 GUI。
    pub fn send(&self, event: UiEvent) {
        let _ = self.tx.send(event);
        if let Some(ctx) = &self.repaint {
            ctx.request_repaint();
        }
    }

    fn send_chunk(&self, chunk: StreamChunk) {
        if !chunk.text.is_empty() {
            self.send(UiEvent::Stream {
                agent: "agent".into(),
                text: chunk.text,
            });
        }
    }

    /// 实体的智能体名；未知实体回退为调试表示。
    pub fn name(&self, entity: Entity) -> String {
        self.names
            .get(&entity)
            .cloned()
            .unwrap_or_else(|| format!("{entity}"))
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Decision>>>>;

/// GUI 侧的引擎句柄。
pub struct EngineHandle {
    /// 命令发送端。
    pub commands: mpsc::UnboundedSender<UiCommand>,
    /// 事件接收端，GUI 每帧抽干。
    pub events: mpsc::UnboundedReceiver<UiEvent>,
}

/// 启动引擎线程；`repaint` 为 GUI 上下文，测试传 `None`。
pub fn spawn(
    config: ModelConfig,
    repaint: Option<eframe::egui::Context>,
    link: TerminalLink,
) -> EngineHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("xihe-engine".to_string())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("engine runtime");
            runtime.block_on(run_worker(config, repaint, link, cmd_rx, ev_tx));
        })
        .expect("spawn engine thread");
    EngineHandle {
        commands: cmd_tx,
        events: ev_rx,
    }
}

/// 把审批请求发到 GUI，阻塞等待人的决定。
struct GuiApprover {
    bus: EventBus,
    pending: Pending,
    next_id: AtomicU64,
}

#[async_trait::async_trait]
impl Approver for GuiApprover {
    async fn decide(&self, request: &ApprovalRequest) -> Decision {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().expect("pending lock").insert(id, tx);
        self.bus.send(UiEvent::ApprovalNeeded {
            id,
            agent: self.bus.name(request.agent),
            call: request.call.clone(),
            reason: request.reason.clone(),
        });
        rx.await
            .unwrap_or_else(|_| Decision::reject("approval channel closed"))
    }

    fn name(&self) -> &str {
        "gui"
    }
}

struct DesktopEngine {
    app: App,
    bus: EventBus,
    terminal: Arc<RunInTerminal>,
    entity: Entity,
}

fn service_for(config: &ModelConfig) -> Result<LlmService, String> {
    let config = config.validated()?;
    if config.is_live() {
        let openai = OpenAiConfig {
            base_url: config.base_url,
            model: config.model,
            api_key: (!config.api_key.is_empty()).then_some(config.api_key),
            timeout: std::time::Duration::from_secs(120),
            headers: Vec::new(),
        };
        let provider = OpenAiProvider::fixed_endpoint(openai, config.mode == ModelMode::Local)
            .map_err(|error| error.to_string())?;
        Ok(LlmService::from_provider(provider))
    } else {
        Ok(LlmService::from_provider(MockProvider::with_script([
            Reply::tool("run_command", serde_json::json!({ "command": "ls" })),
            Reply::text("See the approval decision and terminal output above."),
        ])))
    }
}

fn desktop_agent() -> ReactAgent {
    ReactAgent::new("agent", AGENT_INSTRUCTIONS).with_guardrails(Guardrails::new().with_turns(8))
}

async fn build_app(
    tx: mpsc::UnboundedSender<UiEvent>,
    repaint: Option<eframe::egui::Context>,
    pending: Pending,
    link: TerminalLink,
    chunk_tx: mpsc::Sender<StreamChunk>,
) -> Result<DesktopEngine, String> {
    let mut app = App::new();
    app.schedule_mut().profile_frames(true);
    app.insert_resource(ExecutionPool::default());
    app.add(ToolsPlugin).await.map_err(|e| e.to_string())?;
    app.add(ObserverPlugin).await.map_err(|e| e.to_string())?;
    let entity = app.world_mut().spawn_with((desktop_agent(),));
    let names: HashMap<Entity, String> = [(entity, "agent".to_string())].into_iter().collect();
    let bus = EventBus {
        tx,
        repaint,
        names: Arc::new(names),
    };

    let terminal = Arc::new(RunInTerminal::new(bus.clone(), link));
    // 固定启动目录，后续 shell 的 cd 或目录更名不会扩大工具权限。
    let workdir = Arc::new(
        cap_std::fs::Dir::open_ambient_dir(".", cap_std::ambient_authority())
            .map_err(|error| format!("cannot open project directory: {error}"))?,
    );
    {
        let registry = app
            .world_mut()
            .resource_mut::<ToolRegistry>()
            .ok_or("tools plugin missing")?;
        registry.register_arc(terminal.clone());
        registry.register(ReadFile {
            bus: bus.clone(),
            workdir: workdir.clone(),
        });
        registry.register(ListDir {
            bus: bus.clone(),
            workdir,
        });
    }

    let react = React::new()
        .with_steps(6)
        .with_approver(GuiApprover {
            bus: bus.clone(),
            pending,
            next_id: AtomicU64::new(1),
        })
        .with_bounded_stream(chunk_tx);
    let app = AgentRuntime::builder(app)
        .react(react)
        .build()
        .await
        .map_err(|e| e.to_string())?
        .into_app();
    Ok(DesktopEngine {
        app,
        bus,
        terminal,
        entity,
    })
}

fn report_learning(app: &App, bus: &EventBus, id: Entity, review: bool) {
    if let Some(state) = app.world().get::<Learning>(id) {
        let key = state
            .experiences()
            .back()
            .filter(|e| review && e.finished && e.feedback.is_none())
            .map(|e| e.key());
        let skill = state
            .evolution()
            .active()
            .map(|s| s.skill.tools().to_vec())
            .unwrap_or_default();
        bus.send(UiEvent::Learning {
            stats: state.stats(),
            skill,
            key,
        });
    }
}

async fn run_worker(
    mut config: ModelConfig,
    repaint: Option<eframe::egui::Context>,
    link: TerminalLink,
    mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    ev_tx: mpsc::UnboundedSender<UiEvent>,
) {
    let mut monitor = xihe::RuntimeMonitor::new(std::time::Duration::from_secs(60), 10);
    let metrics_dir = std::env::var_os("XIHE_METRICS_DIR").map(std::path::PathBuf::from);
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<StreamChunk>(64);
    let DesktopEngine {
        mut app,
        bus,
        terminal,
        entity,
    } = match build_app(
        ev_tx.clone(),
        repaint.clone(),
        pending.clone(),
        link,
        chunk_tx,
    )
    .await
    {
        Ok(engine) => engine,
        Err(error) => {
            let _ = ev_tx.send(UiEvent::Error(error));
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
            return;
        }
    };

    // 延迟建连，缺少密钥时设置面板仍可用。
    let mut active_config = None;
    let mut queued = VecDeque::new();
    loop {
        // 切换配置与提问保持原始顺序，排队中的问题不会被改发到其他端点。
        let command = match queued.pop_front() {
            Some(command) => Some(command),
            None => cmd_rx.recv().await,
        };
        let task = match command {
            Some(UiCommand::Cluster(action)) => {
                let result = async {
                    use xihe::agent_cluster::ClusterControl;
                    let cap = std::env::var("XIHE_CLUSTER_CAPABILITY")
                        .map_err(|_| "missing capability".to_string())?;
                    let mut c = match (
                        std::env::var_os("XIHE_CLUSTER_DB"),
                        std::env::var_os("XIHE_CLUSTER_REMOTE"),
                    ) {
                        (Some(path), None) => ClusterControl::local(path, &cap),
                        (None, Some(config)) => ClusterControl::remote_config(config, &cap),
                        _ => return Err("choose exactly one cluster endpoint".to_string()),
                    }
                    .map_err(|e| e.to_string())?;
                    if std::env::var("XIHE_CLUSTER_MONITOR").as_deref() == Ok("1") {
                        c = c.allow_monitor();
                    }
                    if std::env::var("XIHE_CLUSTER_CANCEL").as_deref() == Ok("1") {
                        c = c.allow_cancel();
                    }
                    if std::env::var("XIHE_CLUSTER_RETRY").as_deref() == Ok("1") {
                        c = c.allow_retry();
                    }
                    if std::env::var("XIHE_CLUSTER_MANAGE").as_deref() == Ok("1") {
                        c = c.allow_management();
                    }
                    if std::env::var("XIHE_CLUSTER_SUBMIT").as_deref() == Ok("1") {
                        c = c.allow_submit();
                    }
                    c.execute(action)
                        .await
                        .map(|v| v.to_string())
                        .map_err(|e| e.to_string())
                }
                .await;
                bus.send(UiEvent::Cluster(result.unwrap_or_else(|e| e)));
                continue;
            }
            Some(UiCommand::Ask(text)) => text,
            Some(UiCommand::Learning(enabled)) => {
                if enabled {
                    if app.world().get::<Learning>(entity).is_none() {
                        app.world_mut()
                            .insert(entity, Learning::new().with_layers(32, 128));
                    }
                    report_learning(&app, &bus, entity, false);
                } else {
                    app.world_mut().remove::<Learning>(entity);
                }
                continue;
            }
            Some(
                action @ (UiCommand::SaveLearning
                | UiCommand::LoadLearning
                | UiCommand::ForgetLearning),
            ) => {
                if let Some(l) = app.world_mut().get_mut::<Learning>(entity) {
                    let result = learning_store::apply(&config, l, &action);
                    let loaded = result.is_ok() && matches!(action, UiCommand::LoadLearning);
                    bus.send(UiEvent::Storage(
                        result.unwrap_or_else(|e| format!("Snapshot error: {e}")),
                    ));
                    if loaded {
                        report_learning(&app, &bus, entity, false);
                    }
                }
                continue;
            }
            Some(UiCommand::Review(key, feedback)) => {
                if let Some(learning) = app.world_mut().get_mut::<Learning>(entity)
                    && learning.feedback(key, feedback)
                {
                    report_learning(&app, &bus, entity, false);
                }
                continue;
            }
            Some(UiCommand::Adaptive(enable)) => {
                if let Some(l) = app.world_mut().get_mut::<Learning>(entity) {
                    l.set_adaptive_policy(enable.then_some(16));
                    report_learning(&app, &bus, entity, true);
                }
                continue;
            }
            Some(UiCommand::Rollback) => {
                if let Some(learning) = app.world_mut().get_mut::<Learning>(entity) {
                    learning.rollback();
                    report_learning(&app, &bus, entity, false);
                }
                continue;
            }
            Some(UiCommand::Reconfigure(next)) => {
                if next != config {
                    if let Some(learning) = app.world_mut().get_mut::<Learning>(entity) {
                        *learning = Learning::new().with_layers(32, 128);
                        report_learning(&app, &bus, entity, false);
                    }
                    active_config = None;
                    config = next;
                }
                continue;
            }
            Some(UiCommand::Cancel | UiCommand::Decide { .. }) => continue,
            Some(UiCommand::Shutdown) | None => return,
        };
        // Mock 脚本每回合重新开始，取消不会把上次的模拟结果交给下一条提问。
        let changed = active_config.as_ref() != Some(&config);
        if changed || !config.is_live() {
            match service_for(&config) {
                Ok(service) => {
                    app.world_mut().insert_resource(service);
                    if changed {
                        // 不把上一个服务的对话与工具输出发送给新服务。
                        *app.world_mut()
                            .get_mut::<ReactAgent>(entity)
                            .expect("desktop agent") = desktop_agent();
                        active_config = Some(config.clone());
                    }
                }
                Err(error) => {
                    bus.send(UiEvent::Error(error));
                    continue;
                }
            }
        }
        app.world_mut()
            .get_mut::<ReactAgent>(entity)
            .expect("desktop agent")
            .push_question(task);
        bus.send(UiEvent::Status {
            agent: "agent".into(),
            status: AgentStatus::Working,
        });
        let stop = app.stop_token().clone();
        let started = std::time::Instant::now();
        let mut shutdown = false;
        let result = {
            // 驱动期间 World 暂存在 Driver 中。停止后仍要等它归还 World。
            let run = app.run(FRAME_BUDGET);
            tokio::pin!(run);
            loop {
                tokio::select! {
                    biased;
                    command = cmd_rx.recv() => match command {
                        Some(UiCommand::Cancel) => {
                            stop.stop("cancelled by user");
                            break run.await;
                        }
                        Some(UiCommand::Shutdown) | None => {
                            shutdown = true;
                            stop.stop("engine shutdown");
                            break run.await;
                        }
                        Some(UiCommand::Decide { id, decision }) => {
                            if let Some(tx) = pending.lock().expect("pending lock").remove(&id) {
                                let _ = tx.send(decision);
                            }
                        }
                        Some(next) => queued.push_back(next),
                    },
                    Some(chunk) = chunk_rx.recv() => bus.send_chunk(chunk),
                    result = &mut run => break result,
                }
            }
        };
        pending.lock().expect("pending lock").clear();
        terminal.cancel_pending().await;
        // 最后一批分片和最终回答可能同时到达，按顺序交付，避免串到下一回合。
        while let Ok(chunk) = chunk_rx.try_recv() {
            if !stop.is_stopped() {
                bus.send_chunk(chunk);
            }
        }
        if shutdown {
            return;
        }
        if stop.is_stopped() {
            // 若取消比第一帧更早，ReAct 尚未来得及更新状态。后续问题应开启新任务。
            let agent = app
                .world_mut()
                .get_mut::<ReactAgent>(entity)
                .expect("desktop agent");
            if agent.status().is_open() {
                agent.fail_with("cancelled by user");
            }
            agent.observe(
                "[Xihe] The user cancelled the previous task. Do not resume it. Commands may have already run.",
            );
            bus.send(UiEvent::Status {
                agent: "agent".into(),
                status: agent.status(),
            });
            app.reset_stop_token();
        } else {
            let agent = app
                .world()
                .get::<ReactAgent>(entity)
                .expect("desktop agent");
            bus.send(UiEvent::Status {
                agent: "agent".into(),
                status: agent.status(),
            });
            if let Some(text) = agent.answer() {
                bus.send(UiEvent::Answer {
                    agent: "agent".into(),
                    text: text.into(),
                });
                report_learning(&app, &bus, entity, true);
            } else if let Some(error) = agent.error() {
                bus.send(UiEvent::Error(error.into()));
            }
        }
        let snapshot = app
            .world()
            .resource::<Observer>()
            .map(Observer::snapshot)
            .unwrap_or_default();
        let success = result.is_ok()
            && !stop.is_stopped()
            && app
                .world()
                .get::<ReactAgent>(entity)
                .is_some_and(|agent| agent.answer().is_some());
        let health = monitor.observe(snapshot, started.elapsed(), success);
        if let Some(dir) = metrics_dir.clone()
            && !matches!(
                tokio::task::spawn_blocking(move || health.publish(&dir)).await,
                Ok(Ok(()))
            )
        {
            bus.send(UiEvent::Storage("Metrics export failed".into()));
        }
        match result {
            Ok(reason) => {
                let last_frame_ms = app
                    .schedule_mut()
                    .frame_timing()
                    .map(|timing| timing.elapsed.as_secs_f32() * 1000.);
                bus.send(UiEvent::EpisodeDone {
                    health,
                    reason,
                    snapshot,
                    last_frame_ms,
                });
            }
            Err(error) => bus.send(UiEvent::Error(error.to_string())),
        }
    }
}
