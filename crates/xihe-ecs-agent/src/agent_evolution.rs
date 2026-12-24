//! 用新任务验证候选流程。切换版本后，旧任务的迟到反馈不能修改新策略。

use std::collections::VecDeque;

use crate::agent_learning::{Experience, Feedback, LearningPolicy};
use crate::agent_skill::Skill;

/// 一个已经通过验证的版本。
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Strategy {
    /// 首次启用时的版本号。
    pub version: u64,
    /// 提供给模型的建议流程。
    pub skill: Skill,
}

/// 候选从独立的后续任务获取证据，发现样本不参与验证。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Candidate {
    /// 待验证技能。
    pub skill: Skill,
    /// 验收通过的后续任务数。
    pub validations: usize,
    after: u64,
}

/// 一个实体的可回滚策略。基线不向模型建议任何工具。
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct EvolutionHistory {
    versions: VecDeque<Strategy>,
    candidate: Option<Candidate>,
    revision: u64,
    #[cfg_attr(feature = "persist", serde(default))]
    pub(crate) rollbacks: u64,
    // 按任务顺序保留最近一次验收通过或未决样本过期之后的失败。
    last_success: u64,
    failures: Vec<u64>,
    // 供宿主在状态切换后立即记录。只引用任务序号，不参与策略决策和检查点。
    #[cfg_attr(feature = "persist", serde(skip))]
    evidence: Vec<u64>,
    // 拒绝后须重新采样，不能用旧的成功轨迹立即再次提名。
    since: u64,
}

impl EvolutionHistory {
    /// 最近一次提名、验证、启用、撤回或回退所用的经验序号。
    /// 仅在进程内保留，手动操作、外部验收或刚恢复检查点时可能为空。
    pub fn transition_evidence(&self) -> &[u64] {
        &self.evidence
    }

    /// 当前生效的流程。
    pub fn active(&self) -> Option<&Strategy> {
        self.versions.back()
    }

    /// 候选不会进入模型提示词。
    pub fn candidate(&self) -> Option<&Candidate> {
        self.candidate.as_ref()
    }

    pub(crate) fn dismiss_tested_candidate(
        &mut self,
        tested: &std::collections::HashSet<&[String]>,
    ) {
        // 不推进全局采样起点，未参评的其他候选仍可使用各自的证据。
        if self
            .candidate
            .take_if(|candidate| tested.contains(candidate.skill.tools()))
            .is_some()
        {
            self.evidence.clear();
        }
    }

    /// 可回退的版本，含当前版本。
    pub fn versions(&self) -> &VecDeque<Strategy> {
        &self.versions
    }

