//! 在执行前绑定已经验证的只读工作流。实际调用仍经过 ReAct 审批、预算和日志。
use super::*;
use crate::{
    ToolRegistry,
    agent_skill::workflow::{WorkflowCase, WorkflowHistory},
};

#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Published {
    history: WorkflowHistory,
    through: u64,
}
impl Published {
    pub(super) fn withdraw(&mut self, version: u64, now: u64) {
        if self.history.active_version() == Some(version) {
            self.history.rollback();
            self.through = now;
        }
    }
}
impl Learning {
    /// 只读自动工作流的已验证版本。
    pub fn workflow_version(&self) -> Option<u64> {
        self.workflows.as_ref()?.history.active_version()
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
}
impl WorkflowSystem {
    /// 每条候选至少需要两个真实独立任务及两个宿主提供的留出用例。
    pub fn new(entity: Entity, minimum: usize, cases: Vec<WorkflowCase>) -> Self {
        Self {
            entity,
            minimum: minimum.max(2),
            cases,
        }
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
                    {
                        saved.history.publish_checked(
                            flow,
                            &registry,
                            &self.cases,
                            l.policy.max_versions,
                        );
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
