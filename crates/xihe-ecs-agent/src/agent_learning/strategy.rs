use super::*;

/// 比较候选并按评测结果晋级。
pub trait StrategyPromotion {
    /// 收集显式候选和近期反复通过验收的流程。包含更长的替代方案，按首次出现去重。
    fn compete(&self, extra: impl IntoIterator<Item = Skill>) -> crate::Competition;
    /// 原子地核对评测来源与时效，再切换版本。期间有新任务、反馈或版本变动则拒绝。
    fn promote(&mut self, comparison: crate::Comparison) -> bool;
}

impl StrategyPromotion for Learning {
    fn compete(&self, extra: impl IntoIterator<Item = Skill>) -> crate::Competition {
        let base = self.evolution.active().map(|s| s.skill.clone());
        let mut options = Vec::new();
        let mut add = |skill: Skill| {
            if Some(&skill) != base.as_ref() && !options.contains(&skill) {
                options.push(skill);
            }
        };
        if let Some(candidate) = self.evolution.candidate() {
            add(candidate.skill.clone());
            if let Some(d) = self
                .diagnosis
                .as_ref()
                .filter(|d| d.proposed.as_ref() == Some(&candidate.skill))
            {
                for s in &d.alternatives {
                    add(s.clone());
                }
            }
        }
        for skill in extra {
            add(skill);
        }
        if self.policy.discovery_successes > 0 {
            let mut support = std::collections::HashMap::new();
            for record in self.evolution.discovery_records(&self.records) {
                let Some(skill) = &record.skill else { continue };
                let streak = support
                    .entry(skill.tools())
                    .or_insert(Some((0usize, false)));
                match record.feedback {
                    Some(Feedback::Accepted) => {
                        if let Some((n, fresh)) = streak {
                            *n += 1;
                            *fresh |= !record.benchmarked;
                            if *n >= self.policy.discovery_successes && *fresh {
                                add(skill.clone());
                                *streak = None;
                            }
                        }
                    }
                    Some(Feedback::Rejected | Feedback::Correct(_)) => *streak = None,
                    _ => {}
                }
            }
        }
        crate::Competition {
            base,
            options,
            minimum: self.policy.validation_successes.max(2),
            identity: self.identity.clone(),
        }
    }

    fn promote(&mut self, comparison: crate::Comparison) -> bool {
        self.apply_comparison(&comparison)
    }
}

/// 恢复上一个经验证的策略版本。
pub trait StrategyRollback {
    /// 手动回滚一个版本。已开始的任务继续使用原策略。
    fn rollback(&mut self) -> bool;
}

impl StrategyRollback for Learning {
    fn rollback(&mut self) -> bool {
        let changed = self.evolution.rollback(self.started);
        if changed {
            self.progress = None;
            Arc::make_mut(&mut self.identity);
        }
        changed
    }
}

impl Learning {
    /// 只允许独立对照实验切换到新版本。原有反馈继续发现候选并触发回滚。
    #[cfg(feature = "cluster")]
    pub(crate) fn requires_benchmark(&self) -> bool {
        self.benchmark_required
    }
    /// 仅允许独立评测晋级。
    pub fn require_benchmark(mut self) -> Self {
        self.benchmark_required = true;
        self
    }

    fn apply_comparison(&mut self, comparison: &crate::Comparison) -> bool {
        if !Arc::ptr_eq(&comparison.identity, &self.identity) || self.trial.is_some() {
            return false;
        }
        let Some(skill) = comparison.winner.clone() else {
            return false;
        };
        self.install_verified(skill);
        true
    }

    pub(super) fn finish_automatic_comparison(
        &mut self,
        comparison: &crate::Comparison,
        through: u64,
        continuous: bool,
    ) -> bool {
        if !continuous
            && (!Arc::ptr_eq(&comparison.identity, &self.identity) || self.trial.is_some())
        {
            return false;
        }
        self.progress = None;
        self.stats.comparisons += 1;
        if let Some(winner) = comparison.winner() {
            let base = &comparison.reports()[0].samples;
            self.stats.gain = comparison
                .reports()
                .iter()
                .skip(1)
                .find(|r| r.strategy == winner.tools())
                .map(|report| {
                    report
                        .samples
                        .iter()
                        .zip(base)
                        .map(|(a, b)| f64::from(a.quality) - f64::from(b.quality))
                        .sum::<f64>()
                        / base.len() as f64
                });
            self.stats.promotions += 1;
            // 在途任务使用开始时冻结的 Trial，迟到反馈也按当时的修订号隔离。
            self.install_verified(winner.clone());
            return true;
        }
        // 首份报告是基线。只消耗实际参加本轮评测的流程，保留其他流程和未决反馈。
        let tested: std::collections::HashSet<_> = comparison.reports()[1..]
            .iter()
            .map(|report| report.strategy.as_slice())
            .collect();
        self.evolution.dismiss_tested_candidate(&tested);
        for record in &mut self.records {
            if record.id <= through
                && record.revision == self.evolution.revision()
                && record.feedback == Some(Feedback::Accepted)
                && record
                    .skill
                    .as_ref()
                    .is_some_and(|s| tested.contains(s.tools()))
            {
                record.benchmarked = true;
            }
        }
        Arc::make_mut(&mut self.identity);
        false
    }

    /// 候选、生效策略与可回退版本。
    pub fn evolution(&self) -> &EvolutionHistory {
        &self.evolution
    }

    /// 提名其他智能体的技能。只有在本地再次通过验证后才能生效。
    pub fn propose(&mut self, skill: Skill) -> bool {
        let changed = self.evolution.propose(skill, self.started);
        if changed {
            self.progress = None;
            Arc::make_mut(&mut self.identity);
        }
        changed
    }

    pub(crate) fn install_verified(&mut self, skill: Skill) {
        Arc::make_mut(&mut self.identity);
        self.progress = None;
        if let Some(c) = &mut self.canary {
            c.since = self.started;
            c.confirmed = 0;
        }
        self.evolution.install(skill, self.started, &self.policy);
    }
}
impl Learning {
    /// 同步单一信任域中的远程只读候选。撤回不会改动本地独立晋级的策略。
    pub fn receive_suggestion(
        &mut self,
        skill: Option<Skill>,
        registry: &crate::ToolRegistry,
    ) -> bool {
        let skill = skill.filter(|s| s.tools().iter().all(|n| registry.is_readonly(n)));
        if self.imported == skill {
            return false;
        }
        let mut changed = false;
        if let Some(old) = self.imported.take()
            && self.evolution.candidate().is_some_and(|c| c.skill == old)
        {
            self.evolution
                .dismiss_tested_candidate(&std::collections::HashSet::from([old.tools()]));
            Arc::make_mut(&mut self.identity);
            self.progress = None;
            changed = true;
        }
        if let Some(candidate) = skill
            && self.evolution.candidate().is_none()
            && self.trial.is_none()
            && self.propose(candidate.clone())
        {
            self.imported = Some(candidate);
            changed = true;
        }
        changed
    }
}
