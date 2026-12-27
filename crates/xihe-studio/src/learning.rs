use crate::{Result, shared::*};
use serde::{Deserialize, Serialize};
use xihe_ecs_agent::agent_learning::{
    AnswerStyle, Feedback, FeedbackOutcome, FeedbackReceiver, HostLearning, HostTask, Learning,
    Reflection, StrategyRollback,
};

pub(crate) trait ReviewConversion: Sized {
    fn acceptance(self) -> Option<bool> {
        self.feedback().acceptance()
    }
    fn feedback(self) -> Feedback;
    fn review(value: Feedback) -> Self;
}

impl ReviewConversion for Review {
    fn feedback(self) -> Feedback {
        match self {
            Review::Helpful => Feedback::Accepted,
            Review::Unhelpful => Feedback::Rejected,
            Review::CheckArguments => Feedback::Correct(Reflection::CheckArguments),
            Review::VerifyResult => Feedback::Correct(Reflection::VerifyResult),
            Review::RespectDenial => Feedback::Correct(Reflection::RespectDenial),
            Review::Concise => Feedback::Prefer(AnswerStyle::Concise),
            Review::ExplainSteps => Feedback::Prefer(AnswerStyle::ExplainSteps),
            Review::DefaultStyle => Feedback::Prefer(AnswerStyle::Default),
        }
    }

