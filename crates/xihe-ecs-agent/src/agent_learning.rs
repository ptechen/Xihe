//! 可选的实体级学习。为负责同类任务的智能体附加 [`Learning`]，
//! 在 ReAct 之后运行 [`LearningSystem`]。只有宿主提交的验收结果可以产生技能。
//! 独立任务域应使用不同的实体。经验中不保存问题、回答、工具参数或返回值。

/// 与 ECS 快照一起保存的模型标识和技能版本。模型路径、引擎和执行权限由宿主重新提供。
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct EvolutionManifest {
    models: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) wasm: std::collections::BTreeMap<String, Vec<u8>>,
}
impl EvolutionManifest {
    /// 绑定已通过验收的不可变模型版本标识。
    pub fn bind_model(&mut self, domain: &str, version: &str) -> crate::ecs_schedule::SysResult {
        if domain.trim().is_empty()
            || version.is_empty()
            || !version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(crate::ecs_schedule::SystemError::new(
                "manifest",
                "invalid model or domain",
            ));
        }
        self.models.insert(domain.into(), version.into());
        Ok(())
    }
    /// 读取域对应的模型标识，宿主应核对本地已验收版本再启用。
    pub fn model(&self, domain: &str) -> Option<&str> {
        self.models.get(domain).map(String::as_str)
    }
}

mod automation;
mod knowledge;
mod recall_index;
#[cfg(feature = "persist")]
mod recall_store;
pub use recall_index::RecallIndex;
#[cfg(feature = "persist")]
pub use recall_store::RecallStore;
mod reasoning;
pub use reasoning::{CognitionSystem, Diagnosis, ReflectionSystem};
mod layers;
mod meta;
pub(crate) use meta::Routing;
mod mining;
pub use automation::WorkflowSystem;
pub use meta::{MetaRouter, MetaTrial, ModelPrice, RoutingCosts, Strategy};
mod team;
pub use knowledge::{Claim, Recall, Scope, SemanticIndex};
pub use layers::{
    Fact, MigrationReport, MigrationVerifier, PriorEvidence, Procedure, WorkingMemory,
};
pub use team::{TeamExchange, TeamFormation, TeamLibrary, TeamReport, TeamSystem};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::agent::{AgentStatus, ReactAgent, Spend, ToolOutcome};
use crate::agent_evaluation::Journal;
use crate::agent_evolution::EvolutionHistory;
use crate::agent_llm::{ChatMessage, GenerationRequest, Role, ToolCall};
use crate::agent_runtime::{App, Plugin};
use crate::agent_skill::{Skill, ToolTrace};
use crate::ecs_core::{Entity, Shard};
use crate::ecs_schedule::{Access, SysResult, System, SystemContext, SystemSpec};
use crate::model_evolution::{TrainingBridge, TrainingSink};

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

/// 受信任的验收端可以选择的纠错建议。每项映射到固定文本。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum Reflection {
    /// 工具失败后重新核对参数。
    CheckArguments,
    /// 再次核对最终结果。
    VerifyResult,
    /// 避免重试被拒的调用。
    RespectDenial,
}

impl Reflection {
    fn hint(self) -> &'static str {
        match self {
            Self::CheckArguments => "Check tool arguments against the schema before calling.",
            Self::VerifyResult => "Verify the result against the task before answering.",
            Self::RespectDenial => "Respect denied calls and avoid retrying them.",
        }
    }
}

/// 宿主确认的偏好。保留在近期经验内，最新一次设置覆盖先前选择。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum AnswerStyle {
    /// 取消此前的偏好。
    Default,
    /// 简明作答。
    Concise,
    /// 解释步骤。
    ExplainSteps,
}

/// 宿主从测试、业务检查或用户验收中得到的反馈。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum Feedback {
    /// 通过验收。
    Accepted,
    /// 没有通过验收。
    Rejected,
    /// 没有通过验收，并给出结构化纠正意见。
    Correct(Reflection),
    /// 只记住偏好，不对工具流程计分。
    Prefer(AnswerStyle),
}

/// 单条经验的反馈凭据。不同实体之间不能互换，检查点恢复后重新取用。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ExperienceId(u64);

fn next_key() -> ExperienceId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ExperienceId(NEXT.fetch_add(1, Ordering::Relaxed))
}

