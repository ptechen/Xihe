//! 元策略只迁移打分。模型、工具和规划提示均由目标域重新授权。
use super::*;
use crate::{AgentRuntime, Guardrails, RuntimeBuilder, WorkerProfile};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 宿主提供的执行方案。同一标识应保持同一含义，变更策略时使用新的标识。
#[derive(Clone, Debug)]
pub struct Strategy {
    /// 跨域匹配使用的稳定标识。
    pub id: String,
    /// 当前域允许的模型。
    pub model: String,
    /// 期望使用的工具，与宿主权限取交集。
    pub tools: Vec<String>,
    /// 宿主规划指令。
    pub planning: String,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Stats {
    trials: f64,
    reward: f64,
    #[serde(default)]
    lifetime: u64,
    #[serde(default)]
    accepted: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Usage {
    seconds: f64,
    input: f64,
    output: f64,
}

impl Usage {
    fn record(previous: Option<&Self>, sample: &Experience) -> Self {
        let average = |value: f64, prior: fn(&Self) -> f64| {
            previous.map_or(value, |old| 0.8 * prior(old) + 0.2 * value)
        };
        Self {
            seconds: average(sample.elapsed.as_secs_f64(), |p| p.seconds),
            input: average(sample.spend.input_tokens as f64, |p| p.input),
            output: average(sample.spend.output_tokens as f64, |p| p.output),
        }
    }
}

/// 同一域采用同一货币。没有实际用量时使用宿主的单任务估算。
#[derive(Clone, Debug)]
pub struct ModelPrice {
    /// 每百万输入 token 的费用。
    pub input: f64,
    /// 每百万输出 token 的费用。
    pub output: f64,
    /// 启动时或缺少用量时的任务成本。
    pub estimate: f64,
    /// 初始延迟估计。
    pub latency: Duration,
}

/// 由宿主在当前任务域显式授权的价格与取舍，不随检查点恢复。
pub struct RoutingCosts {
    /// 按实际模型标识索引。启用后，未报价的模型不参与选择。
    pub prices: BTreeMap<String, ModelPrice>,
    /// 成本归一化尺度，必须为正数。
    pub cost_scale: f64,
    /// 延迟归一化尺度，必须大于零。
    pub latency_scale: Duration,
    /// 任务难度为 1 到 5，数值越大越重视正确性。
    pub difficulty: u8,
}
impl RoutingCosts {
    fn penalty(&self, price: &ModelPrice, usage: Option<&Usage>) -> f64 {
        let seconds = usage.map_or(price.latency.as_secs_f64(), |u| u.seconds);
        let cost = match usage {
            Some(u) if u.input + u.output > 0. && price.input + price.output > 0. => {
                (u.input * price.input + u.output * price.output) / 1_000_000.
            }
            _ => price.estimate,
        };
        (cost / self.cost_scale + seconds / self.latency_scale.as_secs_f64())
            / f64::from(self.difficulty)
    }
}

/// 按域维护折扣 UCB 统计。序列化只保存打分，恢复时必须重新授权策略和迁移边。
#[derive(Default, Serialize, Deserialize)]
pub struct MetaRouter {
    stats: BTreeMap<String, BTreeMap<String, Stats>>,
    // 只保存已完成会话的样本、失败水位。协商授权和建议都由宿主重新提供。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) councils: BTreeMap<String, (u64, u64)>,
    #[serde(skip)]
    local: BTreeMap<String, BTreeMap<String, Strategy>>,
    #[serde(skip)]
    transfer: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip)]
    identity: Arc<()>,
    #[serde(skip)]
    advice: BTreeMap<String, (String, u8)>,
    #[serde(skip)]
    costs: BTreeMap<String, RoutingCosts>,
}

