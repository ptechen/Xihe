//! 用独立 World 和固定工具响应对照评测策略。验收答案由宿主持有，模型看不到评分规则。

use crate::agent::Spend;
use crate::agent_llm::ToolDescriptor;
use crate::ecs_schedule::{SysResult, SystemError};
use crate::{
    AgentStatus, App, EventKind, FnTool, Learning, LearningSystem, LlmService, Observer,
    ReactAgent, ReactPlugin, Skill, ToolOutcome, ToolRegistry,
};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

fn invalid(reason: &str) -> SystemError {
    SystemError::new("benchmark", reason)
}

/// 独立的验收任务。请使用与发现集分离的样本。
pub struct Case {
    id: String,
    question: String,
    grade: Box<dyn Fn(&str) -> u8 + Send + Sync>,
    tools: ToolRegistry,
}

impl Case {
    /// 完全相等得 100 分，其他回答得 0 分。
    pub fn exact(
        id: impl Into<String>,
        question: impl Into<String>,
        expected: impl Into<String>,
    ) -> Self {
        let expected = expected.into();
        Self::graded(
            id,
            question,
            move |answer| if answer == expected { 100 } else { 0 },
        )
    }

    /// 返回 0 到 100 分，只有满分通过验收。
    pub fn graded(
        id: impl Into<String>,
        question: impl Into<String>,
        grade: impl Fn(&str) -> u8 + Send + Sync + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            question: question.into(),
            grade: Box::new(grade),
            tools: ToolRegistry::new(),
        }
    }

    /// 添加只读工具替身。按完整 JSON 参数匹配，未声明的输入会产生工具错误。
    pub fn fixture(mut self, descriptor: ToolDescriptor, replies: Vec<(Value, String)>) -> Self {
        self.tools.register(
            FnTool::new(
                descriptor.name,
                descriptor.description,
                move |_, call| match replies.iter().find(|(args, _)| *args == call.arguments) {
                    Some((_, answer)) => {
                        ToolOutcome::ok(Value::String(answer.clone()), answer.clone())
                    }
                    None => ToolOutcome::error("unexpected benchmark arguments"),
                },
            )
            .with_parameters(descriptor.parameters)
            .with_readonly(),
        );
        self
    }
}

/// 单次执行的计量。报告不携带原始问题、回复或工具参数。
#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "persist", derive(serde::Deserialize))]
pub struct Measurement {
    /// 由宿主指定的独立任务 ID。
    pub case: String,
    /// 请求配置的模型名，可能是路由别名。
    pub model: String,
    /// 按轮次记录提供方实际返回的模型标识，空字符串表示该轮未报告。
    pub response_models: Vec<String>,
    /// 各轮输入和输出 token 是否都可用于比较。零值与缺报无法区分时按缺报处理。
    pub usage_complete: Vec<bool>,
    /// 提供方标识。
    pub provider: String,
    /// 验收评分，运行失败为零分。
    pub quality: u8,
    /// 正常产生最终回答。
    pub finished: bool,
    /// 运行结束且通过验收。
    pub passed: bool,
    /// 模型与工具消耗。
    pub spend: Spend,
    /// 工具错误数。
    pub tool_errors: usize,
    /// 本轮墙钟耗时。
    pub elapsed: Duration,
    /// 实际执行的完整无错轨迹。
    pub trace: Vec<String>,
}

impl Measurement {
    // 允许基线与候选轮数不同，但每轮都必须能归因到同一个模型。
    fn actual_model(&self) -> Option<&str> {
        let first = self.response_models.first()?;
        (self.response_models.len() == self.spend.turns
            && !first.trim().is_empty()
            && self.response_models.iter().all(|model| model == first))
        .then_some(first.as_str())
    }
}

/// 按相同顺序测试过一组任务的策略。
#[derive(Debug, serde::Serialize)]
pub struct Report {
    #[serde(skip)]
    suite: std::sync::Arc<()>,
    /// 提示中的工具序列，空序列代表无技能基线。
    pub strategy: Vec<String>,
    /// 每个独立样本的结果。
    pub samples: Vec<Measurement>,
}

impl Report {
    /// 通过验收的样本量。
    pub fn passed(&self) -> usize {
        self.samples.iter().filter(|s| s.passed).count()
    }