/// 一次已经结束的任务。只有成功终止的任务可以接受验收反馈。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Experience {
    #[cfg_attr(feature = "persist", serde(skip, default = "next_key"))]
    key: ExperienceId,
    pub(crate) id: u64,
    // 该条成功反馈已经参加过未晋级的自动评测。随经验一起淘汰和恢复。
    #[cfg_attr(feature = "persist", serde(default))]
    benchmarked: bool,
    /// 开始任务时的策略修订号。
    pub revision: u64,
    /// 智能体是否产出了最终回答。回答质量另由反馈确认。
    pub finished: bool,
    /// 模型和工具调用的实际账目。
    pub spend: Spend,
    /// 工具错误数，不含审批拒绝。
    pub tool_errors: usize,
    /// 任务运行时间。
    pub elapsed: Duration,
    /// 完整、无错的工具序列。该序列尚需验收才能贡献证据。
    pub skill: Option<Skill>,
    /// 只接受一次宿主反馈。
    pub feedback: Option<Feedback>,
    /// 实际成功执行了本次任务开始时建议的技能。
    #[cfg_attr(feature = "persist", serde(default))]
    pub reused: bool,
    /// 通过受控执行器实际使用的工作流版本。
    #[cfg_attr(feature = "persist", serde(default))]
    pub workflow_version: Option<u64>,
    /// 处于灰度对照组，结果不计入新版本的回滚和成功计数。
    #[cfg_attr(feature = "persist", serde(default))]
    pub control: bool,
    #[cfg_attr(feature = "persist", serde(default))]
    recovered: Option<(Skill, usize)>,
}

impl Experience {
    /// 用于 [`Learning::feedback`]，防止延迟反馈误评新任务。
    pub fn key(&self) -> ExperienceId {
        self.key
    }

    /// 由反馈和执行计数推导纠错建议。
    pub fn reflection(&self) -> Option<Reflection> {
        match self.feedback {
            Some(Feedback::Correct(hint)) => Some(hint),
            _ if self.spend.denied > 0 => Some(Reflection::RespectDenial),
            _ if self.tool_errors > 0 => Some(Reflection::CheckArguments),
            Some(Feedback::Rejected) => Some(Reflection::VerifyResult),
            _ => None,
        }
    }
}