/// 同一实体的连续试验。以任务序号记录策略切换点，延迟验收仍归属原策略。
pub struct MetaTrial {
    router: Arc<()>,
    member: Arc<()>,
    domain: String,
    strategy: String,
    entity: Entity,
    guard: Guardrails,
    assignments: BTreeMap<u64, String>,
    recorded: BTreeSet<u64>,
}
impl MetaTrial {
    /// 向这个实体提交任务。
    pub fn entity(&self) -> Entity {
        self.entity
    }
    /// 本次执行的策略标识。
    pub fn strategy(&self) -> &str {
        &self.strategy
    }
}

impl MetaRouter {
    /// 启用域内的成本和延迟打分。只使用该域实际计分的任务，不迁移其他域的费用。
    pub fn set_costs(&mut self, domain: &str, costs: RoutingCosts) -> bool {
        if !costs.cost_scale.is_finite()
            || costs.cost_scale <= 0.
            || costs.latency_scale.is_zero()
            || !(1..=5).contains(&costs.difficulty)
            || !self
                .local
                .get(domain)
                .is_some_and(|arms| arms.values().any(|a| costs.prices.contains_key(&a.model)))
            || costs.prices.values().any(|p| {
                [p.input, p.output, p.estimate]
                    .iter()
                    .any(|v| !v.is_finite() || *v < 0.)
            })
        {
            return false;
        }
        self.costs.insert(domain.into(), costs);
        true
    }

    /// 在下一次派发前由宿主分类，非法难度不改变既有策略。
    pub fn set_difficulty(&mut self, domain: &str, difficulty: u8) -> bool {
        if let Some(policy) = self
            .costs
            .get_mut(domain)
            .filter(|_| (1..=5).contains(&difficulty))
        {
            policy.difficulty = difficulty;
            return true;
        }
        false
    }

    #[cfg(feature = "cluster")]
    pub(crate) fn authorization(&self) -> Arc<()> {
        self.identity.clone()
    }

    #[cfg(feature = "persist")]
    pub(crate) fn saved_scores(&self) -> Self {
        Self {
            stats: self.stats.clone(),
            councils: self.councils.clone(),
            ..Default::default()
        }
    }