    fn review(value: Feedback) -> Self {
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

/// Compare the actual strategy before and after settlement, including delayed
/// feedback. A completed answer alone is never an acceptance signal.
#[derive(PartialEq)]
pub(crate) struct StrategySnapshot {
    active: Option<u64>,
    candidate: Vec<String>,
    validations: usize,
    rollbacks: u64,
}

impl Profile {
    pub(crate) fn strategy(&self) -> StrategySnapshot {
        let history = self.memory.evolution();
        let candidate = history.candidate();
        StrategySnapshot {
            active: history.active().map(|s| s.version),
            candidate: candidate
                .map(|c| c.skill.tools().to_vec())
                .unwrap_or_default(),
            validations: candidate.map_or(0, |c| c.validations),
            rollbacks: self.memory.stats().rollbacks,
        }
    }

    pub(crate) fn transition(&self, old: StrategySnapshot, manual: bool) -> Option<RunEvent> {
        let state = self.strategy();
        if state == old {
            return None;
        }
        let active = || {
            self.memory
                .evolution()
                .active()
                .map(|s| s.skill.tools().to_vec())
                .unwrap_or_default()
        };
        let (change, tools) = if state.rollbacks > old.rollbacks {
            (
                if manual {
                    StrategyChange::ManualRollback
                } else {
                    StrategyChange::RolledBack
                },
                active(),
            )
        } else if state.active != old.active {
            (StrategyChange::Activated, active())
        } else if state.candidate.is_empty() {
            (StrategyChange::Discarded, old.candidate)
        } else if state.candidate != old.candidate {
            (StrategyChange::Candidate, state.candidate)
        } else {
            (StrategyChange::Validated, state.candidate)
        };
        Some(RunEvent::Strategy {
            change,
            evidence: self.memory.evolution().transition_evidence().to_vec(),
            tools,
            version: state.active,
            validations: state.validations,
        })
    }
}

trait ContributorOutcomes {
    fn contributor_issues(&self) -> impl Iterator<Item = ToolState>;
}

impl ContributorOutcomes for Turn {
    fn contributor_issues(&self) -> impl Iterator<Item = ToolState> {
        // The terminal tool event already includes the approval outcome.
        // Counting the approval separately would charge one refusal twice.
        self.trace.iter().filter_map(|event| match event {
            RunEvent::Tool {
                branch: Some(_),
                state,
                ..
            } if *state != ToolState::Completed => Some(*state),
            _ => None,
        })
    }
}

pub(crate) trait DesktopLearning {
    fn paused(&self) -> bool;
    fn approved_sample(&self, turn: &Turn) -> bool;
    fn begin(&mut self) -> Option<HostTask>;
    fn finish(&mut self, task: HostTask, turn: &mut Turn);
    fn review(&mut self, sequence: u64, review: Review) -> Result<()>;
    fn manage(&mut self, action: LearningAction) -> Result<()>;
    fn summary(&self) -> LearningSummary;
}

impl DesktopLearning for Profile {
    fn paused(&self) -> bool {
        self.paused
    }

    fn approved_sample(&self, turn: &Turn) -> bool {
        // Older profiles counted only the leader's calls. Check their saved
        // branch evidence too before sending a turn for reflection or training.
        !self.paused
            && turn
                .consulted
                .iter()
                .all(|b| b.status == BranchStatus::Completed)
            && turn.contributor_issues().next().is_none()
            && turn
                .experience
                .and_then(|id| self.memory.experience_by_sequence(id))
                .is_some_and(|record| record.accepted_sample())
    }

    fn begin(&mut self) -> Option<HostTask> {
        (!self.paused).then(|| self.memory.begin_host_task())
    }

    fn finish(&mut self, mut task: HostTask, turn: &mut Turn) {
        for state in turn.contributor_issues() {
            match state {
                ToolState::Failed | ToolState::Unknown => task.record_contributor_error(),
                ToolState::Refused
                | ToolState::Expired
                | ToolState::Unavailable
                | ToolState::Cancelled => task.record_denial(),
                // Disconnections invalidate the whole sample before settlement.
                // Contributors cannot delegate, so interruptions belong to the leader.
                _ => {}
            }
        }
        let previous = self.strategy();
        if !self.paused
            && let Some(record) = self.memory.finish_host_task(task, turn.error.is_empty())
        {
            turn.experience = Some(record.sequence());
            turn.trace.extend(self.transition(previous, false));
        }
    }

    fn review(&mut self, sequence: u64, review: Review) -> Result<()> {
        if self.paused {
            return Err("请先恢复该智能体的自我学习".into());
        }
        // 运行时凭据在重启和克隆后会更新，只从当前组件按持久序号重新取得。
        let key = self
            .memory
            .experience_by_sequence(sequence)
            .ok_or("该回答的学习记录已过期")?
            .key();
        if !self.memory.feedback(key, review.feedback()) {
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
                review: e.feedback.map(Review::review),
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
                style => Some(Review::review(Feedback::Prefer(style))),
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

#[cfg(test)]
mod tests {
    use super::*;
    use xihe_ecs_agent::agent_llm::{GenerationRequest, ToolDescriptor};

    #[test]
    fn contributor_failures_exclude_new_and_legacy_samples() {
        let mut profile = Profile::default();
        let mut turn = Turn::default();
        let mut task = profile.begin().unwrap();
        task.record_tool("delegate_tasks", true);
        profile.finish(task, &mut turn);
        profile
            .review(turn.experience.unwrap(), Review::Helpful)
            .unwrap();
        assert!(profile.approved_sample(&turn));
        // Legacy profiles did not count errors in a contributor's trace.
        turn.trace.push(RunEvent::Tool {
            branch: Some(0),
            name: "read".into(),
            state: ToolState::Failed,
            reused_approval: false,
            issue: None,
        });
        assert!(!profile.approved_sample(&turn));
        let mut task = profile.begin().unwrap();
        task.record_tool("delegate_tasks", true);
        profile.finish(task, &mut turn);
        profile
            .review(turn.experience.unwrap(), Review::Helpful)
            .unwrap();
        let summary = profile.summary();
        let entry = &summary.entries[0];
        assert_eq!((entry.tool_errors, entry.denied), (1, 0));
        assert!(entry.tools.is_empty());
        assert!(!profile.approved_sample(&turn));
    }

    #[test]
    fn approved_samples_require_feedback_and_active_learning() {
        let mut profile = Profile::default();
        let mut turn = Turn::default();
        let task = profile.begin().unwrap();
        profile.finish(task, &mut turn);
        let seq = turn.experience.unwrap();
        assert!(!profile.approved_sample(&turn));
        profile.review(seq, Review::Helpful).unwrap();
        assert!(profile.approved_sample(&turn));
        profile.manage(LearningAction::Pause).unwrap();
        assert!(!profile.approved_sample(&turn));
        profile.manage(LearningAction::Resume).unwrap();
        let mut denied = profile.begin().unwrap();
        denied.record_denial();
        let mut refused = Turn::default();
        profile.finish(denied, &mut refused);
        profile
            .review(refused.experience.unwrap(), Review::Helpful)
            .unwrap();
        assert!(!profile.approved_sample(&refused));
        profile.manage(LearningAction::Clear).unwrap();
        assert!(!profile.approved_sample(&turn));
    }

    #[test]
    fn strategy_events_follow_actual_validation_and_rollback() {
        let mut profile = Profile {
            paused: false,
            memory: Learning::new(),
        };
        let mut events = vec![];
        let request =
            GenerationRequest::new("test").with_tool(ToolDescriptor::new("lookup", "read"));
        for index in 0..6 {
            let mut task = profile.begin().unwrap();
            assert_eq!(
                task.suggested_version(&request),
                matches!(index, 3 | 4).then_some(1)
            );
            assert_eq!(
                task.suggested_version(&GenerationRequest::new("test")),
                None
            );
            task.guide(&mut request.clone());
            assert_eq!(task.suggested_version(&request), None);
            task.record_tool("lookup", true);
            let mut turn = Turn::default();
            profile.finish(task, &mut turn);
            let before = profile.strategy();
            let review = if matches!(index, 3 | 4) {
                Review::Unhelpful
            } else {
                Review::Helpful
            };
            profile.review(turn.experience.unwrap(), review).unwrap();
            events.extend(profile.transition(before, false));
        }
        let evidence: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Strategy { evidence, .. } => Some(evidence.as_slice()),
                _ => None,
            })
            .collect();
        assert_eq!(evidence, [&[1, 2][..], &[3][..], &[4, 5][..]]);
        assert!(
            matches!(
                &events[..],
                [
                    RunEvent::Strategy {
                        change: StrategyChange::Candidate,
                        ..
                    },
                    RunEvent::Strategy {
                        change: StrategyChange::Activated,
                        version: Some(1),
                        ..
                    },
                    RunEvent::Strategy {
                        change: StrategyChange::RolledBack,
                        version: None,
                        ..
                    },
                ]
            ),
            "{events:?}"
        );
    }
}
