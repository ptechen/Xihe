use super::*;

/// 每个实体独立配置。除发现次数外，零值按一处理。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct LearningPolicy {
    /// 保留多少条近期经验，超出后最旧的反馈凭据失效。
    pub max_experiences: usize,
    /// 同一工具流程通过多少次验收后提名。零关闭自动提名。
    pub discovery_successes: usize,
    /// 需要另有多少次新任务通过验收才能启用。
    pub validation_successes: usize,
    /// 同一生效流程连续验收不通过或工具出错多少次后回退。
    pub rollback_failures: usize,
    /// 保留多少个可回退版本，含当前版本。
    pub max_versions: usize,
    /// 是否针对最近一次任务加入纠错提示。
    pub reflect: bool,
}

impl Default for LearningPolicy {
    fn default() -> Self {
        Self {
            max_experiences: 64,
            discovery_successes: 2,
            validation_successes: 1,
            rollback_failures: 2,
            max_versions: 4,
            reflect: true,
        }
    }
}

/// 按独立窗口的验收率用 UCB1 在三个受约束的证据门槛之间选择。
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
struct PolicySearch {
    trials: [u64; 3],
    accepted: [u64; 3],
}
impl PolicySearch {
    fn next(&mut self, arm: usize, window: usize, accepted: usize) -> usize {
        self.trials[arm] = self.trials[arm].saturating_add(1);
        self.accepted[arm] = self.accepted[arm].saturating_add(accepted as u64);
        if let Some(i) = self.trials.iter().position(|&n| n == 0) {
            return i;
        }
        let total = self.trials.iter().map(|&n| n as f64).sum::<f64>();
        let score = |i: usize| {
            let n = self.trials[i] as f64;
            self.accepted[i] as f64 / (n * window as f64) + (2. * total.ln() / n).sqrt()
        };
        (1..3).fold(0, |best, i| if score(i) > score(best) { i } else { best })
    }
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Adaptive {
    #[serde(default)]
    search: Option<PolicySearch>,
    #[serde(default)]
    pub(super) since: u64,
    window: usize,
    floor: [usize; 2],
    seen: usize,
    rejected: usize,
    penalty: usize,
    windows: u64,
}
impl Adaptive {
    pub(super) fn observe(&mut self, passed: bool, p: &mut LearningPolicy, now: u64) {
        self.seen += 1;
        self.rejected += usize::from(!passed);
        if self.seen < self.window {
            return;
        }
        self.windows = self.windows.saturating_add(1);
        self.since = now;
        if let Some(search) = &mut self.search {
            self.penalty = search.next(self.penalty, self.window, self.window - self.rejected);
        } else if self.rejected >= self.window.div_ceil(4) {
            self.penalty = (self.penalty + 1).min(4);
        } else if self.rejected == 0 {
            self.penalty = self.penalty.saturating_sub(1);
        }
        self.seen = 0;
        self.rejected = 0;
        let cap = p.max_experiences.max(1);
        let threshold = |floor: usize| floor.saturating_add(self.penalty).min(cap).max(floor);
        if self.floor[0] > 0 {
            p.discovery_successes = threshold(self.floor[0]);
        }
        p.validation_successes = threshold(self.floor[1]);
    }
}
/// 任务和用量取自当前经验窗口，策略计数覆盖组件生命周期。
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct LearningStats {
    /// 已采集任务数。
    pub tasks: usize,
    /// 有验收结论的任务数。
    pub reviewed: usize,
    /// 通过验收数。
    pub accepted: usize,
    /// 实际复用建议的任务数。
    pub reused: usize,
    /// 已报告的 token 总数。
    pub tokens: u128,
    /// 非过期的自动评测数。
    pub comparisons: u64,
    /// 自动评测晋级数。
    pub promotions: u64,
    /// 已回退次数。
    pub rollbacks: u64,
    /// 上一次自动晋级的逐任务平均质量提升，单位为百分制分数。
    pub quality_gain: Option<f64>,
    /// 当前策略修订。
    pub revision: u64,
    /// 待验证候选已累计通过数。
    pub validations: Option<usize>,
    /// 自适应策略已完成的独立窗口数。未启用时为空。
    pub adaptive_windows: Option<u64>,
    /// 元学习各策略已完成的窗口数，按基线、额外一份证据、额外两份证据排列。
    pub policy_trials: Option<[u64; 3]>,
    /// 当前候选发现与验证门槛。
    pub thresholds: [usize; 2],
}

impl Learning {
    /// 在三个受限门槛间按窗口验收率执行 UCB1。只影响后续证据门槛，保留所有宿主评测要求。
    pub fn with_policy_search(mut self, window: usize) -> Self {
        self.set_adaptive_policy(Some(window));
        self.adaptive.as_mut().unwrap().search = Some(PolicySearch::default());
        self
    }
    /// 每个独立验收窗口自适应调整发现和验证阈值，绝不低于宿主基线。
    pub fn with_adaptive_policy(mut self, window: usize) -> Self {
        self.set_adaptive_policy(Some(window));
        self
    }
    /// 在任务之间修改窗口大小，传入 None 恢复原始门槛。不会改变回退或独立评测要求。
    pub fn set_adaptive_policy(&mut self, window: Option<usize>) {
        Arc::make_mut(&mut self.identity);
        self.progress = None;
        if let Some(old) = self.adaptive.take() {
            [
                self.policy.discovery_successes,
                self.policy.validation_successes,
            ] = old.floor;
        }
        if let Some(size) = window {
            self.adaptive = Some(Box::new(Adaptive {
                window: size.clamp(4, 4096),
                search: None,
                since: self.started,
                floor: [
                    self.policy.discovery_successes,
                    self.policy.validation_successes,
                ],
                seen: 0,
                rejected: 0,
                penalty: 0,
                windows: 0,
            }));
        }
    }
    /// 独立评测晋级后每隔 every 个任务试用一次，达到指定的真实复用验收次数后全量启用。
    pub fn with_canary(mut self, every: u64, required: usize) -> Self {
        self.benchmark_required = true;
        self.canary = Some(Canary {
            every: every.max(1),
            required: required.max(1),
            confirmed: 0,
            since: self.started,
        });
        self
    }