    /// 已核实的团队建议最多提供一票先验，在八次本地计分后失效。未授权策略不接纳。
    pub fn advise(&mut self, domain: &str, strategy: &str) -> bool {
        if !self
            .local
            .get(domain)
            .is_some_and(|m| m.contains_key(strategy))
        {
            return false;
        }
        self.advice.insert(domain.into(), (strategy.into(), 8));
        true
    }
    /// 当前域已记录的验收或失败次数。
    pub fn observations(&self, domain: &str) -> u64 {
        self.stats
            .get(domain)
            .into_iter()
            .flat_map(|m| m.values())
            .fold(0u64, |n, s| n.saturating_add(s.lifetime))
    }
    /// 已计分的执行失败和未获通过的验收次数。
    pub fn failures(&self, domain: &str) -> u64 {
        self.stats
            .get(domain)
            .into_iter()
            .flat_map(BTreeMap::values)
            .fold(0u64, |n, s| {
                n.saturating_add(s.lifetime.saturating_sub(s.accepted))
            })
    }
    /// 声明当前域能使用的策略，拒绝重复标识。
    pub fn allow(&mut self, domain: &str, strategy: Strategy) -> bool {
        if domain.trim().is_empty()
            || strategy.model.trim().is_empty()
            || strategy.id.trim().is_empty()
        {
            return false;
        }
        let options = self.local.entry(domain.into()).or_default();
        if options.contains_key(&strategy.id) {
            return false;
        }
        options.insert(strategy.id.clone(), strategy);
        true
    }
    /// 只允许从 source 向 target 迁移同名方案的统计量。
    pub fn relate(&mut self, source: &str, target: &str) -> bool {
        source != target
            && self
                .transfer
                .entry(target.into())
                .or_default()
                .insert(source.into())
    }
    /// 按近期质量和探索奖励选择。每个方案最多接收两次外域样本的权重。
    pub fn select(&self, domain: &str) -> Option<&Strategy> {
        let local = self.stats.get(domain);
        let total: f64 = local
            .into_iter()
            .flat_map(BTreeMap::values)
            .map(|s| s.trials)
            .sum();
        let costs = self.costs.get(domain);
        let score = |strategy: &Strategy| {
            let id = strategy.id.as_str();
            let (n, r) = local
                .and_then(|m| m.get(id))
                .map_or((0., 0.), |s| (s.trials, s.reward));
            let (mut foreign, mut reward) = (0., 0.);
            for source in self.transfer.get(domain).into_iter().flatten() {
                if let Some(s) = self.stats.get(source).and_then(|m| m.get(id)) {
                    foreign += s.trials;
                    reward += s.reward;
                }
            }
            let prior = foreign.min(2.);
            let bonus = if foreign > 0. {
                prior * reward / foreign
            } else {
                0.
            };
            // 长期验收率提供至多三次等效观测，避免短期折扣抹掉既有经验。
            let anchor = local.and_then(|m| m.get(id)).filter(|s| s.lifetime >= 5);
            let weight = if anchor.is_some() { 3. } else { 0. };
            let successes = anchor.map_or(0., |s| weight * s.accepted as f64 / s.lifetime as f64);
            let hint = f64::from(
                self.advice
                    .get(domain)
                    .is_some_and(|(arm, left)| arm == id && *left > 0),
            );
            let mean = (r + bonus + 0.5 + successes + hint) / (n + prior + 1. + weight + hint);
            let penalty = costs.map_or(0., |policy| {
                let usage = local
                    .and_then(|arms| arms.get(id))
                    .and_then(|s| s.usage.as_ref());
                policy.penalty(&policy.prices[&strategy.model], usage)
            });
            mean + (2. * (total + 1.).ln() / (n + 1.)).sqrt() - penalty
        };
        self.local
            .get(domain)?
            .values()
            .filter(|s| costs.is_none_or(|p| p.prices.contains_key(&s.model)))
            .max_by(|a, b| score(a).total_cmp(&score(b)).then_with(|| b.id.cmp(&a.id)))
    }
    /// 为选中的策略创建独立会话。不会复制源域的提示、对话、工具权限或模型。
    pub fn register(
        &self,
        builder: &mut RuntimeBuilder,
        domain: &str,
        name: &str,
        guard: Guardrails,
        profile: WorkerProfile,
    ) -> SysResult<MetaTrial> {
        let arm = self.select(domain).ok_or_else(|| {
            crate::ecs_schedule::SystemError::new("meta", "missing local strategy")
        })?;
        let tools: Vec<_> = arm
            .tools
            .iter()
            .filter(|t| guard.is_tool_allowed(t))
            .cloned()
            .collect();
        let agent = ReactAgent::new(name, &arm.planning)
            .with_model(arm.model.clone())
            .with_guardrails(guard.clone().allowing(tools));
        let learning = Learning::new();
        let member = learning.member.clone();
        let entity = builder.register(agent, learning, profile)?;
        Ok(MetaTrial {
            router: self.identity.clone(),
            member,
            domain: domain.into(),
            strategy: arm.id.clone(),
            entity,
            guard,
            assignments: BTreeMap::from([(1, arm.id.clone())]),
            recorded: BTreeSet::new(),
        })
    }
    /// 按上轮反馈自动选取下一策略。只在空闲边界切换，并清除跨策略对话。
    pub fn submit_next(
        &mut self,
        trial: &mut MetaTrial,
        rt: &mut AgentRuntime,
        question: &str,
    ) -> SysResult {
        let err = || crate::ecs_schedule::SystemError::new("meta", "invalid trial or busy worker");
        let world = rt.app().world();
        let l = world
            .get::<Learning>(trial.entity)
            .filter(|l| Arc::ptr_eq(&trial.member, &l.member))
            .ok_or_else(err)?;
        let next = l.started.checked_add(1).ok_or_else(err)?;
        if !Arc::ptr_eq(&trial.router, &self.identity) {
            return Err(err());
        }
        rt.check_submit(trial.entity, question)?;
        self.observe_learning(trial, l);
        let arm = self.select(&trial.domain).ok_or_else(err)?;
        let agent = rt
            .app_mut()
            .world_mut()
            .get_mut::<ReactAgent>(trial.entity)
            .ok_or_else(err)?;
        if arm.id != trial.strategy {
            let tools = arm
                .tools
                .iter()
                .filter(|t| trial.guard.is_tool_allowed(t))
                .cloned()
                .collect();
            agent.switch_strategy(
                &arm.model,
                &arm.planning,
                trial.guard.clone().allowing(tools),
            );
            trial.strategy.clone_from(&arm.id);
            trial.assignments.insert(next, arm.id.clone());
        }
        agent.push_question(question);
        Ok(())
    }
    /// 收集所有尚未计分的明确验收或执行失败。回放、重复及其他运行时的反馈不计入。
    pub fn observe(&mut self, trial: &mut MetaTrial, rt: &AgentRuntime) -> bool {
        if !Arc::ptr_eq(&trial.router, &self.identity) {
            return false;
        }
        let Some(l) = rt
            .app()
            .world()
            .get::<Learning>(trial.entity)
            .filter(|l| Arc::ptr_eq(&trial.member, &l.member))
        else {
            return false;
        };
        self.observe_learning(trial, l)
    }
    fn observe_learning(&mut self, trial: &mut MetaTrial, l: &Learning) -> bool {
        if let Some(first) = l.experiences().front() {
            trial.recorded.retain(|&id| id >= first.id);
            if let Some((&keep, _)) = trial.assignments.range(..=first.id).next_back() {
                trial.assignments.retain(|&id, _| id >= keep);
            }
        }
        let mut changed = false;
        for e in l.experiences() {
            if e.finished && matches!(e.feedback, None | Some(Feedback::Prefer(_))) {
                continue;
            }
            let Some((_, strategy)) = trial.assignments.range(..=e.id).next_back() else {
                continue;
            };
            if !trial.recorded.insert(e.id) {
                continue;
            }
            let success = e.finished
                && e.feedback == Some(Feedback::Accepted)
                && e.spend.denied == 0
                && e.tool_errors == 0;
            let arms = self.stats.entry(trial.domain.clone()).or_default();
            for s in arms.values_mut() {
                s.trials *= 0.97;
                s.reward *= 0.97;
            }
            let s = arms.entry(strategy.clone()).or_default();
            s.trials += 1.;
            s.reward += f64::from(success);
            s.lifetime = s.lifetime.saturating_add(1);
            s.accepted = s.accepted.saturating_add(u64::from(success));
            s.usage = Some(Usage::record(s.usage.as_ref(), e));
            if let Some((_, left)) = self.advice.get_mut(&trial.domain) {
                *left = left.saturating_sub(1);
            }
            changed = true;
        }
        changed
    }
    /// 为已恢复的实体重新授权。历史样本已包含在恢复的统计量内，不重复计入。
    pub fn resume(
        &self,
        world: &crate::World,
        id: Entity,
        domain: &str,
        guard: Guardrails,
    ) -> SysResult<MetaTrial> {
        let missing = || {
            crate::ecs_schedule::SystemError::new(
                "meta",
                "missing entity, strategy or idle boundary",
            )
        };
        let l = world.get::<Learning>(id).ok_or_else(missing)?;
        let a = world.get::<ReactAgent>(id).ok_or_else(missing)?;
        if self.select(domain).is_none()
            || (a.status().is_open() && a.status() != AgentStatus::Idle)
        {
            return Err(missing());
        }
        Ok(MetaTrial {
            router: self.identity.clone(),
            member: l.member.clone(),
            domain: domain.into(),
            strategy: String::new(),
            guard,
            entity: id,
            assignments: BTreeMap::new(),
            recorded: BTreeSet::new(),
        })
    }
}