    /// 是否每个样本的每次模型调用都有完整的 token 用量。
    pub fn has_complete_usage(&self) -> bool {
        !self.samples.is_empty()
            && self.samples.iter().all(|s| {
                s.spend.turns > 0
                    && s.usage_complete.len() == s.spend.turns
                    && s.usage_complete.iter().all(|&complete| complete)
            })
    }

    /// 汇总耗费，依次为错误与拒绝、已知 token、工具调用与模型轮数。
    pub fn costs(&self) -> [u128; 4] {
        let mut costs = [0; 4];
        for s in &self.samples {
            costs[0] += s.tool_errors as u128 + s.spend.denied as u128;
            costs[1] += s.spend.input_tokens as u128 + s.spend.output_tokens as u128;
            costs[2] += s.spend.tool_calls as u128;
            costs[3] += s.spend.turns as u128;
        }
        costs
    }

    fn comparable_costs(&self, include_tokens: bool) -> [u128; 4] {
        let mut costs = self.costs();
        if !include_tokens {
            costs[1] = 0;
        }
        costs
    }

    /// 配对任务双方均完成、逐项无质量退化，且至少一项质量提升或开销严格改善。耗时只用于观测。
    pub fn improves(&self, base: &Self) -> bool {
        if !std::sync::Arc::ptr_eq(&self.suite, &base.suite)
            || self.samples.is_empty()
            || self.samples.len() != base.samples.len()
        {
            return false;
        }
        let mut better = false;
        for (next, old) in self.samples.iter().zip(&base.samples) {
            let Some(actual) = next.actual_model() else {
                return false;
            };
            if !next.finished
                || !old.finished
                || next.case != old.case
                || next.model != old.model
                || old.actual_model() != Some(actual)
                || next.provider != old.provider
                || next.quality < old.quality
                || old.passed && !next.passed
            {
                return false;
            }
            better |= next.quality > old.quality || next.passed && !old.passed;
        }
        let include_tokens = self.has_complete_usage() && base.has_complete_usage();
        let a = self.comparable_costs(include_tokens);
        let b = base.comparable_costs(include_tokens);
        a[0] <= b[0] && (better || (a != b && a.iter().zip(b).all(|(&x, y)| x <= y)))
    }
}

/// 基线和候选共用的任务集、系统提示与执行预算。
pub struct Benchmark {
    identity: std::sync::Arc<()>,
    cases: Vec<Case>,
    instruction: String,
    timeout: Duration,
    token_budget: Option<u64>,
}

/// 每个实验独享，避免后台工作线程访问 World。检查点只保存计量，不保存用例内容。
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct Progress {
    key: (String, u64, Vec<String>, Vec<Vec<String>>),
    rows: Vec<Vec<Measurement>>,
}
pub(crate) type Journal = std::sync::Arc<std::sync::Mutex<Progress>>;

impl Progress {
    pub(crate) fn completed(&self) -> usize {
        self.rows.iter().map(Vec::len).sum()
    }
}
impl Benchmark {
    /// 验证非空任务集和 ID 唯一性。
    pub fn new(instruction: impl Into<String>, cases: Vec<Case>) -> SysResult<Self> {
        let mut ids = HashSet::new();
        if cases.is_empty()
            || cases
                .iter()
                .any(|c| c.id.trim().is_empty() || !ids.insert(c.id.trim()))
        {
            return Err(invalid("need distinct nonempty case IDs"));
        }
        Ok(Self {
            identity: std::sync::Arc::default(),
            cases,
            instruction: instruction.into(),
            timeout: Duration::from_secs(60),
            token_budget: None,
        })
    }

    /// 设置单个样本的最长运行时间。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 单个样本的 token 阈值。受提供方用量报告影响，在下一次调用前检查。
    pub fn with_token_budget(mut self, tokens: std::num::NonZeroU64) -> Self {
        self.token_budget = Some(tokens.get());
        self
    }

    pub(crate) fn supports(&self, skill: &Skill) -> bool {
        self.cases
            .iter()
            .all(|case| skill.visible(&case.tools.descriptors()))
    }

    /// 每个样本重新创建模型客户端。只安装本样本的工具替身，拒绝日志回放。
    pub async fn run(
        &self,
        skill: Option<&Skill>,
        mut service: impl FnMut(&str) -> LlmService,
    ) -> SysResult<Report> {
        self.sample(skill, &mut service, None, 0).await
    }

