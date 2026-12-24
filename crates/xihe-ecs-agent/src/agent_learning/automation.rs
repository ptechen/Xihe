//! 在执行前绑定已经验证的只读工作流。实际调用仍经过 ReAct 审批、预算和日志。
use super::*;
use crate::{
    ToolRegistry, Work,
    agent_skill::workflow::{
        Repair, SkillCompiler, SkillValidator, SkillWorkflow, WorkflowCase, WorkflowHistory,
        WorkflowRejection,
    },
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Published {
    history: WorkflowHistory,
    // 只有发布和撤回定义证据边界。扫描过一次不能屏蔽迟到的验收。
    through: u64,
    #[cfg_attr(feature = "persist", serde(default))]
    scanned: bool,
    #[cfg_attr(feature = "persist", serde(default))]
    attempts: usize,
    // 仅当前请求可以写回。进程恢复、手动发布或撤回后，旧请求都不再有效。
    #[cfg_attr(feature = "persist", serde(skip))]
    in_flight: Option<usize>,
    #[cfg_attr(feature = "persist", serde(default))]
    repair: Option<Repair>,
}
impl Published {
    pub(super) fn accept_evidence(&mut self, task: u64) {
        if task > self.through {
            self.scanned = false;
        }
    }

    fn needs_scan(&self, last: u64) -> bool {
        !self.scanned && last > self.through
    }

    /// 由三种来源共享。只有成功发布或确认同一版本才能结束修复。
    fn install(
        &mut self,
        flow: SkillWorkflow,
        registry: &ToolRegistry,
        cases: &[WorkflowCase],
        keep: usize,
        through: u64,
    ) -> Result<Option<u64>, WorkflowRejection> {
        let version = if self.history.matches(&flow) {
            // 宿主可能已更换留出用例或工具注册表，复用版本前仍须验收。
            cases.validate(&flow, registry)?;
            None
        } else {
            Some(
                self.history
                    .validate_and_publish(flow, registry, cases, keep)?,
            )
        };
        self.through = through;
        self.in_flight = None;
        self.scanned = true;
        self.repair = None;
        Ok(version)
    }

    pub(super) fn withdraw(&mut self, version: u64, now: u64) {
        if self.history.active_version() == Some(version) {
            self.history.rollback();
            self.in_flight = None;
            self.through = now;
            self.scanned = true;
            self.repair = None;
        }
    }
}
impl Learning {
    fn workflow_evidence(
        &self,
        minimum: usize,
        attempts: usize,
    ) -> Option<impl Iterator<Item = &Experience>> {
        let mut accepted = self
            .records
            .iter()
            .rev()
            .filter(|e| {
                e.feedback == Some(Feedback::Accepted)
                    && e.workflow_version.is_none()
                    && e.tool_errors == 0
                    && e.spend.denied == 0
                    && !e.control
            })
            .peekable();
        let last = accepted.peek()?.id;
        if self.workflows.as_ref().is_some_and(|saved| {
            saved.attempts >= attempts || (!saved.needs_scan(last) && saved.repair.is_none())
        }) {
            return None;
        }
        accepted.clone().nth(minimum - 1)?;
        Some(accepted.take(minimum.max(8)))
    }

    fn discover_workflow(
        &mut self,
        registry: &ToolRegistry,
        minimum: usize,
        cases: &[WorkflowCase],
    ) {
        let Some(last) = self
            .records
            .iter()
            .rev()
            .find(|e| e.feedback == Some(Feedback::Accepted) && e.workflow_version.is_none())
            .map(|e| e.id)
        else {
            return;
        };
        let saved = self.workflows.get_or_insert_with(Default::default);
        // 保留证据，等宿主补齐工具或修正用例后再扫描。
        if !saved.needs_scan(last) || cases.validate_fixtures(registry).is_err() {
            return;
        }
        saved.scanned = true;
        if let Some(flow) = self.mine_workflow(registry, minimum) {
            let saved = self.workflows.get_or_insert_with(Default::default);
            let _ = saved.install(flow, registry, cases, self.policy.max_versions, last);
        }
    }

    pub(super) fn checked_program(&self) -> Option<&SkillWorkflow> {
        self.workflows.as_ref()?.history.checked_flow()
    }
    /// 只读自动工作流的已验证版本。
    pub fn workflow_version(&self) -> Option<u64> {
        self.workflows.as_ref()?.history.active_version()
    }
    /// 在宿主提供的独立测试集里验证程序，覆盖所有步骤和恢复分支后才切换版本。
    pub fn publish_program(
        &mut self,
        flow: crate::agent_skill::workflow::SkillWorkflow,
        registry: &ToolRegistry,
        cases: &[WorkflowCase],
    ) -> Option<u64> {
        let saved = self.workflows.get_or_insert_with(Default::default);
        if saved.history.matches(&flow) {
            return None;
        }
        saved
            .install(
                flow,
                registry,
                cases,
                self.policy.max_versions,
                self.started,
            )
            .ok()
            .flatten()
    }
    /// 手动撤回当前工作流，等待新证据。
    pub fn withdraw_workflow(&mut self) -> bool {
        let Some(v) = self.workflow_version() else {
            return false;
        };
        self.workflows.as_mut().unwrap().withdraw(v, self.started);
        true
    }
}

/// 在 ReAct 前安装。对指定实体自动提取、验收和发布，只有 ask_workflow 才执行。
pub struct WorkflowSystem {
    entity: Entity,
    minimum: usize,
    cases: Vec<WorkflowCase>,
    author: Option<Author>,
}
struct Author {
    service: crate::LlmService,
    spec: String,
    allowed: BTreeSet<String>,
    attempts: usize,
}
/// 生成器在 ReAct 前运行，验收在 ReAct 后运行。只唤醒已授权且证据充足的实体。
#[derive(Clone, Default)]
pub(crate) struct WorkflowSchedule {
    limits: BTreeMap<Entity, (usize, usize)>,
}

impl WorkflowSchedule {
    pub(crate) fn register(&mut self, system: &WorkflowSystem, world: &mut crate::World) {
        let Some(author) = &system.author else { return };
        let id = system.entity;
        self.limits.insert(id, (system.minimum, author.attempts));
        // 检查点保存证据和修复预算，宿主重新授权后恢复调度。
        if world.get::<Learning>(id).is_some_and(|l| self.ready(id, l)) {
            Self::set(Work::ensure(world), id, true);
        }
    }

    pub(super) fn enabled(&self) -> bool {
        !self.limits.is_empty()
    }

    pub(super) fn ready(&self, id: Entity, learning: &Learning) -> bool {
        self.limits.get(&id).is_some_and(|&(minimum, attempts)| {
            learning.workflow_evidence(minimum, attempts).is_some()
        })
    }

    pub(super) fn set(work: &mut Work, id: Entity, pending: bool) {
        work.set_owned(format!("workflow:{id}"), pending, "workflow");
    }
}

impl WorkflowSystem {
    /// 每条候选至少需要两个真实独立任务及两个宿主提供的留出用例。
    pub fn new(entity: Entity, minimum: usize, cases: Vec<WorkflowCase>) -> Self {
        Self {
            entity,
            minimum: minimum.max(2),
            cases,
            author: None,
        }
    }
    /// 依据规格和验收过的工具名序列生成只读程序。下一帧根据失败类别修正，
    /// 预算和待修正的参数映射随学习快照保存。
    pub fn with_author(
        mut self,
        service: crate::LlmService,
        spec: impl Into<String>,
        allowed: impl IntoIterator<Item = impl Into<String>>,
        attempts: usize,
    ) -> Self {
        // 生成器无法修正宿主提供的用例，先检查再消耗模型预算。
        let spec = spec.into();
        let allowed: BTreeSet<_> = allowed.into_iter().map(Into::into).collect();
        self.author = (attempts > 0
            && SkillCompiler::valid_spec(&spec)
            && WorkflowCase::valid_set(&self.cases)
            && self
                .cases
                .iter()
                .flat_map(|case| &case.expected)
                .all(|(name, ..)| allowed.contains(name)))
        .then(|| Author {
            service,
            spec,
            allowed,
            attempts,
        });
        self
    }

    /// 仅当本帧生成失败且还有修复预算时，申请继续调度。
    async fn generate(&self, ctx: &SystemContext, author: &Author) -> bool {
        let Some((registry, stamp, attempt, traces, repair)) = ctx
            .world
            .with_existing(&self.access(), |world| {
                let registry = world.resource::<ToolRegistry>()?.clone();
                let l = world.get::<Learning>(self.entity)?;
                let evidence = l.workflow_evidence(self.minimum, author.attempts)?;
                self.cases.validate_fixtures(&registry).ok()?;
                let traces: Vec<_> = evidence.filter_map(|e| e.skill.clone()).take(8).collect();
                let l = world.get_mut::<Learning>(self.entity)?;
                let saved = l.workflows.get_or_insert_with(Default::default);
                saved.attempts += 1;
                saved.in_flight = Some(saved.attempts);
                Some((
                    registry,
                    l.identity.clone(),
                    saved.attempts,
                    traces,
                    saved.repair.clone(),
                ))
            })
            .await
        else {
            return false;
        };
        let compiler = SkillCompiler::new(&registry, author.allowed.iter().cloned());
        let program = tokio::select! {
            _=ctx.stop_token().wait()=>return false,
            r=compiler.revise(&author.service,&author.spec,&traces,repair.as_ref())=>r
        };
        ctx.world
            .with_existing(&self.access(), |world| {
                let registry = world.resource::<ToolRegistry>()?.clone();
                let l = world
                    .get_mut::<Learning>(self.entity)
                    .filter(|l| Arc::ptr_eq(&l.identity, &stamp))?;
                let saved = l.workflows.as_mut()?;
                if saved.in_flight != Some(attempt) {
                    return None;
                }
                saved.in_flight = None;
                let result = program
                    .as_ref()
                    .ok_or(WorkflowRejection::InvalidProgram)
                    .and_then(|flow| {
                        saved.install(
                            flow.clone(),
                            &registry,
                            &self.cases,
                            l.policy.max_versions,
                            l.started,
                        )
                    });
                if let Err(reason) = result {
                    saved.repair = (!matches!(reason, WorkflowRejection::InvalidFixtures)
                        && saved.attempts < author.attempts)
                        .then(|| Repair::new(reason, program.as_ref()));
                }
                Some(saved.repair.is_some())
            })
            .await
            .unwrap_or(false)
    }
}
#[async_trait::async_trait]
impl System for WorkflowSystem {
    fn name(&self) -> &str {
        "workflow"
    }
    fn access(&self) -> Access {
        let s = Shard::of(self.entity);
        let access = Access::write_shard::<Learning>(s)
            .and_write_shard::<ReactAgent>(s)
            .and_read_resource::<ToolRegistry>();
        if self.author.is_some() {
            access.and_write_resource::<Work>()
        } else {
            access
        }
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        let retry = match &self.author {
            Some(author) => self.generate(&ctx, author).await,
            None => false,
        };
        let pending = ctx
            .world
            .with_existing(&self.access(), |world| {
                let registry = world.resource::<ToolRegistry>()?.clone();
                let agent = world.get::<ReactAgent>(self.entity)?;
                let input = agent.workflow_input.clone();
                let task = agent.task_id();
                let l = world.get_mut::<Learning>(self.entity)?;
                l.discover_workflow(&registry, self.minimum, &self.cases);
                // 同一帧从真实轨迹发布的程序也会结束修复。
                let pending = retry && l.workflows.as_ref().is_some_and(|w| w.repair.is_some());
                let run = input.as_ref().and_then(|data| {
                    l.workflows
                        .as_ref()?
                        .history
                        .start(&task.to_string(), data, &registry)
                });
                if input.is_some()
                    && let Some(a) = world.get_mut::<ReactAgent>(self.entity)
                {
                    a.workflow_input = None;
                    if a.turns() == 0 && a.status() == AgentStatus::Working {
                        a.workflow = run.map(Box::new);
                    }
                }
                Some(pending)
            })
            .await;
        if self.author.is_some() {
            ctx.world
                .with_resource_or_default::<Work, _>(|work| {
                    WorkflowSchedule::set(work, self.entity, pending == Some(true));
                })
                .await;
        }
        Ok(())
    }
}