/// 在图派发后、推理前切换策略。外部持久化只需保存 MetaRouter 统计量。
pub(crate) struct Routing {
    access: Access,
    trials: Vec<MetaTrial>,
    slots: BTreeMap<Entity, usize>,
    shards: [Vec<usize>; Shard::COUNT],
    cursors: [[crate::ecs_core::storage::Cursor; Shard::COUNT]; 2],
    tasks: BTreeMap<Entity, u64>,
    changed: Vec<usize>,
}
impl Routing {
    pub(crate) fn new(router: &MetaRouter, trials: Vec<MetaTrial>) -> SysResult<Self> {
        let mut ids = BTreeSet::new();
        if trials
            .iter()
            .any(|t| !Arc::ptr_eq(&router.identity, &t.router) || !ids.insert(t.entity))
        {
            return Err(crate::ecs_schedule::SystemError::new(
                "meta",
                "foreign or duplicate trial",
            ));
        }
        let mask = ids.into_iter().fold(0, |m, id| m | Shard::of(id).bit());
        let access = Shard::all().filter(|s| mask & s.bit() != 0).fold(
            Access::write_resource::<MetaRouter>(),
            |a, s| {
                a.and_write_shard::<ReactAgent>(s)
                    .and_read_shard::<Learning>(s)
            },
        );
        let mut shards: [Vec<usize>; Shard::COUNT] = Default::default();
        let slots = trials
            .iter()
            .enumerate()
            .map(|(i, t)| {
                shards[Shard::of(t.entity).index()].push(i);
                (t.entity, i)
            })
            .collect();
        Ok(Self {
            trials,
            shards,
            slots,
            cursors: Default::default(),
            access,
            tasks: Default::default(),
            changed: Vec::new(),
        })
    }
}
#[async_trait::async_trait]
impl System for Routing {
    fn name(&self) -> &str {
        "routing"
    }
    fn access(&self) -> Access {
        self.access.clone()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        ctx.world
            .with_existing(&self.access(), |w| {
                let invalid = || {
                    crate::ecs_schedule::SystemError::new(
                        "meta",
                        "routing requires matching authorization",
                    )
                };
                let active = w.resource::<MetaRouter>().ok_or_else(invalid)?;
                if self
                    .trials
                    .first()
                    .is_some_and(|t| !Arc::ptr_eq(&active.identity, &t.router))
                {
                    return Err(invalid());
                }
                // 以注册顺序处理去重后的变化。结构变化或日志溢出只重扫对应分片。
                let changed = &mut self.changed;
                changed.clear();
                for shard in Shard::all() {
                    let i = shard.index();
                    if self.shards[i].is_empty() {
                        continue;
                    }
                    let agents = w
                        .projected_shard::<ReactAgent>(shard)
                        .and_then(|s| s.updates(&mut self.cursors[0][i]));
                    let reviews = w
                        .projected_shard::<Learning>(shard)
                        .and_then(|s| s.updates(&mut self.cursors[1][i]));
                    if let (Some(a), Some(l)) = (agents, reviews) {
                        changed.extend(a.chain(l).filter_map(|id| self.slots.get(&id).copied()));
                    } else {
                        changed.extend(self.shards[i].iter().copied());
                    }
                }
                if changed.is_empty() {
                    return Ok(());
                }
                changed.sort_unstable();
                changed.dedup();
                let mut router =
                    std::mem::take(w.resource_mut::<MetaRouter>().ok_or_else(invalid)?);
                let result = (|| {
                    for &idx in changed.iter() {
                        let trial = &mut self.trials[idx];
                        let id = trial.entity;
                        let Some(l) = w.get::<Learning>(id) else {
                            continue;
                        };
                        if !Arc::ptr_eq(&l.member, &trial.member)
                            || !Arc::ptr_eq(&trial.router, &router.identity)
                        {
                            return Err(invalid());
                        }
                        router.observe_learning(trial, l);
                        let Some(a) = w.get::<ReactAgent>(id) else {
                            continue;
                        };
                        if !a.awaits_model()
                            || a.turns() != 0
                            || self.tasks.get(&id) == Some(&a.task_id())
                        {
                            continue;
                        }
                        let arm = router.select(&trial.domain).ok_or_else(invalid)?;
                        if trial.strategy != arm.id {
                            let next = l.started.checked_add(1).ok_or_else(invalid)?;
                            a.conversation()
                                .turns()
                                .last()
                                .filter(|t| t.speaker == crate::agent_memory::Speaker::User)
                                .ok_or_else(invalid)?;
                            let tools = arm
                                .tools
                                .iter()
                                .filter(|t| trial.guard.is_tool_allowed(t))
                                .cloned()
                                .collect();
                            let a = w.get_mut::<ReactAgent>(id).ok_or_else(invalid)?;
                            a.switch_strategy(
                                &arm.model,
                                &arm.planning,
                                trial.guard.clone().allowing(tools),
                            );
                            trial.strategy.clone_from(&arm.id);
                            trial.assignments.insert(next, arm.id.clone());
                        }
                        self.tasks
                            .insert(id, w.get::<ReactAgent>(id).unwrap().task_id());
                    }
                    Ok(())
                })();
                *w.resource_mut::<MetaRouter>().unwrap() = router;
                if result.is_err() {
                    self.cursors = Default::default();
                }
                result
            })
            .await
    }
}

