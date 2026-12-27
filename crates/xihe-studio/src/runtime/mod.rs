mod approval;
mod artifact;
mod budget;
mod context;
mod delegation;
mod generation;
mod mcp;
mod model;
mod progress;
mod provider;
mod schema;
mod team;
mod workflow;
use crate::workspace::DeskSearch;
use crate::workspace::{
    Delegation, FileTools, Recall, Recruit, SkillCatalog, SkillSequence, UseFiles,
};
use crate::{
    Result,
    evolution::Worker,
    extensions::{Market, Toolbox},
    shared::*,
};
pub(crate) use approval::ManualGrants;
pub(crate) use budget::check_branch_count;
pub(crate) use context::History;
use delegation::DelegationTools;
use mcp::ToolInterruption;
pub(crate) use model::ModelConnection;
use model::describe;
pub(crate) use schema::OutputSchema;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
pub(crate) use team::{Advisor, PeerTools};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use xihe_ecs_agent::agent_learning::HostTask;
use xihe_ecs_agent::agent_llm::{ChatMessage, FinishReason, GenerationRequest};

// Check each frame before a subsequent finish or usage frame can hide a failure.
fn check_finish(reason: Option<FinishReason>, has_calls: bool) -> Result<()> {
    match reason {
        Some(FinishReason::Length) => Err("模型输出达到长度上限，回复已截断".into()),
        Some(FinishReason::ContentFilter) => Err("模型服务过滤了本次回复".into()),
        Some(FinishReason::Aborted) => Err("模型服务中止了本次生成".into()),
        Some(FinishReason::ToolCalls) if !has_calls => Err("模型未返回完整的工具调用".into()),
        _ => Ok(()),
    }
}

type BranchStops = Arc<Mutex<std::collections::HashMap<String, oneshot::Sender<()>>>>;
pub(crate) struct Session {
    baseline: progress::Baseline,
    branches: BranchStops,
    gate: Arc<approval::Gate>,
    progress: Arc<Mutex<Turn>>,
    cancel: Option<oneshot::Sender<()>>,
}
// All descendants record their own branch and tool events in the root turn.
// Prompts, model history and the in-progress response stay local to each job.
struct ToolLog {
    turn: Arc<Mutex<Turn>>,
    branch: Option<usize>,
}

pub(crate) struct Job {
    pub store: Option<crate::artifacts::Store>,
    pub inputs: Vec<Artifact>,
    pub allow_artifacts: bool,
    // Availability after applying the current skill's tool restrictions.
    artifact_reader: bool,
    // Continuations may read the prior result, but cannot forward its ID.
    previous_result: Option<Artifact>,
    tool_log: ToolLog,
    mode: PermissionMode,
    pub manual: Option<ManualGrants>,
    pub file_tools: Option<FileTools>,
    pub delegation: Option<Delegation>,
    branches: BranchStops,
    branch_slots: Arc<Semaphore>,
    branch_permit: Option<OwnedSemaphorePermit>,
    pub system: String,
    pub image: Option<String>,
    pub fallback: Option<(Model, Option<String>)>,
    pub peers: Vec<Advisor>,
    pub can_retry_team: bool,
    // Failed or cancelled branches can have side effects before returning a reply.
    invoked: Arc<std::sync::atomic::AtomicBool>,
    pub desk: Desk,
    pub interactive: bool,
    pub learning: Option<HostTask>,
    pub evolution: Option<(Arc<Worker>, String)>,
    agent: Agent,
    model: Model,
    key: Option<String>,
    packages: Vec<(Addon, Value)>,
    history: History,
    market: Market,
    gate: Arc<approval::Gate>,
    progress: Arc<Mutex<Turn>>,
    cancel: Option<oneshot::Receiver<()>>,
}
pub(crate) trait Inference {
    async fn run(&mut self) -> Turn;
}
impl Session {
    pub fn create(
        agent: Agent,
        model: Model,
        key: Option<String>,
        packages: Vec<(Addon, Value)>,
        history: History,
        text: String,
        market: Market,
    ) -> (Self, Job) {
        let branches = BranchStops::default();
        let gate = Arc::new(approval::Gate::default());
        let (tx, rx) = oneshot::channel();
        let progress = Arc::new(Mutex::new(Turn {
            question: text,
            model: model.id.clone(),
            ..Default::default()
        }));
        (
            Self {
                baseline: Default::default(),
                branches: branches.clone(),
                gate: gate.clone(),
                progress: progress.clone(),
                cancel: Some(tx),
            },
            Job {
                store: None,
                inputs: Vec::new(),
                allow_artifacts: false,
                artifact_reader: false,
                previous_result: None,
                tool_log: ToolLog {
                    turn: progress.clone(),
                    branch: None,
                },
                mode: PermissionMode::Manual,
                manual: None,
                file_tools: None,
                delegation: None,
                system: String::new(),
                branches,
                branch_slots: Arc::new(Semaphore::new(budget::MAX_ACTIVE_BRANCHES)),
                branch_permit: None,
                image: None,
                fallback: None,
                peers: vec![],
                can_retry_team: false,
                invoked: Default::default(),
                desk: Desk::default(),
                interactive: true,
                learning: None,
                evolution: None,
                agent,
                model,
                key,
                packages,
                history,
                market,
                gate,
                progress,
                cancel: Some(rx),
            },
        )
    }
    pub fn stop_branch(&self, peer: &str) -> Result<()> {
        self.branches
            .lock()
            .unwrap()
            .remove(peer)
            .ok_or("仅能停止支持取消的运行中协作分支")?
            .send(())
            .map_err(|_| "协作分支已结束".into())
    }
    pub fn stop(&mut self) {
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(());
        }
    }
    pub fn progress(&self) -> Turn {
        let mut turn = self.progress.lock().unwrap().clone();
        turn.approval = self.gate.current();
        if !turn.consulted.is_empty() {
            let stops = self.branches.lock().unwrap();
            for branch in &mut turn.consulted {
                branch.stoppable = branch.status == BranchStatus::Running
                    && stops
                        .get(&branch.stop_key())
                        .is_some_and(|tx| !tx.is_closed());
            }
        }
        turn
    }
}
// Reuse the connections and the turn budget, never a preceding step's authority.
#[derive(Default)]
struct Steps {
    total: usize,
    index: usize,
    previous: Option<String>,
    budget: budget::Budget,
    tool_error: bool,
}

