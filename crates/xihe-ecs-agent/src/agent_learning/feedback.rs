use super::*;

/// 从宿主反馈中区分任务验收与回答风格偏好。
pub trait FeedbackOutcome {
    /// 通过和纠正分别返回真和假，单纯的偏好不参与计分。
    fn acceptance(self) -> Option<bool>;
}

impl FeedbackOutcome for Feedback {
    fn acceptance(self) -> Option<bool> {
        match self {
            Self::Accepted => Some(true),
            Self::Rejected | Self::Correct(_) => Some(false),
            Self::Prefer(_) => None,
        }
    }
}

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
        let accepted = feedback.acceptance();
        if accepted == Some(true)
            && record.workflow_version.is_none()
            && let Some(workflows) = &mut self.workflows
        {
            workflows.accept_evidence(record.id);
        }
        if accepted == Some(false)
            && let Some(v) = record.workflow_version
            && let Some(w) = &mut self.workflows
        {
            w.withdraw(v, self.started);
        }
        if record.revision == self.evolution.revision() {
            if !record.control
                && record.spend.denied == 0
                && accepted.is_some()
                && let Some(adaptive) = &mut self.adaptive
                && record.id > adaptive.since
            {
                adaptive.observe(
                    accepted == Some(true) && record.tool_errors == 0,
                    &mut self.policy,
                    self.started,
                );
            }
            if accepted == Some(true)
                && record.reused
                && let Some(c) = &mut self.canary
            {
                c.confirmed = c.confirmed.saturating_add(1);
            }
            if accepted == Some(false) {
                self.progress = None;
            }
        }
        if let Some(memory) = &mut self.layers {
            memory.digest(record, self.started);
        }
        if accepted.is_some()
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
            && accepted == Some(true)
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

#[test]
fn preference_changes_never_score_a_procedure() {
    assert_eq!(Feedback::Accepted.acceptance(), Some(true));
    assert_eq!(Feedback::Rejected.acceptance(), Some(false));
    assert_eq!(
        Feedback::Correct(Reflection::CheckArguments).acceptance(),
        Some(false)
    );
    assert_eq!(Feedback::Prefer(AnswerStyle::Default).acceptance(), None);
}