#[tokio::test]
async fn transfers_only_scores_and_requires_local_authorization() {
    let arm = |id: &str| Strategy {
        id: id.into(),
        model: "local".into(),
        tools: vec!["echo".into(), "write".into()],
        planning: "verify".into(),
    };
    let mut m = MetaRouter::default();
    assert!(m.allow("math", arm("z")));
    let mut b = AgentRuntime::configure(
        crate::LlmService::from_provider(crate::MockProvider::echo("ok")),
        crate::ToolRegistry::new(),
    );
    let mut t = m
        .register(
            &mut b,
            "math",
            "worker",
            Guardrails::new().allow_tools(["echo"]),
            WorkerProfile::default(),
        )
        .unwrap();
    let mut rt = b.build().await.unwrap();
    assert!(
        !rt.app()
            .world()
            .get::<ReactAgent>(t.entity())
            .unwrap()
            .guardrails()
            .is_tool_allowed("write")
    );
    rt.submit(t.entity(), "q").unwrap();
    rt.run(5).await.unwrap();
    assert!(!m.observe(&mut t, &rt));
    let key = rt
        .app()
        .world()
        .get::<Learning>(t.entity())
        .unwrap()
        .experiences()[0]
        .key();
    assert!(rt.review(t.entity(), key, Feedback::Accepted));
    assert!(m.observe(&mut t, &rt));
    assert!(!m.observe(&mut t, &rt));
    m.submit_next(&mut t, &mut rt, "q2").unwrap();
    assert!(m.submit_next(&mut t, &mut rt, "busy").is_err());
    rt.run(5).await.unwrap();
    let key2 = rt
        .app()
        .world()
        .get::<Learning>(t.entity())
        .unwrap()
        .experiences()[1]
        .key();
    assert!(m.allow("math", arm("a")));
    m.submit_next(&mut t, &mut rt, "q3").unwrap();
    assert_eq!(t.strategy(), "a");
    rt.run(5).await.unwrap();
    assert!(rt.review(t.entity(), key2, Feedback::Accepted));
    assert!(m.observe(&mut t, &rt));
    assert_eq!(m.stats["math"]["z"].accepted, 2);
    assert!(!m.stats["math"].contains_key("a"));
    let mut m: MetaRouter = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(m.select("math").is_none());
    for id in ["a", "z"] {
        m.allow("code", arm(id));
    }
    assert_eq!(m.select("code").unwrap().id, "a");
    m.relate("math", "code");
    assert_eq!(m.select("code").unwrap().id, "z");
}

