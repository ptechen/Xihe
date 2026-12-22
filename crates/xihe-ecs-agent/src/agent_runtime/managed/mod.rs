//! 将常用系统按因果顺序装配。所有模型、工具和评测权限由宿主提供。
mod builder;
use crate::{
    agent_learning::ExperienceRecorder,
    ecs_schedule::{SysResult, SystemError},
    *,
};
pub use builder::RuntimeBuilder;

/// 持有一个 App 的运行时，提供任务、验收、回滚及事件循环入口。
pub struct AgentRuntime {
    app: App,
    react_owner: String,
}
fn err(msg: &str) -> SystemError {
    SystemError::new("agent_runtime", msg)
}
impl AgentRuntime {
    pub(crate) fn request_frame(&mut self) {
        Work::ensure(self.app.world_mut()).begin_owned("agents", &self.react_owner);
    }
    /// 返回底层应用，保留所有已安装系统。
    pub fn into_app(self) -> App {
        self.app
    }
    /// 查询世界、指标和调度状态。
    pub fn app(&self) -> &App {
        &self.app
    }
    /// 宿主在帧之间可继续装配应用。
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }
    pub(crate) fn check_submit(&self, id: Entity, question: &str) -> SysResult {
        let world = self.app.world();
        let a = world
            .get::<ReactAgent>(id)
            .ok_or_else(|| err("unknown agent"))?;
        if question.trim().is_empty()
            || (a.status().is_open() && a.status() != AgentStatus::Idle)
            || world
                .resource::<TaskGraph>()
                .is_some_and(|g| g.dispatch_order(id, a).is_some())
        {
            return Err(err("empty task or agent busy"));
        }
        Ok(())
    }
    /// 提交新任务。拒绝覆盖正在执行、等待授权或尚未被任务图回收的任务。
    pub fn submit(&mut self, id: Entity, question: &str) -> SysResult {
        self.submit_with_prefix(id, question, "")
    }
    /// 仅为本任务的用户消息添加策略提示，原问题独立进入会话历史。
    pub fn submit_with_prefix(&mut self, id: Entity, question: &str, prefix: &str) -> SysResult {
        self.check_submit(id, question)?;
        let agent = self
            .app
            .world_mut()
            .get_mut::<ReactAgent>(id)
            .expect("checked agent");
        agent.push_question(question);
        agent.conversation_mut().set_task_prefix(prefix);
        self.request_frame();
        Ok(())
    }
    /// 在帧边界取消当前任务并采集已有的学习记录。已提交的外部副作用无法撤销。
    pub fn cancel(&mut self, id: Entity) -> bool {
        let world = self.app.world_mut();
        let journal = world.resource::<Journal>().cloned();
        let Some(a) = world.get_mut::<ReactAgent>(id).filter(|a| {
            matches!(
                a.status(),
                AgentStatus::Working | AgentStatus::AwaitingApproval
            )
        }) else {
            return false;
        };
        a.cancel_by_host(journal.as_ref());
        // 宿主可能在下一帧前再次提交，必须在任务 ID 和开销重置前消费 trial。
        world.edit_selected::<Learning, _>(&[id], |entity, learning, others| {
            if let Some(agent) = others.get::<ReactAgent>(entity) {
                learning.collect(agent);
            }
        });
        self.request_frame();
        true
    }
    fn update_learning(&mut self, id: Entity, change: impl FnOnce(&mut Learning) -> bool) -> bool {
        let changed = self
            .app
            .world_mut()
            .get_mut::<Learning>(id)
            .is_some_and(change);
        if changed {
            self.request_frame();
        }
        changed
    }
    /// 为指定经验提供一次验收结论。下一帧会触发反思、学习和评测。
    pub fn review(&mut self, id: Entity, key: ExperienceId, verdict: Feedback) -> bool {
        self.update_learning(id, |l| l.feedback(key, verdict))
    }
    /// 撤回指定实体的当前策略。
    pub fn rollback(&mut self, id: Entity) -> bool {
        self.update_learning(id, Learning::rollback)
    }
    /// 推进有限帧，授予模型及工具的权限由各实体 Guardrails 约束。
    pub async fn run(&mut self, frames: u64) -> SysResult<StopReason> {
        self.app.run(frames).await
    }
    /// 等待定时和外部事件。
    pub async fn listen(&mut self, frames: u64) -> SysResult<StopReason> {
        self.app.run_events(frames).await
    }
}