    /// 每次启用或回退均递增，避免旧反馈作用在再次启用的相同技能上。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn propose(&mut self, skill: Skill, after: u64) -> bool {
        if self.active().is_some_and(|active| active.skill == skill)
            || self.candidate.as_ref().is_some_and(|c| c.skill == skill)
        {
            return false;
        }
        self.evidence.clear();
        self.candidate = Some(Candidate {
            skill,
            validations: 0,
            after,
        });
        true
    }

    fn reset(&mut self, after: u64) {
        self.revision += 1;
        self.since = after;
        self.last_success = after;
        self.evidence.clear();
        self.failures.clear();
        self.candidate = None;
    }

    pub(crate) fn rollback(&mut self, after: u64) -> bool {
        if self.versions.pop_back().is_none() {
            return false;
        }
        self.rollbacks += 1;
        self.reset(after);
        true
    }

    pub(crate) fn install(&mut self, skill: Skill, started: u64, policy: &LearningPolicy) {
        self.reset(started);
        self.versions.push_back(Strategy {
            version: self.revision,
            skill,
        });
        while self.versions.len() > policy.max_versions.max(1) {
            self.versions.pop_front();
        }
    }

    fn break_streak(&mut self, id: u64) {
        self.last_success = self.last_success.max(id);
        self.failures.retain(|&task| task > self.last_success);
    }

    fn pending(&self, sample: &Experience) -> bool {
        !sample.control
            && sample.feedback.is_none()
            && sample.revision == self.revision
            && self
                .active()
                .is_some_and(|s| sample.skill.as_ref() == Some(&s.skill))
    }

    pub(crate) fn retire(&mut self, sample: &Experience) {
        // 不可再验收的空缺不能在移出保留窗口后悄悄变成连续失败。
        if self.pending(sample) {
            self.break_streak(sample.id);
        }
    }

    pub(crate) fn check_rollback(
        &mut self,
        records: &VecDeque<Experience>,
        started: u64,
        policy: &LearningPolicy,
    ) {
        let threshold = policy.rollback_failures.max(1);
        if self.failures.len() < threshold {
            return;
        }

        // 未验收的同流程任务隔开两段失败。迟到的反馈可以补齐或打断这段连续记录。
        let mut pending = records
            .iter()
            .filter(|r| self.pending(r))
            .map(|r| r.id)
            .peekable();
        let mut streak = 0;
        for (index, &id) in self.failures.iter().enumerate() {
            while pending.next_if(|&gap| gap < id).is_some() {
                streak = 0;
            }
            streak += 1;
            if streak >= threshold {
                let evidence = self.failures[index + 1 - threshold..=index].to_vec();
                self.rollback(started);
                self.evidence = evidence;
                break;
            }
        }
    }

    pub(crate) fn reject(&mut self, skill: &Skill, id: u64, started: u64) {
        if self.active().is_some_and(|s| &s.skill == skill) {
            if id <= self.last_success {
                return;
            }
            let index = self.failures.partition_point(|&task| task < id);
            self.failures.insert(index, id);
        } else if self
            .candidate
            .as_ref()
            .is_some_and(|c| &c.skill == skill && id > c.after)
        {
            self.candidate = None;
            self.evidence = vec![id];
            self.since = started;
        }
    }

    /// 自动提名和基准评测共用采样窗口。拒绝候选只推进起点，不切换版本。
    pub(crate) fn discovery_records<'a>(
        &'a self,
        records: &'a VecDeque<Experience>,
    ) -> impl Iterator<Item = &'a Experience> {
        records
            .iter()
            .rev()
            .take_while(|r| r.id > self.since)
            .filter(|r| r.revision == self.revision)
    }

    pub(crate) fn evaluate(
        &mut self,
        sample: &Experience,
        records: &VecDeque<Experience>,
        started: u64,
        policy: &LearningPolicy,
        benchmark_required: bool,
    ) {
        if sample.revision != self.revision {
            return;
        }
        let Some(skill) = &sample.skill else { return };
        if sample.feedback != Some(Feedback::Accepted) {
            self.reject(skill, sample.id, started);
            return;
        }
        if self.active().is_some_and(|s| &s.skill == skill) {
            self.break_streak(sample.id);
            return;
        }
        if sample.id <= self.since {
            return;
        }
        if let Some(candidate) = &mut self.candidate
            && &candidate.skill == skill
        {
            if sample.id > candidate.after {
                candidate.validations += 1;
                if !benchmark_required
                    && candidate.validations >= policy.validation_successes.max(1)
                {
                    self.install(skill.clone(), started, policy);
                }
                self.evidence = vec![sample.id];
            }
            return;
        }
        // 让已经提名的流程有机会得到新样本，避免交替出现的两条流程互相挤掉。
        // 一个保留窗口仍未完成验证时才允许其他自动提名替换它。
        if self
            .candidate
            .as_ref()
            .is_some_and(|c| started.saturating_sub(c.after) < policy.max_experiences.max(1) as u64)
        {
            return;
        }
        // 自动提名只考虑比当前流程更短的替代方案。显式导入仍需本地验证。
        if policy.discovery_successes == 0
            || self
                .active()
                .is_some_and(|s| s.skill.tools().len() <= skill.tools().len())
        {
            return;
        }
        let mut support: Vec<_> = self
            .discovery_records(records)
            .filter(|r| r.skill.as_ref() == Some(skill))
            .filter(|r| !matches!(r.feedback, None | Some(Feedback::Prefer(_))))
            .take_while(|r| r.feedback == Some(Feedback::Accepted))
            .map(Experience::sequence)
            .collect();
        if support.len() >= policy.discovery_successes && self.propose(skill.clone(), started) {
            support.reverse();
            self.evidence = support;
        }
    }
}