#[tokio::test]
async fn ordinary_submit_switches_and_restores_reviewed_scores() {
    let model = crate::MockProvider::echo("ok");
    let service = || crate::LlmService::from_provider(model.clone());
    let arm = |id: &str| Strategy {
        id: id.into(),
        model: "local".into(),
        tools: vec![],
        planning: id.into(),
    };
    let mut router = MetaRouter::default();
    router.allow("qa", arm("a"));
    router.allow("qa", arm("b"));
    let mut builder = AgentRuntime::configure(service(), crate::ToolRegistry::new());
    let t = router
        .register(
            &mut builder,
            "qa",
            "worker",
            Guardrails::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let id = t.entity();
    let mut rt = builder
        .routing(router, vec![t])
        .unwrap()
        .build()
        .await
        .unwrap();
    rt.submit(id, "first").unwrap();
    rt.run(3).await.unwrap();
    let key = rt.app().world().get::<Learning>(id).unwrap().experiences()[0].key();
    assert!(rt.review(id, key, Feedback::Rejected));
    rt.submit(id, "second").unwrap();
    let agent = rt.app_mut().world_mut().get_mut::<ReactAgent>(id).unwrap();
    agent.observe("constraint 1");
    agent.observe("constraint 2");
    rt.run(3).await.unwrap();
    let w = rt.app().world();
    let a = w.get::<ReactAgent>(id).unwrap();
    assert_eq!(a.conversation().task_question(), Some("second"));
    let request = model.last_request().unwrap();
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|m| m.role == crate::agent_llm::Role::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["second", "constraint 1", "constraint 2"]
    );
    assert!(
        a.conversation()
            .turns()
            .iter()
            .all(|t| t.content != "first")
    );
    assert!(
        a.conversation()
            .turns()
            .iter()
            .any(|t| t.content == "second")
    );
    let bytes = serde_json::to_vec(w.resource::<MetaRouter>().unwrap()).unwrap();
    let mut restored: MetaRouter = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored.stats["qa"]["a"].lifetime, 1);
    assert!(restored.resume(w, id, "qa", Guardrails::new()).is_err());
    restored.allow("qa", arm("b"));
    let mut trial = restored.resume(w, id, "qa", Guardrails::new()).unwrap();
    assert!(!restored.observe(&mut trial, &rt));
}