    async fn sample(
        &self,
        skill: Option<&Skill>,
        mut service: impl FnMut(&str) -> LlmService,
        journal: Option<&Journal>,
        row: usize,
    ) -> SysResult<Report> {
        if skill.is_some_and(|skill| !self.supports(skill)) {
            return Err(invalid("benchmark lacks required tools"));
        }
        let mut samples = journal
            .map(|log| log.lock().unwrap().rows[row].clone())
            .unwrap_or_default();
        for case in self.cases.iter().skip(samples.len()) {
            let llm = service(&case.id);
            if llm.is_replay() {
                return Err(invalid("replay is not fresh evaluation evidence"));
            }
            let provider = llm.provider_id();
            let model = llm.model();
            let mut app = App::new();
            app.insert_resource(llm).insert_resource(case.tools.clone());
            app.add(ReactPlugin::new(8)).await?;
            app.add(LearningSystem::new()).await?;
            let mut learning = Learning::new();
            if let Some(skill) = skill {
                learning.install_verified(skill.clone());
            }
            let mut agent = ReactAgent::new("benchmark", &self.instruction);
            if let Some(tokens) = self.token_budget {
                agent = agent.with_guardrails(crate::Guardrails::new().with_token_budget(tokens));
            }
            let id = app
                .world_mut()
                .spawn_with((agent.ask(&case.question), learning));
            let start = std::time::Instant::now();
            tokio::time::timeout(self.timeout, app.run(8))
                .await
                .map_err(|_| invalid("case timed out"))??;
            let elapsed = start.elapsed();
            let agent = app.world().get::<ReactAgent>(id).unwrap();
            // 每个样本独占一个 App，观察器只包含本次评测的模型响应。
            let (response_models, usage_complete) = app
                .world()
                .resource::<Observer>()
                .ok_or_else(|| invalid("missing benchmark observer"))?
                .events()
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::Model {
                        model,
                        input_tokens,
                        output_tokens,
                        failed: false,
                        ..
                    } => Some((model.clone(), *input_tokens > 0 && *output_tokens > 0)),
                    _ => None,
                })
                .unzip();
            let done = agent.status() == AgentStatus::Finished;
            let quality = if done {
                agent.answer().map_or(0, &case.grade)
            } else {
                0
            };
            if quality > 100 {
                return Err(invalid("quality exceeds 100"));
            }
            let trace = app
                .world()
                .get::<Learning>(id)
                .unwrap()
                .experiences()
                .back()
                .and_then(|e| e.skill.as_ref())
                .map(|s| s.tools().to_vec())
                .unwrap_or_default();
            samples.push(Measurement {
                case: case.id.clone(),
                provider,
                model,
                response_models,
                usage_complete,
                quality,
                finished: done,
                passed: done && quality == 100,
                spend: agent.spend(),
                tool_errors: agent.tool_errors(),
                elapsed,
                trace,
            });
            if let Some(log) = journal {
                log.lock().unwrap().rows[row].push(samples.last().unwrap().clone());
            }
        }
        Ok(Report {
            suite: self.identity.clone(),
            strategy: skill.map(|s| s.tools().to_vec()).unwrap_or_default(),
            samples,
        })
    }
}

/// 从一个学习组件分离的对照实验。可在释放 World 视图之后运行。
pub struct Competition {
    pub(crate) identity: std::sync::Arc<()>,
    pub(crate) base: Option<Skill>,
    pub(crate) options: Vec<Skill>,
    pub(crate) minimum: usize,
}

/// 只有原学习组件能提交本次评测选出的版本。报告仅供读取。
pub struct Comparison {
    pub(crate) identity: std::sync::Arc<()>,
    pub(crate) winner: Option<Skill>,
    reports: Vec<Report>,
}

impl Comparison {
    /// 第一项是基线，其余按去重后的候选顺序排列。
    pub fn reports(&self) -> &[Report] {
        &self.reports
    }

    /// 未严格优于基线时为 None。
    pub fn winner(&self) -> Option<&Skill> {
        self.winner.as_ref()
    }
}