    /// 按最近 window 次已验收的实际复用监测成功率。低于百分比下限或连续 idle 个
    /// 完整任务未复用时退回前一版本。零表示关闭相应条件，窗口不超过经验容量。
    pub fn with_retirement(mut self, window: usize, minimum_percent: u8, idle: usize) -> Self {
        let cap = self.policy.max_experiences.max(1);
        self.retirement = Some((window.min(cap), minimum_percent.min(100), idle.min(cap)));
        self
    }

    pub(super) fn review_active_strategy(&mut self) {
        self.evolution
            .check_rollback(&self.records, self.started, &self.policy);
        let Some((window, minimum, idle)) = self.retirement else {
            return;
        };
        if self.evolution.active().is_none() {
            return;
        }
        let revision = self.evolution.revision();
        let samples = || {
            self.records
                .iter()
                .rev()
                .filter(|e| e.revision == revision && e.finished && !e.control)
        };
        let stale = idle > 0 && samples().take_while(|e| !e.reused).take(idle).count() == idle;
        let (n, success) = samples()
            .filter(|e| e.reused)
            .filter_map(|e| e.feedback.filter(|f| !matches!(f, Feedback::Prefer(_))))
            .take(window)
            .fold((0usize, 0usize), |(n, ok), f| {
                (n + 1, ok + usize::from(f == Feedback::Accepted))
            });
        if stale || (window > 0 && n == window && success * 100 < n * usize::from(minimum)) {
            self.rollback();
        }
    }

    /// 当前实验已完成且可写入检查点的样本数。
    pub fn evaluated_samples(&self) -> usize {
        self.progress
            .as_ref()
            .map_or(0, |p| p.lock().unwrap().completed())
    }

    /// 当前策略还需要多少次灰度验收。
    pub fn canary_remaining(&self) -> usize {
        self.canary
            .as_ref()
            .filter(|_| {
                self.evolution
                    .active()
                    .is_some_and(|a| a.version == self.evolution.revision())
            })
            .map_or(0, |c| c.required.saturating_sub(c.confirmed))
    }

    /// 计算验收、复用、回滚及自动晋级指标。未验收答案不算成功。
    pub fn stats(&self) -> LearningStats {
        let mut stats = LearningStats {
            tasks: self.records.len(),
            comparisons: self.stats.comparisons,
            promotions: self.stats.promotions,
            rollbacks: self.evolution.rollbacks,
            quality_gain: self.stats.gain,
            revision: self.evolution.revision(),
            validations: self.evolution.candidate().map(|c| c.validations),
            thresholds: [
                self.policy.discovery_successes,
                self.policy.validation_successes,
            ],
            adaptive_windows: self.adaptive.as_ref().map(|a| a.windows),
            policy_trials: self
                .adaptive
                .as_ref()
                .and_then(|a| a.search.as_ref().map(|s| s.trials)),
            ..LearningStats::default()
        };
        for e in &self.records {
            stats.reviewed += usize::from(matches!(
                e.feedback,
                Some(Feedback::Accepted | Feedback::Rejected | Feedback::Correct(_))
            ));
            stats.accepted += usize::from(e.feedback == Some(Feedback::Accepted));
            stats.reused += usize::from(e.reused);
            stats.tokens += u128::from(e.spend.input_tokens) + u128::from(e.spend.output_tokens);
        }
        stats
    }
}