#[tokio::test]
async fn graph_uses_local_advice_before_inference_and_expires_it_after_eight_reviews() {
    let mut router = MetaRouter::default();
    for name in ["a", "b"] {
        router.allow(
            "qa",
            Strategy {
                id: name.into(),
                model: "local".into(),
                tools: vec![],
                planning: name.into(),
            },
        );
    }
    let mut builder = AgentRuntime::configure(
        crate::LlmService::from_provider(crate::MockProvider::echo("ok")),
        crate::ToolRegistry::new(),
    );
    let trial = router
        .register(
            &mut builder,
            "qa",
            "worker",
            Guardrails::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let id = trial.entity();
    assert_eq!(trial.strategy(), "a");
    assert!(!router.advise("qa", "foreign"));
    assert!(router.advise("qa", "b"));
    assert_eq!(router.observations("qa"), 0);
    let mut graph = crate::TaskGraph::new(1);
    graph
        .add(crate::GraphTask::new("step", "worker", "graph-input"))
        .unwrap();
    let mut rt = builder
        .routing(router, vec![trial])
        .unwrap()
        .task_graph(graph)
        .build()
        .await
        .unwrap();
    rt.run(5).await.unwrap();
    let w = rt.app().world();
    let a = w.get::<ReactAgent>(id).unwrap();
    assert_eq!(a.system_text(), "b");
    assert!(
        a.conversation()
            .turns()
            .iter()
            .any(|t| t.content.contains("graph-input"))
    );
    assert!(matches!(
        w.resource::<crate::TaskGraph>().unwrap().state("step"),
        Some(crate::TaskState::Finished(_))
    ));
    for i in 0..8 {
        if i > 0 {
            rt.submit(id, "normal").unwrap();
            rt.run(4).await.unwrap();
        }
        let key = rt
            .app()
            .world()
            .get::<Learning>(id)
            .unwrap()
            .experiences()
            .back()
            .unwrap()
            .key();
        assert!(rt.review(id, key, Feedback::Accepted));
        rt.run(1).await.unwrap();
        let router = rt.app().world().resource::<MetaRouter>().unwrap();
        assert_eq!(router.observations("qa"), i + 1);
        assert_eq!(router.advice["qa"].1 as u64, 7 - i);
    }
}

#[cfg(feature = "persist")]
#[tokio::test]
async fn checkpoint_restores_scores_and_release_ids_without_granting_permissions() {
    let mut router = MetaRouter::default();
    router.stats.entry("qa".into()).or_default().insert(
        "a".into(),
        Stats {
            lifetime: 2,
            accepted: 1,
            ..Default::default()
        },
    );
    router.allow(
        "qa",
        Strategy {
            id: "a".into(),
            model: "m".into(),
            planning: String::new(),
            tools: vec![],
        },
    );
    let mut world = crate::World::new();
    world.insert_resource(router);
    let mut refs = super::EvolutionManifest::default();
    refs.bind_model("qa", "v2").unwrap();
    world.insert_resource(refs);
    let cp = crate::RuntimeCheckpoint::open(":memory:", "qa").unwrap();
    cp.save(&world).await.unwrap();
    let mut restored = crate::World::new();
    cp.restore(&mut restored).await.unwrap();
    let r = restored.resource::<MetaRouter>().unwrap();
    assert_eq!(r.observations("qa"), 2);
    assert!(r.select("qa").is_none());
    assert_eq!(
        restored
            .resource::<super::EvolutionManifest>()
            .unwrap()
            .model("qa"),
        Some("v2")
    );
}

#[test]
fn routing_accounts_for_tokens_latency_difficulty_and_missing_prices() {
    let mut router = MetaRouter::default();
    for (id, hits) in [("a", 7), ("b", 10), ("unpriced", 10)] {
        assert!(router.allow(
            "qa",
            Strategy {
                id: id.into(),
                model: id.into(),
                tools: vec![],
                planning: String::new(),
            }
        ));
        router.stats.entry("qa".into()).or_default().insert(
            id.into(),
            Stats {
                trials: 10.,
                reward: hits as f64,
                lifetime: 10,
                accepted: hits,
                usage: Some(Usage {
                    seconds: if id == "b" { 2. } else { 1. },
                    input: 1000.,
                    output: 0.,
                }),
            },
        );
    }
    let price = |input| ModelPrice {
        input,
        output: 0.,
        estimate: 0.,
        latency: Duration::ZERO,
    };
    assert!(router.set_costs(
        "qa",
        RoutingCosts {
            prices: BTreeMap::from([("a".into(), price(0.)), ("b".into(), price(200.))]),
            cost_scale: 1.,
            latency_scale: Duration::from_secs(10),
            difficulty: 1,
        }
    ));
    assert_eq!(router.select("qa").unwrap().id, "a");
    assert!(router.set_difficulty("qa", 5));
    assert!(!router.set_difficulty("qa", 0));
    assert_eq!(router.select("qa").unwrap().id, "b");
    let restored: MetaRouter =
        serde_json::from_slice(&serde_json::to_vec(&router).unwrap()).unwrap();
    assert!(restored.costs.is_empty());
    assert!(restored.select("qa").is_none());
    assert_eq!(
        restored.stats["qa"]["b"].usage.as_ref().unwrap().input,
        1000.
    );
}