impl Competition {
    /// 对所有候选执行同一组新任务。晋级要求每次均通过、确实使用候选且没有工具错误或拒绝。
    pub async fn run(
        self,
        suite: &Benchmark,
        mut service: impl FnMut(&str) -> LlmService,
    ) -> SysResult<Comparison> {
        if suite.cases.len() < self.minimum {
            return Err(invalid("insufficient independent validation cases"));
        }
        let base = suite.run(self.base.as_ref(), &mut service).await?;
        let mut candidates = Vec::new();
        for skill in self.options {
            if suite.supports(&skill) {
                let next = suite.run(Some(&skill), &mut service).await?;
                candidates.push((skill, next));
            }
        }
        Ok(Self::rank(self.identity, base, candidates))
    }

    /// 单独完成基线后并行验证候选，结果始终按提名顺序排序。预算包含基线。
    pub async fn run_bounded(
        self,
        suite: &Benchmark,
        service: impl Fn(&str) -> LlmService + Sync,
        parallelism: usize,
        max_samples: usize,
    ) -> SysResult<Comparison> {
        self.resume(suite, service, parallelism, max_samples, None)
            .await
    }
    pub(crate) async fn resume(
        mut self,
        suite: &Benchmark,
        service: impl Fn(&str) -> LlmService + Sync,
        parallelism: usize,
        max_samples: usize,
        checkpoint: Option<(String, u64, Journal)>,
    ) -> SysResult<Comparison> {
        use futures::{StreamExt, TryStreamExt};
        self.options.retain(|skill| suite.supports(skill));
        if parallelism == 0
            || suite.cases.len() < self.minimum
            || (self.options.len() + 1) > max_samples / suite.cases.len()
        {
            return Err(invalid(
                "invalid concurrency or insufficient evaluation budget",
            ));
        }
        let journal = checkpoint.map(|(version, revision, log)| {
            let strategies: Vec<_> = std::iter::once(
                self.base
                    .as_ref()
                    .map(|s| s.tools().to_vec())
                    .unwrap_or_default(),
            )
            .chain(self.options.iter().map(|s| s.tools().to_vec()))
            .collect();
            let cases: Vec<_> = suite.cases.iter().map(|c| c.id.clone()).collect();
            let key = (version, revision, cases, strategies);
            let mut data = log.lock().unwrap();
            if data.key != key
                || data.rows.len() != key.3.len()
                || data.rows.iter().any(|row| {
                    row.len() > suite.cases.len()
                        || row.iter().zip(&suite.cases).any(|(m, c)| m.case != c.id)
                })
            {
                *data = Progress {
                    rows: vec![vec![]; key.3.len()],
                    key,
                };
            }
            drop(data);
            log
        });
        let log = journal.as_ref();
        let base = suite.sample(self.base.as_ref(), &service, log, 0).await?;
        let factory = &service;
        let candidates = futures::stream::iter(self.options.into_iter().enumerate())
            .map(|(i, skill)| async move {
                let report = suite.sample(Some(&skill), factory, log, i + 1).await?;
                Ok::<_, SystemError>((skill, report))
            })
            .buffered(parallelism)
            .try_collect()
            .await?;
        Ok(Self::rank(self.identity, base, candidates))
    }

    fn rank(
        identity: std::sync::Arc<()>,
        base: Report,
        candidates: Vec<(Skill, Report)>,
    ) -> Comparison {
        let mut reports = vec![base];
        let mut eligible = Vec::new();
        for (skill, next) in candidates {
            if next
                .samples
                .iter()
                .all(|s| s.passed && s.trace == skill.tools())
                && next.costs()[0] == 0
                && next.improves(&reports[0])
            {
                eligible.push((reports.len(), skill));
            }
            reports.push(next);
        }
        // 全部入围者使用相同的排序指标，避免缺报者因总数偏低而胜出。
        let include_tokens = reports[0].has_complete_usage()
            && eligible
                .iter()
                .all(|(i, _)| reports[*i].has_complete_usage());
        let winner = eligible
            .into_iter()
            .min_by_key(|(i, _)| reports[*i].comparable_costs(include_tokens))
            .map(|(_, skill)| skill);
        Comparison {
            identity,
            winner,
            reports,
        }
    }
}

mod corpus;
pub use corpus::{Corpus, Experiment, Partition};