impl Steps {
    fn chained(&self) -> bool {
        self.total > 1
    }
    fn last(&self) -> bool {
        self.index + 1 == self.total
    }
}

trait ModeGuidance {
    fn guidance(self) -> &'static str;
}

impl ModeGuidance for PermissionMode {
    fn guidance(self) -> &'static str {
        match self {
            Self::Plan => {
                "\nPlan 模式下只读分析，禁止执行变更或委托他人执行变更。按需查阅资料，列出目标、涉及的文件、实施步骤、风险和验证方法。信息不足时先提问。提出计划后停下，等待用户选择执行。"
            }
            Self::Auto => {
                "\nAuto 模式下自动执行已授权操作。文件变更仅限当前智能体 workspace/ 内的新建、写入、编辑和移动。禁止删除。需要逐次批准的操作会被拦截，说明未完成项，不能通过其他工具或同伴绕过限制。"
            }
            Self::Manual | Self::AcceptEdits => "",
        }
    }
}

impl Job {
    pub(crate) fn set_mode(&mut self, mode: PermissionMode) {
        self.mode = mode;
        self.progress.lock().unwrap().mode = mode;
        if let Some(files) = &mut self.file_tools {
            files.set_mode(mode);
        }
        self.system.push_str(mode.guidance());
    }

    fn trace(&self, event: RunEvent) {
        self.progress.lock().unwrap().trace.push(event);
    }
}
impl Inference for Job {
    async fn run(&mut self) -> Turn {
        let started = std::time::Instant::now();
        self.trace(RunEvent::Started {
            model: self.model.name.clone(),
            scene: self.agent.scene,
        });
        let cancel = self.cancel.take().unwrap();
        let outcome = tokio::select! {
            _=cancel=>Err("已停止".into()),
            _=tokio::time::sleep(std::time::Duration::from_secs(300))=>Err("任务超时".into()),
            result=self.generate()=>result,
        };
        let mut turn = self.progress.lock().unwrap().clone();
        if turn.interrupt_tools(None)
            && let Some(task) = &mut self.learning
        {
            task.record_denial();
        }
        for branch in &mut turn.consulted {
            if branch.status == BranchStatus::Running {
                branch.status = BranchStatus::Interrupted;
            }
        }
        if self.can_retry_team
            && turn
                .consulted
                .iter()
                .any(|b| b.status == BranchStatus::Interrupted)
        {
            turn.retry_team = true;
        }
        if self.invoked.load(std::sync::atomic::Ordering::Relaxed) {
            turn.retry_team = false;
        }
        turn.trace.push(RunEvent::Finished {
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
        turn.approval = None;
        turn.progress.clear();
        if let Err(e) = outcome {
            turn.error = e
        }
        turn
    }
}
