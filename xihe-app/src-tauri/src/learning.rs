use crate::{Result, shared::*};
use serde::{Deserialize, Serialize};
use xihe_ecs_agent::agent_learning::{
    AnswerStyle, Feedback, FeedbackReceiver, HostLearning, HostTask, Learning, Reflection,
    StrategyRollback,
};

impl From<Review> for Feedback {
    fn from(value: Review) -> Self {
        match value {
            Review::Helpful => Self::Accepted,
            Review::Unhelpful => Self::Rejected,
            Review::CheckArguments => Self::Correct(Reflection::CheckArguments),
            Review::VerifyResult => Self::Correct(Reflection::VerifyResult),
            Review::RespectDenial => Self::Correct(Reflection::RespectDenial),
            Review::Concise => Self::Prefer(AnswerStyle::Concise),
            Review::ExplainSteps => Self::Prefer(AnswerStyle::ExplainSteps),
            Review::DefaultStyle => Self::Prefer(AnswerStyle::Default),
        }
    }
}

impl From<Feedback> for Review {
    fn from(value: Feedback) -> Self {
        match value {
            Feedback::Accepted => Self::Helpful,
            Feedback::Rejected => Self::Unhelpful,
            Feedback::Correct(Reflection::CheckArguments) => Self::CheckArguments,
            Feedback::Correct(Reflection::VerifyResult) => Self::VerifyResult,
            Feedback::Correct(Reflection::RespectDenial) => Self::RespectDenial,
            Feedback::Prefer(AnswerStyle::Concise) => Self::Concise,
            Feedback::Prefer(AnswerStyle::ExplainSteps) => Self::ExplainSteps,
            Feedback::Prefer(AnswerStyle::Default) => Self::DefaultStyle,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Profile {
    paused: bool,
    memory: Learning,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            paused: false,
            memory: Learning::new()
                .with_layers(32, 128)
                .with_adaptive_policy(16),
        }
    }
}

pub(crate) trait DesktopLearning {
    fn begin(&mut self) -> Option<HostTask>;
    fn finish(&mut self, task: HostTask, turn: &mut Turn);
    fn review(&mut self, sequence: u64, review: Review) -> Result<()>;
    fn manage(&mut self, action: LearningAction) -> Result<()>;
    fn summary(&self) -> LearningSummary;
}

impl DesktopLearning for Profile {
    fn begin(&mut self) -> Option<HostTask> {
        (!self.paused).then(|| self.memory.begin_host_task())
    }

    fn finish(&mut self, task: HostTask, turn: &mut Turn) {
        if !self.paused
            && let Some(record) = self.memory.finish_host_task(task, turn.error.is_empty())
        {
            turn.experience = Some(record.sequence());
        }
    }

    fn review(&mut self, sequence: u64, review: Review) -> Result<()> {
        if self.paused {
            return Err("请先恢复该智能体的自我学习".into());
        }
        // 运行时凭据在重启和克隆后会更新，只从当前组件按持久序号重新取得。
        let key = self
            .memory
            .experiences()
            .iter()
            .find(|e| e.sequence() == sequence)
            .ok_or("该回答的学习记录已过期")?
            .key();
        if !self.memory.feedback(key, review.into()) {
            return Err("此回答无法反馈或已反馈".into());
        }
        Ok(())
    }

    fn manage(&mut self, action: LearningAction) -> Result<()> {
        match action {
            LearningAction::Pause => {
                self.paused = true;
                // 更换组件身份，暂停前在途的任务即使在恢复后结束也不能再写入。
                self.memory = self.memory.clone();
            }
            LearningAction::Resume => self.paused = false,
            LearningAction::Clear => self.memory = Self::default().memory,
            LearningAction::Rollback if !self.memory.rollback() => {
                return Err("当前没有可回滚的工具流程".into());
            }
            LearningAction::Rollback => {}
        }
        Ok(())
    }

    fn summary(&self) -> LearningSummary {
        let stats = self.memory.stats();
        let history = self.memory.evolution();
        let entries = self
            .memory
            .experiences()
            .iter()
            .rev()
            .map(|e| LearningEntry {
                sequence: e.sequence(),
                finished: e.finished,
                tool_errors: e.tool_errors,
                denied: e.spend.denied,
                tools: e
                    .skill
                    .as_ref()
                    .map(|s| s.tools().to_vec())
                    .unwrap_or_default(),
                reused: e.reused,
                review: e.feedback.map(Into::into),
            })
            .collect();
        LearningSummary {
            paused: self.paused,
            entries,
            accepted: stats.accepted,
            reused: stats.reused,
            rollbacks: stats.rollbacks,
            preference: match self.memory.preference() {
                AnswerStyle::Default => None,
                style => Some(Feedback::Prefer(style).into()),
            },
            active: history
                .active()
                .map(|s| s.skill.tools().to_vec())
                .unwrap_or_default(),
            candidate: history
                .candidate()
                .map(|s| s.skill.tools().to_vec())
                .unwrap_or_default(),
            validations: stats.validations.unwrap_or(0),
            thresholds: stats.thresholds,
        }
    }
}
