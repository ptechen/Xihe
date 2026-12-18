//! 可选的实体级学习。为负责同类任务的智能体附加 [`Learning`]，
//! 在 ReAct 之后运行 [`LearningSystem`]。只有宿主提交的验收结果可以产生技能。
//! 独立任务域应使用不同的实体。经验中不保存问题、回答、工具参数或返回值。

mod layers;
pub use layers::{Fact, Procedure, WorkingMemory};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::agent::{AgentStatus, ReactAgent, Spend, ToolOutcome};
use crate::agent_evolution::EvolutionHistory;
use crate::agent_llm::{ChatMessage, GenerationRequest, Role, ToolCall};
use crate::agent_runtime::{App, Plugin};
use crate::agent_skill::{Skill, ToolTrace};
use crate::ecs_core::{Entity, Shard};
use crate::ecs_schedule::{Access, SysResult, System, SystemContext, SystemSpec};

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
    replay: bool,
}

/// 可选 ECS 组件。一个实例对应一个智能体的同类任务，显式导入才能跨实体复用。
#[derive(Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Learning {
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

    fn finish_automatic_comparison(&mut self, comparison: &crate::Comparison) -> bool {
        if comparison.winner().is_some() {
            return self.apply_comparison(comparison);
        }
        if !Arc::ptr_eq(&comparison.identity, &self.identity) || self.trial.is_some() {
            return false;
        }
        // 首份报告是基线。只消耗实际参加本轮评测的流程，保留其他流程和未决反馈。
        let tested: std::collections::HashSet<_> = comparison.reports()[1..]
            .iter()
            .map(|report| report.strategy.as_slice())
            .collect();
        self.evolution.dismiss_tested_candidate(&tested);
        for record in &mut self.records {
            if record.revision == self.evolution.revision()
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
            Arc::make_mut(&mut self.identity);
        }
        changed
    }

    pub(crate) fn install_verified(&mut self, skill: Skill) {
        Arc::make_mut(&mut self.identity);
        self.evolution.install(skill, self.started, &self.policy);
    }

    /// 手动回滚一个版本。已开始的任务继续使用原策略。
    pub fn rollback(&mut self) -> bool {
        let changed = self.evolution.rollback(self.started);
        if changed {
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
        if let Some(memory) = &mut self.layers {
            memory.digest(record, self.started);
        }
        if !matches!(feedback, Feedback::Prefer(_)) {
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
        self.trial = Some(Trial {
            task: agent.task_id(),
            revision: self.evolution.revision(),
            style: self.preference(),
            reflection: self
                .records
                .back()
                .filter(|_| self.policy.reflect)
                .and_then(Experience::reflection)
                .or_else(|| {
                    let active = self.evolution.active().filter(|_| self.policy.reflect)?;
                    self.procedures()
                        .iter()
                        .find(|p| p.skill == active.skill)?
                        .reflection
                }),
            suggestion: self.evolution.active().map(|s| s.skill.clone()),
            trace: ToolTrace::default(),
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
        let spend = agent.spend();
        let finished = agent.status() == AgentStatus::Finished;
        // 只有实际执行过的完整同名流程才能归因。审批拒绝和模型超时不计为策略失败。
        let mut skill = trial
            .trace
            .finish(spend.tool_calls)
            .filter(|_| spend.denied == 0);
        if agent.tool_errors() > 0
            && let Some(attempt) = skill.take()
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
            skill,
            feedback: None,
        });
        while self.records.len() > self.policy.max_experiences.max(1) {
            let evicted = self.records.pop_front().expect("over capacity");
            self.evolution.retire(&evicted);
        }
        self.evolution
            .check_rollback(&self.records, self.started, &self.policy);
        self.records.back()
    }
}

/// 验收器在释放 ECS 视图后执行。返回 None 时，宿主可以稍后提交反馈。
pub type Evaluator = dyn Fn(Entity, &Experience, &str) -> Option<Feedback> + Send + Sync;

/// 在 ReAct 之后、重用或回收实体之前采集终态。也可通过 [`App::add`] 作为插件安装。
#[derive(Clone, Default)]
pub struct LearningSystem {
    evaluator: Option<Arc<Evaluator>>,
    revisions: [Option<Arc<()>>; Shard::COUNT],
    pending: u16,
}

impl LearningSystem {
    /// 只采集经验，交由宿主异步验收。
    pub fn new() -> Self {
        Self::default()
    }

    /// 使用宿主的快速同步验收器，参数为实体、执行指标和本次回答。
    pub fn with_evaluator(
        mut self,
        evaluator: impl Fn(Entity, &Experience, &str) -> Option<Feedback> + Send + Sync + 'static,
    ) -> Self {
        self.evaluator = Some(Arc::new(evaluator));
        self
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
                        if part.iter().any(|(_, learning)| learning.trial.is_some()) {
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
            .with_access(&access, |world| {
                let mut checks = Vec::new();
                world.edit_with::<Learning, _>(|entity, learning, others| {
                    if let Some(agent) = others.get::<ReactAgent>(entity)
                        && let Some(sample) = learning.collect(agent)
                        && sample.finished
                        && self.evaluator.is_some()
                        && let Some(answer) = agent.answer()
                    {
                        checks.push((entity, sample.clone(), answer.to_owned()));
                    }
                });
                checks
            })
            .await;
        if let Some(evaluate) = &self.evaluator {
            for (entity, sample, answer) in checks {
                if let Some(feedback) = evaluate(entity, &sample, &answer) {
                    ctx.world
                        .with_component_mut::<Learning, _>(entity, |learning| {
                            if let Some(learning) = learning {
                                learning.feedback(sample.key(), feedback);
                            }
                        })
                        .await;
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
    suite: crate::Benchmark,
    factory: Box<dyn Fn(&str) -> crate::LlmService + Send + Sync>,
    report: Box<dyn Fn(&[crate::Report], bool) + Send + Sync>,
    previous: Option<Arc<()>>,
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
            suite,
            factory: Box::new(factory),
            report: Box::new(|_, _| {}),
            previous: None,
        }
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
        let plan = ctx
            .world
            .with_component::<Learning, _>(self.entity, |learning| {
                let learning = learning?;
                if !learning.benchmark_required
                    || learning.trial.is_some()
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
        let comparison = tokio::select! {
            biased;
            _=ctx.stop_token().wait()=>return Ok(()),
            result=plan.run(&self.suite,&self.factory)=>result?,
        };
        let installed = ctx
            .world
            .with_component_mut::<Learning, _>(self.entity, |learning| {
                learning.is_some_and(|l| l.finish_automatic_comparison(&comparison))
            })
            .await;
        self.previous = Some(comparison.identity.clone());
        (self.report)(comparison.reports(), installed);
        Ok(())
    }
}
