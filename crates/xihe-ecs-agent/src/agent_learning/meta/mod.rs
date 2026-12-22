//! 元策略只迁移打分。模型、工具和规划提示均由目标域重新授权。
use super::*;
use crate::{AgentRuntime, Guardrails, RuntimeBuilder, WorkerProfile};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod cost;
mod routing;
#[cfg(test)]
mod tests;
use cost::Usage;
pub use cost::{ModelPrice, RoutingCosts};
pub(crate) use routing::Routing;

trait AuthorizeStrategy {
    fn permissions(&self, guard: &Guardrails) -> Guardrails;
}

impl AuthorizeStrategy for Strategy {
    fn permissions(&self, guard: &Guardrails) -> Guardrails {
        guard.clone().allowing(
            self.tools
                .iter()
                .filter(|name| guard.is_tool_allowed(name))
                .cloned()
                .collect(),
        )
    }
}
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
    fn assign(&mut self, agent: &mut ReactAgent, arm: &Strategy, next: u64) {
        if arm.id == self.strategy {
            return;
        }
        agent.switch_strategy(&arm.model, &arm.planning, arm.permissions(&self.guard));
        self.strategy.clone_from(&arm.id);
        self.assignments.insert(next, arm.id.clone());
    }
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
        let agent = ReactAgent::new(name, &arm.planning)
            .with_model(arm.model.clone())
            .with_guardrails(arm.permissions(&guard));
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
        trial.assign(agent, arm, next);
        agent.push_question(question);
        rt.request_frame();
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