// 每个任务开始时固定策略和提示。任务 ID 随检查点中绑定的智能体重映射。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
struct Trial {
    task: u64,
    revision: u64,
    reflection: Option<Reflection>,
    style: AnswerStyle,
    suggestion: Option<Skill>,
    trace: ToolTrace,
    #[cfg_attr(feature = "persist", serde(default))]
    failed_step: Option<usize>,
    replay: bool,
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

#[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
struct EvaluationStats {
    comparisons: u64,
    promotions: u64,
    gain: Option<f64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Canary {
    every: u64,
    required: usize,
    confirmed: usize,
    since: u64,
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
struct Adaptive {
    #[serde(default)]
    search: Option<PolicySearch>,
    #[serde(default)]
    since: u64,
    window: usize,
    floor: [usize; 2],
    seen: usize,
    rejected: usize,
    penalty: usize,
    windows: u64,
}
impl Adaptive {
    fn observe(&mut self, passed: bool, p: &mut LearningPolicy, now: u64) {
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
/// 可选 ECS 组件。一个实例对应一个智能体的同类任务，显式导入才能跨实体复用。
#[derive(Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Learning {
    #[cfg_attr(feature = "persist", serde(default))]
    stats: EvaluationStats,
    #[cfg_attr(feature = "persist", serde(default))]
    adaptive: Option<Box<Adaptive>>,
    #[cfg_attr(feature = "persist", serde(skip))]
    prepared: Option<Box<reasoning::Context>>,
    #[cfg_attr(feature = "persist", serde(default))]
    diagnosis: Option<Diagnosis>,
    #[cfg_attr(feature = "persist", serde(default))]
    diagnosed: Vec<u64>,
    #[cfg_attr(feature = "persist", serde(default))]
    imported: Option<Skill>,
    #[cfg_attr(feature = "persist", serde(default))]
    progress: Option<Journal>,
    #[cfg_attr(feature = "persist", serde(default))]
    canary: Option<Canary>,
    #[cfg_attr(feature = "persist", serde(default))]
    mining: Option<usize>,
    #[cfg_attr(feature = "persist", serde(default))]
    workflows: Option<Box<automation::Published>>,
    #[cfg_attr(feature = "persist", serde(default))]
    retirement: Option<(usize, u8, usize)>,
    #[cfg_attr(feature = "persist", serde(skip))]
    member: Arc<()>,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    knowledge: Option<Box<knowledge::Knowledge>>,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    layers: Option<Box<layers::Layers>>,
    #[cfg_attr(feature = "persist", serde(default))]
    benchmark_required: bool,
    #[cfg_attr(feature = "persist", serde(skip))]
    identity: Arc<()>,
    policy: LearningPolicy,
    records: VecDeque<Experience>,
    evolution: EvolutionHistory,
    started: u64,
    trial: Option<Trial>,
}

impl Clone for Learning {
    fn clone(&self) -> Self {
        let mut records = self.records.clone();
        for record in &mut records {
            record.key = next_key();
        }
        Self {
            layers: self.layers.clone(),
            member: Arc::default(),
            stats: self.stats.clone(),
            adaptive: self.adaptive.clone(),
            prepared: None,
            diagnosis: self.diagnosis.clone(),
            diagnosed: self.diagnosed.clone(),
            imported: self.imported.clone(),
            canary: self.canary.clone(),
            mining: self.mining,
            workflows: self.workflows.clone(),
            retirement: self.retirement,
            progress: self
                .progress
                .as_ref()
                .map(|p| Arc::new(std::sync::Mutex::new(p.lock().unwrap().clone()))),
            knowledge: self.knowledge.clone(),
            benchmark_required: self.benchmark_required,
            identity: Arc::default(),
            policy: self.policy.clone(),
            records,
            evolution: self.evolution.clone(),
            started: self.started,
            trial: self.trial.clone(),
        }
    }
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

    fn retire_if_needed(&mut self) {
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

    /// 创建独立的学习组件。
    pub fn new() -> Self {
        Self::default()
    }

    /// 指定采样和保留策略。
    pub fn with_policy(policy: LearningPolicy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }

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

    /// 收集显式候选和近期反复通过验收的流程。包含更长的替代方案，按首次出现去重。
    pub fn compete(&self, extra: impl IntoIterator<Item = Skill>) -> crate::Competition {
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

    /// 原子地核对评测来源与时效，再切换版本。期间有新任务、反馈或版本变动则拒绝。
    pub fn promote(&mut self, comparison: crate::Comparison) -> bool {
        self.apply_comparison(&comparison)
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

    fn finish_automatic_comparison(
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

    /// 从最早到最近的任务记录。
    pub fn experiences(&self) -> &VecDeque<Experience> {
        &self.records
    }

    /// 读取保留窗口内最后一条明确的用户偏好，按任务顺序处理迟到反馈。
    pub fn preference(&self) -> AnswerStyle {
        self.records
            .iter()
            .rev()
            .find_map(|record| match record.feedback {
                Some(Feedback::Prefer(style)) => Some(style),
                _ => None,
            })
            .unwrap_or(AnswerStyle::Default)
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

    /// 手动回滚一个版本。已开始的任务继续使用原策略。
    pub fn rollback(&mut self) -> bool {
        let changed = self.evolution.rollback(self.started);
        if changed {
            self.progress = None;
            Arc::make_mut(&mut self.identity);
        }
        changed
    }

    /// 拒绝过期、重复、其他实体和失败任务的反馈。
    pub fn feedback(&mut self, key: ExperienceId, feedback: Feedback) -> bool {
        let Some(index) = self.records.iter().position(|r| r.key == key) else {
            return false;
        };
        let record = &mut self.records[index];
        if !record.finished || record.feedback.is_some() {
            return false;
        }
        Arc::make_mut(&mut self.identity);
        record.feedback = Some(feedback);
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
        self.evolution
            .check_rollback(&self.records, self.started, &self.policy);
        self.retire_if_needed();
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

    pub(crate) fn begin(&mut self, agent: &ReactAgent, replay: bool) {
        if let Some(trial) = self.trial.as_mut().filter(|t| t.task == agent.task_id()) {
            trial.replay |= replay;
            return;
        }
        if agent.status() != AgentStatus::Working || agent.turns() != 0 {
            return;
        }
        Arc::make_mut(&mut self.identity);
        self.started += 1;
        if let Some(memory) = &mut self.layers {
            memory.expire(self.started);
        }
        if let Some(memory) = &mut self.knowledge {
            let question = agent
                .conversation()
                .turns()
                .iter()
                .rev()
                .find(|t| t.speaker == crate::agent_memory::Speaker::User)
                .map_or("", |t| t.content.as_str());
            memory.begin(self.started, question);
        }
        self.trial = Some(Trial {
            task: agent.task_id(),
            revision: self.evolution.revision(),
            style: self.preference(),
            reflection: self
                .records
                .back()
                .filter(|_| self.policy.reflect)
                .and_then(|e| {
                    self.diagnosis
                        .as_ref()
                        .filter(|d| d.task == e.id && e.feedback == Some(Feedback::Rejected))
                        .map(|d| d.cause)
                        .or_else(|| e.reflection())
                })
                .or_else(|| {
                    let active = self.evolution.active().filter(|_| self.policy.reflect)?;
                    self.procedures()
                        .iter()
                        .find(|p| p.skill == active.skill)?
                        .reflection
                }),
            suggestion: self
                .evolution
                .active()
                .filter(|_| {
                    self.canary_remaining() == 0
                        || self.canary.as_ref().is_some_and(|c| {
                            self.started
                                .saturating_sub(c.since)
                                .saturating_sub(1)
                                .is_multiple_of(c.every.max(1))
                        })
                })
                .map(|s| s.skill.clone()),
            trace: ToolTrace::default(),
            failed_step: None,
            replay,
        });
    }

    // 同一会话的轮号会在每个任务开始时归零。序号用于区分裁剪历史后完全相同的请求。
    pub(crate) fn sequence(&self, task: u64) -> Option<u64> {
        self.trial
            .as_ref()
            .filter(|t| t.task == task)
            .map(|_| self.started)
    }

    pub(crate) fn advice(&self, turn: usize, request: &GenerationRequest) -> Option<String> {
        let trial = self.trial.as_ref()?;
        let mut hints = Vec::new();
        match trial.style {
            AnswerStyle::Default => {}
            AnswerStyle::Concise => hints.push("Keep the answer concise.".to_owned()),
            AnswerStyle::ExplainSteps => hints.push("Explain the steps taken.".to_owned()),
        }
        if let Some(reflection) = trial.reflection {
            hints.push(reflection.hint().to_owned());
        }
        // 工具结果写回后不再重复建议整条流程，避免暗示重新执行已有副作用的步骤。
        if turn == 0
            && let Some(skill) = &trial.suggestion
            && skill.visible(&request.tools)
        {
            hints.push(format!(
                "Previously verified tool sequence, if relevant: {}. Use current inputs and follow all approval rules.",
                skill.tools().join(" -> ")
            ));
        }
        (!hints.is_empty())
            .then(|| format!("Optional guidance from earlier tasks. {}", hints.join(" ")))
    }

    pub(crate) fn apply_advice(request: &mut GenerationRequest, text: &str) {
        if let Some(first) = request.messages.first_mut()
            && first.role == Role::System
        {
            first.content.push('\n');
            first.content.push_str(text);
        } else {
            request.messages.insert(0, ChatMessage::system(text));
        }
    }

    pub(crate) fn observe(&mut self, task: u64, replay: bool, tools: &[(ToolCall, ToolOutcome)]) {
        if let Some(trial) = self.trial.as_mut().filter(|t| t.task == task) {
            trial.replay |= replay;
            for (call, outcome) in tools {
                if !outcome.is_refused() {
                    if !outcome.ok {
                        trial.failed_step = Some(trial.trace.len());
                    }
                    trial.trace.record(&call.name);
                }
            }
        }
    }

    #[cfg(feature = "persist")]
    pub(crate) fn remap(&mut self, old: u64, new: u64) {
        self.trial = self.trial.take().filter(|t| t.task == old);
        if let Some(trial) = &mut self.trial {
            trial.task = new;
        }
    }

    fn collect(&mut self, agent: &ReactAgent) -> Option<&Experience> {
        if !agent.status().is_terminal() {
            return None;
        }
        let trial = self.trial.take()?;
        Arc::make_mut(&mut self.identity);
        if trial.task != agent.task_id() || trial.replay {
            return None;
        }
        let control = self.canary.is_some()
            && trial.suggestion.is_none()
            && trial.revision == self.evolution.revision()
            && self.evolution.active().is_some();
        let workflow_version = agent.workflow.as_ref().map(|run| run.version());
        if agent
            .workflow
            .as_ref()
            .is_some_and(|r| r.route() == crate::agent_skill::workflow::Route::Failed)
            && let Some(w) = &mut self.workflows
            && let Some(v) = workflow_version
        {
            w.withdraw(v, self.started);
        }
        let spend = agent.spend();
        let finished = agent.status() == AgentStatus::Finished;
        // 只有实际执行过的完整同名流程才能归因。审批拒绝和模型超时不计为策略失败。
        let mut skill = trial
            .trace
            .finish(spend.tool_calls)
            .filter(|_| spend.denied == 0);
        let recovered = if finished && agent.tool_errors() == 1 {
            skill
                .clone()
                .zip(trial.failed_step)
                .filter(|(s, i)| i + 1 < s.tools().len())
        } else {
            None
        };
        if agent.tool_errors() > 0 && trial.revision == self.evolution.revision() {
            self.progress = None;
        }
        if agent.tool_errors() > 0
            && let Some(attempt) = skill.take()
            && !(control && self.evolution.active().is_some_and(|s| s.skill == attempt))
            && trial.revision == self.evolution.revision()
        {
            self.evolution.reject(&attempt, self.started, self.started);
        }
        if !finished {
            skill = None;
        }
        self.records.push_back(Experience {
            id: self.started,
            benchmarked: false,
            key: next_key(),
            revision: trial.revision,
            finished,
            spend,
            tool_errors: agent.tool_errors(),
            elapsed: agent.elapsed(),
            recovered,
            control,
            workflow_version,
            reused: skill.is_some() && skill == trial.suggestion,
            skill,
            feedback: None,
        });
        while self.records.len() > self.policy.max_experiences.max(1) {
            let evicted = self.records.pop_front().expect("over capacity");
            self.evolution.retire(&evicted);
        }
        self.evolution
            .check_rollback(&self.records, self.started, &self.policy);
        self.retire_if_needed();
        self.records.back()
    }
}

/// 验收器在释放 ECS 视图后执行。返回 None 时，宿主可以稍后提交反馈。
pub type Evaluator = dyn Fn(Entity, &Experience, &str) -> Option<Feedback> + Send + Sync;

/// 宿主提供的独立验收器。在 ECS 视图外执行，不保存原始问题和回答。
pub trait AnswerVerifier: Send + Sync {
    /// 稳定的独立来源名，同一组中不可重复。
    fn name(&self) -> &str;
    /// 必选验收器拒绝时否决，弃权时不能通过。
    fn required(&self) -> bool {
        false
    }
    /// 只在能够独立判断时投票。无法判定或验收器不可用时返回 None。
    fn verify(
        &self,
        entity: Entity,
        sample: &Experience,
        question: &str,
        answer: &str,
    ) -> Option<bool>;
}

#[derive(Clone)]
enum Assessment {
    Single(Arc<Evaluator>),
    Panel {
        checks: Vec<Arc<dyn AnswerVerifier>>,
        quorum: usize,
    },
}
impl Assessment {
    fn evaluate(
        &self,
        id: Entity,
        sample: &Experience,
        question: Option<&str>,
        answer: &str,
    ) -> Option<Feedback> {
        match self {
            Self::Single(check) => check(id, sample, answer),
            Self::Panel { checks, quorum } => {
                let question = question?;
                let (mut yes, mut no) = (0, 0);
                let mut required_passed = true;
                for check in checks {
                    match check.verify(id, sample, question, answer) {
                        Some(true) => yes += 1,
                        Some(false) if check.required() => return Some(Feedback::Rejected),
                        Some(false) => no += 1,
                        None if check.required() => required_passed = false,
                        None => {}
                    }
                }
                if no >= *quorum {
                    Some(Feedback::Rejected)
                } else if required_passed && yes >= *quorum {
                    Some(if sample.tool_errors == 0 && sample.spend.denied == 0 {
                        Feedback::Accepted
                    } else {
                        Feedback::Rejected
                    })
                } else {
                    None
                }
            }
        }
    }
}

/// 在 ReAct 之后、重用或回收实体之前采集终态。也可通过 [`App::add`] 作为插件安装。
#[derive(Clone, Default)]
pub struct LearningSystem {
    evaluator: Option<Assessment>,
    training: Option<TrainingBridge>,
    extractor: Option<Arc<dyn Fn(Entity, &Experience, &str) -> Vec<Claim> + Send + Sync>>,
    revisions: [Option<Arc<()>>; Shard::COUNT],
    trials: [std::collections::BTreeSet<Entity>; Shard::COUNT],
    cursors: [crate::ecs_core::storage::Cursor; Shard::COUNT],
    pending: u16,
}

impl LearningSystem {
    /// 只采集经验，交由宿主异步验收。
    pub fn new() -> Self {
        Self::default()
    }

    /// 启用可选的模型进化层。仅将同步验收通过且无工具错误、无拒绝记录的训练分区问答交给宿主脱敏。
    /// 返回 None 时丢弃该项，脱敏后的问题也须属于训练分区。每次配置替换前一个接收端。
    pub fn with_training_sink(
        mut self,
        sink: Arc<dyn TrainingSink>,
        redact: impl Fn(Entity, &str, &str) -> Option<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        self.training = Some(TrainingBridge {
            sink,
            redact: Arc::new(redact),
        });
        self
    }
    /// 将脱敏样本写入内置语料库，由语料库检查重复和冲突。
    pub fn with_training_corpus(
        self,
        corpus: Arc<std::sync::Mutex<crate::Corpus>>,
        redact: impl Fn(Entity, &str, &str) -> Option<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        self.with_training_sink(corpus, redact)
    }
    /// 从已通过独立验收的答案抽取事实。回调在 ECS 视图之外运行。
    pub fn with_extractor(
        mut self,
        extract: impl Fn(Entity, &Experience, &str) -> Vec<Claim> + Send + Sync + 'static,
    ) -> Self {
        self.extractor = Some(Arc::new(extract));
        self
    }

    /// 使用宿主的快速同步验收器，参数为实体、执行指标和本次回答。
    pub fn with_evaluator(
        mut self,
        evaluator: impl Fn(Entity, &Experience, &str) -> Option<Feedback> + Send + Sync + 'static,
    ) -> Self {
        self.evaluator = Some(Assessment::Single(Arc::new(evaluator)));
        self
    }

    /// 默认单一验收器可由独立交叉验收替换。门槛必须严格过半，未决任务留给宿主复核。
    pub fn with_verifiers(
        mut self,
        checks: Vec<Arc<dyn AnswerVerifier>>,
        quorum: usize,
    ) -> SysResult<Self> {
        let mut names = std::collections::BTreeSet::new();
        if checks.len() < 2
            || quorum <= checks.len() / 2
            || quorum > checks.len()
            || checks
                .iter()
                .any(|v| v.name().trim().is_empty() || !names.insert(v.name().trim()))
        {
            return Err(crate::ecs_schedule::SystemError::new(
                "learning",
                "invalid verifier panel or quorum",
            ));
        }
        self.evaluator = Some(Assessment::Panel { checks, quorum });
        Ok(self)
    }
}

#[async_trait::async_trait]
impl System for LearningSystem {
    fn name(&self) -> &str {
        "learning"
    }

    fn access(&self) -> Access {
        Access::read_component::<ReactAgent>().and_write_component::<Learning>()
    }

    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        // 只独占含待收集任务的学习分片，其他智能体的学习记录仍可读取。
        static TRIALS: LazyLock<Access> = LazyLock::new(Access::tracked_component::<Learning>);
        let mask = ctx
            .world
            .with_access(&TRIALS, |view| {
                let mut active = 0;
                let changed =
                    view.changed_shards::<Learning>(&mut self.revisions, |shard, part| {
                        let trials = &mut self.trials[shard.index()];
                        if let Some(ids) = part.updates(&mut self.cursors[shard.index()]) {
                            for id in ids {
                                if part.get(id).is_some_and(|l| l.trial.is_some()) {
                                    trials.insert(id);
                                } else {
                                    trials.remove(&id);
                                }
                            }
                        } else {
                            trials.clear();
                            trials.extend(
                                part.iter()
                                    .filter_map(|(id, l)| l.trial.is_some().then_some(*id)),
                            );
                        }
                        if !trials.is_empty() {
                            active |= shard.bit();
                        }
                    });
                self.pending = (self.pending & !changed) | active;
                self.pending
            })
            .await;
        if mask == 0 {
            return Ok(());
        }
        let access = Shard::all().filter(|shard| mask & shard.bit() != 0).fold(
            Access::empty(),
            |access, shard| {
                access
                    .and_read_shard::<ReactAgent>(shard)
                    .and_write_shard::<Learning>(shard)
            },
        );
        let checks = ctx
            .world
            .with_existing(&access, |world| {
                let mut checks = Vec::new();
                let ids: Vec<_> = Shard::all()
                    .filter(|s| mask & s.bit() != 0)
                    .flat_map(|s| self.trials[s.index()].iter().copied())
                    .collect();
                world.edit_selected::<Learning, _>(&ids, |entity, learning, others| {
                    if let Some(agent) = others.get::<ReactAgent>(entity)
                        && let Some(sample) = learning.collect(agent)
                        && sample.finished
                        && self.evaluator.is_some()
                        && let Some(answer) = agent.answer()
                    {
                        let question = if matches!(self.evaluator, Some(Assessment::Panel { .. }))
                            || (self.training.is_some()
                                && sample.tool_errors == 0
                                && sample.spend.denied == 0)
                        {
                            agent.conversation().task_question().map(str::to_owned)
                        } else {
                            None
                        };
                        checks.push((entity, sample.clone(), answer.to_owned(), question));
                    }
                });
                checks
            })
            .await;
        if let Some(evaluate) = &self.evaluator {
            for (entity, sample, answer, question) in checks {
                if let Some(feedback) =
                    evaluate.evaluate(entity, &sample, question.as_deref(), &answer)
                {
                    let claims = match (&self.extractor, feedback) {
                        (Some(extract), Feedback::Accepted) => extract(entity, &sample, &answer),
                        _ => Vec::new(),
                    };
                    let recorded = ctx
                        .world
                        .with_component_mut::<Learning, _>(entity, |learning| {
                            if let Some(learning) = learning
                                && learning.feedback(sample.key(), feedback)
                            {
                                for claim in claims {
                                    learning.learn_fact(sample.key(), claim);
                                }
                                true
                            } else {
                                false
                            }
                        })
                        .await;
                    if recorded
                        && feedback == Feedback::Accepted
                        && let (Some(bridge), Some(q)) = (&self.training, question)
                    {
                        bridge.capture(entity, &q, &answer);
                    }
                }
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl Plugin for LearningSystem {
    fn name(&self) -> &str {
        "learning"
    }

    async fn install(&self, app: &mut App) -> SysResult {
        app.add_system(SystemSpec::new("learning", self.clone()));
        Ok(())
    }
}

/// 在 LearningSystem 之后按实体运行对照实验。仅处理启用 require_benchmark 的组件。
/// 评测期间不持有 ECS 视图。宿主显式选择样本集、模型工厂和报告处理器。
pub struct EvolutionSystem {
    entity: Entity,
    suite: Arc<crate::Benchmark>,
    factory: Arc<dyn Fn(&str) -> crate::LlmService + Send + Sync>,
    report: Box<dyn Fn(&[crate::Report], bool) + Send + Sync>,
    previous: Option<Arc<()>>,
    background: Option<(crate::CommandBuffer, usize, usize)>,
    job: Option<EvaluationJob>,
    version: Option<String>,

    snapshot: Option<(Journal, u64, u64)>,
    on_error: Box<dyn Fn(&crate::ecs_schedule::SystemError) + Send + Sync>,
}

struct EvaluationJob {
    stop: crate::ecs_schedule::StopToken,
    handle: tokio::task::JoinHandle<()>,
    result: tokio::sync::oneshot::Receiver<SysResult<crate::Comparison>>,
}

impl Drop for EvaluationJob {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl EvolutionSystem {
    /// 绑定本地实体和评测套件。检查点恢复后须使用重新映射的实体句柄。
    pub fn new(
        entity: Entity,
        suite: crate::Benchmark,
        factory: impl Fn(&str) -> crate::LlmService + Send + Sync + 'static,
    ) -> Self {
        Self {
            entity,
            suite: Arc::new(suite),
            factory: Arc::new(factory),
            background: None,
            job: None,
            version: None,

            snapshot: None,
            on_error: Box::new(|error| tracing::warn!(%error,"background evaluation failed")),
            report: Box::new(|_, _| {}),
            previous: None,
        }
    }

    /// 后台评测。传入所属应用的外部命令队列。每个系统只启动一场对照实验。
    /// 样本预算包含基线。关停或恢复后，尚未消耗的证据可重新评测。
    pub fn background(mut self, app: &App, parallelism: usize, max_samples: usize) -> Self {
        self.background = Some((app.commands(), parallelism, max_samples));
        self
    }

    /// 允许后台实验跨越普通任务和检查点。宿主必须在模型、输入、工具替身、
    /// 评分器或预算变化时更换实验版本。负反馈、重新提名和策略切换会取消旧结果。
    pub fn continuous(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into()).filter(|v| !v.trim().is_empty());
        self
    }

    /// 后台评测失败时通知宿主。相同证据不会每帧反复扣费。
    pub fn on_error(
        mut self,
        callback: impl Fn(&crate::ecs_schedule::SystemError) + Send + Sync + 'static,
    ) -> Self {
        self.on_error = Box::new(callback);
        self
    }

    async fn apply(&mut self, ctx: &SystemContext, comparison: crate::Comparison) {
        let snapshot = self.snapshot.take();
        let installed = ctx
            .world
            .with_component_mut::<Learning, _>(self.entity, |learning| {
                let Some(l) = learning else { return false };
                if let Some((log, revision, through)) = snapshot {
                    if l.evolution.revision() != revision
                        || !l.progress.as_ref().is_some_and(|p| Arc::ptr_eq(&log, p))
                    {
                        return false;
                    }
                    l.finish_automatic_comparison(&comparison, through, true)
                } else {
                    l.finish_automatic_comparison(&comparison, l.started, false)
                }
            })
            .await;
        self.previous = Some(comparison.identity.clone());
        (self.report)(comparison.reports(), installed);
    }

    /// 在写回之后报告基线、候选和是否晋级。回调运行时不持有 ECS 视图。
    pub fn on_report(
        mut self,
        report: impl Fn(&[crate::Report], bool) + Send + Sync + 'static,
    ) -> Self {
        self.report = Box::new(report);
        self
    }
}

#[async_trait::async_trait]
impl System for EvolutionSystem {
    fn name(&self) -> &str {
        "evolution"
    }
    fn access(&self) -> Access {
        Access::write_shard::<Learning>(Shard::of(self.entity))
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        if let Some(job) = &mut self.job {
            use tokio::sync::oneshot::error::TryRecvError;
            let result = if job.stop.is_stopped() {
                Err(TryRecvError::Closed)
            } else {
                job.result.try_recv()
            };
            match result {
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Closed) => self.previous = None,
                Ok(Ok(comparison)) => self.apply(&ctx, comparison).await,
                Ok(Err(error)) => (self.on_error)(&error),
            }
            self.job = None;
        }
        let plan = ctx
            .world
            .with_component::<Learning, _>(self.entity, |learning| {
                let learning = learning?;
                if !learning.benchmark_required
                    || (learning.trial.is_some()
                        && (self.version.is_none() || self.background.is_none()))
                    || self
                        .previous
                        .as_ref()
                        .is_some_and(|v| Arc::ptr_eq(v, &learning.identity))
                {
                    return None;
                }
                Some(learning.compete([]))
            })
            .await;
        let Some(mut plan) = plan else { return Ok(()) };
        plan.options.retain(|skill| self.suite.supports(skill));
        if plan.options.is_empty() {
            self.previous = Some(plan.identity);
            return Ok(());
        }
        if let Some((queue, parallelism, max_samples)) = self.background.clone() {
            use futures::FutureExt;
            let suite = self.suite.clone();
            let factory = self.factory.clone();
            let stop = ctx.stop_token().clone();
            let cancel = stop.clone();
            let (send, result) = tokio::sync::oneshot::channel();
            self.previous = Some(plan.identity.clone());
            let mut checkpoint = None;
            self.snapshot = None;
            if let Some(version) = self.version.clone() {
                let snap = ctx
                    .world
                    .with_component_mut::<Learning, _>(self.entity, |l| {
                        let l = l.filter(|l| Arc::ptr_eq(&l.identity, &plan.identity))?;
                        let log = Arc::new(std::sync::Mutex::new(
                            l.progress
                                .as_ref()
                                .map(|p| p.lock().unwrap().clone())
                                .unwrap_or_default(),
                        ));
                        l.progress = Some(log.clone());
                        Some((log, l.evolution.revision(), l.started))
                    })
                    .await;
                let Some((log, rev, through)) = snap else {
                    return Ok(());
                };
                self.snapshot = Some((log.clone(), rev, through));
                checkpoint = Some((version, rev, log));
            }
            let handle = tokio::spawn(async move {
                let run = plan.resume(&suite, &*factory, parallelism, max_samples, checkpoint);
                let outcome = tokio::select! {
                    biased;
                    _ = cancel.wait() => return,
                    result = std::panic::AssertUnwindSafe(run).catch_unwind() =>
                        result.unwrap_or_else(|_| Err(crate::ecs_schedule::SystemError::new("evolution", "evaluation panicked"))),
                };
                queue.enqueue(move |_| {
                    let _ = send.send(outcome);
                });
            });
            self.job = Some(EvaluationJob {
                stop,
                handle,
                result,
            });
            return Ok(());
        }
        let comparison = tokio::select! {
            biased;
            _=ctx.stop_token().wait()=>return Ok(()),
            result=plan.run(&self.suite,&*self.factory)=>result?,
        };
        self.apply(&ctx, comparison).await;
        Ok(())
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
