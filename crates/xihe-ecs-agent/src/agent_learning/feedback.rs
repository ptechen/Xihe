use super::*;

/// 接收与单次经验绑定的宿主反馈。
pub trait FeedbackReceiver {
    /// 拒绝过期、重复、其他实体和失败任务的反馈。
    fn feedback(&mut self, key: ExperienceId, feedback: Feedback) -> bool;
}

impl FeedbackReceiver for Learning {
    fn feedback(&mut self, key: ExperienceId, feedback: Feedback) -> bool {
        let Some(index) = self.records.iter().position(|r| r.key == key) else {
            return false;
        };
        let record = &mut self.records[index];
        if !record.finished || record.feedback.is_some() {
            return false;
        }
        Arc::make_mut(&mut self.identity);
        record.feedback = Some(feedback);
        if feedback == Feedback::Accepted
            && record.workflow_version.is_none()
            && let Some(workflows) = &mut self.workflows
        {
            workflows.accept_evidence(record.id);
        }
        if matches!(feedback, Feedback::Rejected | Feedback::Correct(_))
            && let Some(v) = record.workflow_version
            && let Some(w) = &mut self.workflows
        {
            w.withdraw(v, self.started);
        }
        if record.revision == self.evolution.revision() {
            if !record.control
                && record.spend.denied == 0
                && !matches!(feedback, Feedback::Prefer(_))
                && let Some(adaptive) = &mut self.adaptive
                && record.id > adaptive.since
            {
                adaptive.observe(
                    feedback == Feedback::Accepted && record.tool_errors == 0,
                    &mut self.policy,
                    self.started,
                );
            }
            if feedback == Feedback::Accepted
                && record.reused
                && let Some(c) = &mut self.canary
            {
                c.confirmed = c.confirmed.saturating_add(1);
            }
            if matches!(feedback, Feedback::Rejected | Feedback::Correct(_)) {
                self.progress = None;
            }
        }
        if let Some(memory) = &mut self.layers {
            memory.digest(record, self.started);
        }
        if !matches!(feedback, Feedback::Prefer(_))
            && !(record.control
                && self
                    .evolution
                    .active()
                    .is_some_and(|a| record.skill.as_ref() == Some(&a.skill)))
        {
            self.evolution.evaluate(
                &self.records[index],
                &self.records,
                self.started,
                &self.policy,
                self.benchmark_required,
            );
        }
        self.review_active_strategy();
        if let Some(minimum) = self.mining
            && feedback == Feedback::Accepted
            && self.evolution.candidate().is_none()
            && self.records[index].revision == self.evolution.revision()
            && self.records[index].skill.is_some()
            && let Some(skill) = self.common_skill(minimum)
            && self
                .evolution
                .active()
                .is_none_or(|s| skill.tools().len() < s.skill.tools().len())
            && self.records[index].skill.as_ref().is_some_and(|s| {
                s.tools()
                    .windows(skill.tools().len())
                    .any(|w| w == skill.tools())
            })
        {
            self.propose(skill);
        }
        true
    }
}
