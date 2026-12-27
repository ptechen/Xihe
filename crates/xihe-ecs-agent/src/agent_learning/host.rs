//! 供自行处理流式输出和工具调度的宿主使用，与 ECS 共享经验采集和验收机制。
use super::*;
use std::time::Instant;

/// 同一组件可同时处理多个宿主任务。宿主自行驱动推理时使用，勿与 ECS 调度混用。
pub trait HostLearning {
    /// 开始任务并冻结当时的偏好与策略。不会保留问题原文。
    fn begin_host_task(&mut self) -> HostTask;
    /// 完成一次任务。仅接收本实例签发的任务，取消或出错时传 false。
    fn finish_host_task(&mut self, task: HostTask, finished: bool) -> Option<&Experience>;
}

/// 单次宿主任务的记账凭据。只记录工具名和计数，不持有对话或工具参数。
pub struct HostTask {
    member: Arc<()>,
    trial: Trial,
    version: Option<u64>,
    start: Instant,
    errors: usize,
    spend: Spend,
}

impl HostLearning for Learning {
    fn begin_host_task(&mut self) -> HostTask {
        HostTask {
            member: self.member.clone(),
            version: self.evolution().active().map(|s| s.version),
            trial: self.start_trial(self.started + 1, false, || ""),
            start: Instant::now(),
            errors: 0,
            spend: Spend::default(),
        }
    }

    fn finish_host_task(&mut self, task: HostTask, finished: bool) -> Option<&Experience> {
        if !Arc::ptr_eq(&self.member, &task.member) {
            return None;
        }
        Arc::make_mut(&mut self.identity);
        let id = task.trial.task;
        self.record_trial(
            task.trial,
            id,
            finished,
            task.spend,
            task.errors,
            task.start.elapsed(),
            None,
        )
    }
}

impl HostTask {
    /// 下一次 guide 会实际建议的策略版本。任务启动后切换版本不影响此值。
    pub fn suggested_version(&self, request: &GenerationRequest) -> Option<u64> {
        self.trial
            .suggestion
            .as_ref()
            .filter(|skill| self.spend.turns == 0 && skill.visible(&request.tools))
            .and(self.version)
    }

    /// 在每轮独立构建的请求上添加提示。仅首轮可建议所有步骤都可用的流程。
    pub fn guide(&mut self, request: &mut GenerationRequest) {
        if let Some(text) = Learning::trial_advice(&self.trial, self.spend.turns, request) {
            Learning::apply_advice(request, &text);
        }
        self.spend.turns += 1;
    }

    /// 计入服务报告的用量，流式增量只累计一次。
    pub fn usage(&mut self, usage: &crate::agent_llm::TokenUsage) {
        self.spend.input_tokens = self.spend.input_tokens.saturating_add(usage.prompt_tokens);
        self.spend.output_tokens = self
            .spend
            .output_tokens
            .saturating_add(usage.completion_tokens);
    }

    /// 按执行顺序记录工具结果。失败的流程不能晋级。
    pub fn record_tool(&mut self, name: &str, ok: bool) {
        if !ok {
            self.errors += 1;
            self.trial.failed_step = Some(self.trial.trace.len());
        }
        self.trial.trace.record(name);
        self.spend.record_tool_call();
    }

    /// 计入协作者执行失败的工具，不把协作者的操作当作本智能体可复用的步骤。
    pub fn record_contributor_error(&mut self) {
        self.errors += 1;
        self.spend.record_tool_call();
    }

    /// 工具被拒绝，未实际执行。
    pub fn record_denial(&mut self) {
        self.spend.record_denial();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_llm::ToolDescriptor;

    fn run(memory: &mut Learning, mut task: HostTask, review: Feedback) {
        task.record_tool("clock", true);
        let key = memory.finish_host_task(task, true).unwrap().key();
        assert!(memory.feedback(key, review));
    }

    #[test]
    fn parallel_trials_cannot_validate_a_candidate_created_after_they_started() {
        let mut memory = Learning::new();
        let delayed = memory.begin_host_task();
        for _ in 0..2 {
            let task = memory.begin_host_task();
            run(&mut memory, task, Feedback::Accepted);
        }
        assert!(memory.evolution().candidate().is_some());
        assert_eq!(memory.evolution().transition_evidence(), &[2, 3]);
        run(&mut memory, delayed, Feedback::Accepted);
        assert!(memory.evolution().active().is_none());
        assert_eq!(memory.experiences().front().unwrap().sequence(), 1);
        let fresh = memory.begin_host_task();
        run(&mut memory, fresh, Feedback::Accepted);
        assert!(memory.evolution().active().is_some());
        assert_eq!(memory.evolution().transition_evidence(), &[4]);

        let mut hidden = GenerationRequest::new("model");
        memory.begin_host_task().guide(&mut hidden);
        assert!(hidden.messages.is_empty());
        let available =
            GenerationRequest::new("model").with_tools(vec![ToolDescriptor::new("clock", "time")]);
        let mut task = memory.begin_host_task();
        let mut first = available.clone();
        task.guide(&mut first);
        assert!(first.messages[0].content.contains("clock"));
        let mut next = available;
        task.guide(&mut next);
        assert!(next.messages.is_empty());
        let frozen = memory.begin_host_task();
        assert!(memory.rollback());
        assert!(memory.evolution().transition_evidence().is_empty());
        assert_eq!(frozen.suggested_version(&next), Some(1));
        assert_eq!(memory.begin_host_task().suggested_version(&next), None);
        run(&mut memory, task, Feedback::Accepted);
        assert!(memory.evolution().active().is_none());
        assert!(memory.experiences().back().unwrap().reused);
    }

    #[test]
    fn failed_denied_cancelled_or_foreign_tasks_cannot_supply_tool_evidence() {
        let mut memory = Learning::new();
        let foreign = Learning::new().begin_host_task();
        assert!(memory.finish_host_task(foreign, true).is_none());
        let mut failed = memory.begin_host_task();
        failed.record_tool("clock", false);
        let record = memory.finish_host_task(failed, true).unwrap();
        assert!(record.skill.is_none());
        assert_eq!(record.reflection(), Some(Reflection::CheckArguments));
        let mut denied = memory.begin_host_task();
        denied.record_tool("clock", true);
        denied.record_denial();
        let record = memory.finish_host_task(denied, true).unwrap();
        assert!(record.skill.is_none());
        assert_eq!(record.reflection(), Some(Reflection::RespectDenial));
        let cancelled = memory.begin_host_task();
        let key = memory.finish_host_task(cancelled, false).unwrap().key();
        assert!(!memory.feedback(key, Feedback::Accepted));
    }
}
