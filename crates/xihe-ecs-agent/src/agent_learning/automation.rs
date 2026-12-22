//! 在执行前绑定已经验证的只读工作流。实际调用仍经过 ReAct 审批、预算和日志。
use super::*;
use crate::{
    ToolRegistry,
    agent_skill::workflow::{
        Repair, SkillWorkflow, WorkflowCase, WorkflowHistory, WorkflowRejection,
    },
};

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Published {
    history: WorkflowHistory,
    through: u64,
    #[cfg_attr(feature = "persist", serde(default))]
    attempts: usize,
    #[cfg_attr(feature = "persist", serde(default))]
    repair: Option<Repair>,
}
impl Published {
    pub(super) fn withdraw(&mut self, version: u64, now: u64) {
        if self.history.active_version() == Some(version) {
            self.history.rollback();
            self.through = now;
            self.repair = None;
        }
    }
}
impl Learning {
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
        let version =
            saved
                .history
                .publish_checked(flow, registry, cases, self.policy.max_versions)?;
        saved.through = self.started;
        saved.repair = None;
        Some(version)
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
    allowed: Vec<String>,
    attempts: usize,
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
        self.author = Some(Author {
            service,
            spec: spec.into(),
            allowed: allowed.into_iter().map(Into::into).collect(),
            attempts,
        });
        self
    }
    async fn generate(&self, ctx: &SystemContext, author: &Author) {
        let Some((registry, stamp, traces, repair)) = ctx
            .world
            .with_existing(&self.access(), |world| {
                let registry = world.resource::<ToolRegistry>()?.clone();
                let l = world.get::<Learning>(self.entity)?;
                let accepted = l.records.iter().rev().filter(|e| {
                    e.feedback == Some(Feedback::Accepted)
                        && e.workflow_version.is_none()
                        && e.tool_errors == 0
                        && e.spend.denied == 0
                        && !e.control
                });
                let mut accepted = accepted.peekable();
                let last = accepted.peek()?.id;
                if self.cases.len() < 2
                    || l.workflows.as_ref().is_some_and(|saved| {
                        saved.attempts >= author.attempts
                            || (last <= saved.through && saved.repair.is_none())
                    })
                    || author.attempts == 0
                {
                    return None;
                }
                let evidence: Vec<_> = accepted.take(self.minimum.max(8)).collect();
                if evidence.len() < self.minimum {
                    return None;
                }
                let traces: Vec<_> = evidence
                    .iter()
                    .filter_map(|e| e.skill.clone())
                    .take(8)
                    .collect();
                let l = world.get_mut::<Learning>(self.entity)?;
                let saved = l.workflows.get_or_insert_with(Default::default);
                saved.attempts += 1;
                Some((registry, l.identity.clone(), traces, saved.repair.clone()))
            })
            .await
        else {
            return;
        };
        let compiler = crate::agent_skill::workflow::SkillCompiler::new(
            &registry,
            author.allowed.iter().cloned(),
        );
        let program = tokio::select! {
            _=ctx.stop_token().wait()=>return,
            r=compiler.revise(&author.service,&author.spec,&traces,repair.as_ref())=>r
        };
        ctx.world
            .with_existing(&self.access(), |world| {
                let registry = world.resource::<ToolRegistry>()?.clone();
                let l = world
                    .get_mut::<Learning>(self.entity)
                    .filter(|l| Arc::ptr_eq(&l.identity, &stamp))?;
                let saved = l.workflows.as_mut()?;
                let result = match &program {
                    Some(flow) if saved.history.matches(flow) => Ok(()),
                    Some(flow) => saved
                        .history
                        .validate_and_publish(
                            flow.clone(),
                            &registry,
                            &self.cases,
                            l.policy.max_versions,
                        )
                        .map(|_| ()),
                    None => Err(WorkflowRejection::InvalidProgram),
                };
                saved.repair = match result {
                    Ok(()) => {
                        saved.through = l.started;
                        None
                    }
                    Err(WorkflowRejection::InvalidFixtures) => None,
                    Err(reason) if saved.attempts < author.attempts => {
                        Some(Repair::new(reason, program.as_ref()))
                    }
                    Err(_) => None,
                };
                Some(())
            })
            .await;
    }
}
#[async_trait::async_trait]
impl System for WorkflowSystem {
    fn name(&self) -> &str {
        "workflow"
    }
    fn access(&self) -> Access {
        let s = Shard::of(self.entity);
        Access::write_shard::<Learning>(s)
            .and_write_shard::<ReactAgent>(s)
            .and_read_resource::<ToolRegistry>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        if let Some(author) = &self.author {
            self.generate(&ctx, author).await;
        }
        ctx.world
            .with_existing(&self.access(), |world| {
                let Some(registry) = world.resource::<ToolRegistry>().cloned() else {
                    return;
                };
                let Some(agent) = world.get::<ReactAgent>(self.entity) else {
                    return;
                };
                let input = agent.workflow_input.clone();
                let task = agent.task_id();
                let Some(l) = world.get_mut::<Learning>(self.entity) else {
                    return;
                };
                let mut saved = l.workflows.take().unwrap_or_default();
                if let Some(last) = l.experiences().iter().rev().find(|e| {
                    e.feedback == Some(Feedback::Accepted) && e.workflow_version.is_none()
                }) && last.id > saved.through
                {
                    saved.through = last.id;
                    if let Some(flow) = l.mine_workflow(&registry, self.minimum)
                        && !saved.history.matches(&flow)
                        && saved
                            .history
                            .publish_checked(flow, &registry, &self.cases, l.policy.max_versions)
                            .is_some()
                    {
                        saved.repair = None;
                    }
                }
                let run = input
                    .as_ref()
                    .and_then(|data| saved.history.start(&task.to_string(), data, &registry));
                l.workflows = Some(saved);
                if input.is_some()
                    && let Some(a) = world.get_mut::<ReactAgent>(self.entity)
                {
                    a.workflow_input = None;
                    if a.turns() == 0 && a.status() == AgentStatus::Working {
                        a.workflow = run.map(Box::new);
                    }
                }
            })
            .await;
        Ok(())
    }
}
