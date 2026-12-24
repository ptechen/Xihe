//! 独立模型客户端之间的成本、延迟与质量路由。只保存分桶统计。
use super::{
    Result, Review, complete, database, generate, legacy_json,
    strategy::{Outcome, PromptPolicy, StrategySearch},
};
use crate::{ChatClient, agent_learning::ModelPrice, agent_llm::TokenUsage};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Instant};

/// 一个获准访问的推理端点。不同端点必须使用不同身份。
pub struct ModelRoute {
    /// 宿主指定的唯一名称。
    pub name: String,
    /// 不含密钥的端点、模型和预算标识。配置改变时必须更新。
    pub identity: Value,
    /// 每条路由独占的客户端。
    pub client: ChatClient,
    /// 同一货币下的估价和初始延迟。
    pub price: ModelPrice,
    /// 两次虚拟试验提供的成功率先验。
    pub quality: f64,
    /// 实际任务可使用的独立提示策略。练习不使用策略。
    pub strategy: Option<StrategySearch>,
}

/// 路由参数。各模型的成本采用同一货币。
pub struct RoutingPolicy {
    /// 成本尺度。
    pub cost_scale: f64,
    /// 延迟尺度（秒）。
    pub seconds_scale: f64,
    /// UCB 探索强度。
    pub exploration: f64,
}

/// 按难度单独统计一次候选。
#[derive(Debug)]
pub struct Score {
    /// 配置名。
    pub name: String,
    /// 已计分次数。
    pub attempts: u64,
    /// 带先验的成功率。
    pub success: f64,
    /// 估计耗时。
    pub seconds: f64,
    /// 优先使用计量费用，其次使用估价。
    pub cost: f64,
    /// 本次选择使用的分数。
    pub score: f64,
}

/// 单次模型调用结果。
#[derive(Debug)]
pub struct Answer {
    /// 实际选择的路由。
    pub route: String,
    /// 模型原回答。
    pub text: String,
    /// 验收器弃权时为 None。
    pub accepted: Option<bool>,
    /// 不包含验收或优化耗时。
    pub seconds: f64,
    /// 本次计量费用，缺少用量时为估价。
    pub cost: f64,
    /// 验收后自动试验的结果。不会计入线上推理的延迟。
    pub experiments: Vec<Outcome>,
}

/// 一个任务域共享一个 SQLite 连接，客户端和问题不写入路由表。
pub struct ModelRouter {
    db: Connection,
    policy: RoutingPolicy,
    routes: Vec<(Vec<u8>, ModelRoute)>,
}

/// 宿主可以只查询选择依据，不发出推理请求。
pub trait RankModels {
    /// 按配置顺序列出满足费用上限的候选。
    fn scores(&self, difficulty: u8, max_cost: Option<f64>) -> Result<Vec<Score>>;
}

impl ModelRoute {
    fn measured(&self, usage: &TokenUsage) -> Option<f64> {
        let p = &self.price;
        if (usage.prompt_tokens == 0 && usage.completion_tokens == 0)
            || (p.input == 0. && p.output == 0.)
        {
            return None;
        }
        Some(
            (usage.prompt_tokens as f64 * p.input + usage.completion_tokens as f64 * p.output)
                / 1_000_000.,
        )
    }
}

impl ModelRouter {
    /// 读取或创建现有格式的 routing.db。
    pub fn open(
        root: impl AsRef<Path>,
        domain: &str,
        routes: Vec<ModelRoute>,
        policy: RoutingPolicy,
    ) -> Result<Self> {
        if domain.trim().is_empty()
            || routes.is_empty()
            || !(0.0..=1.).contains(&policy.exploration)
            || [policy.cost_scale, policy.seconds_scale]
                .iter()
                .any(|v| !v.is_finite() || *v <= 0.)
        {
            return Err("invalid routing policy".into());
        }
        for (i, route) in routes.iter().enumerate() {
            let p = &route.price;
            if route.name.trim().is_empty()
                || route.identity.is_null()
                || routes[..i].iter().any(|r| {
                    r.name == route.name
                        || std::sync::Arc::ptr_eq(r.client.provider(), route.client.provider())
                })
                || !(0.0..=1.).contains(&route.quality)
                || [p.input, p.output, p.estimate]
                    .iter()
                    .any(|x| !x.is_finite() || *x < 0.)
            {
                return Err("invalid or duplicate route".into());
            }
        }
        let routes = routes
            .into_iter()
            .map(|route| {
                let key = legacy_json(&json!([domain, route.name, route.identity]), true);
                (Sha256::digest(key).to_vec(), route)
            })
            .collect();
        let db = database(root.as_ref(), "routing.db")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS scores(
            route BLOB, difficulty INTEGER, attempts INTEGER, hits INTEGER,
            seconds REAL, cost REAL, PRIMARY KEY(route,difficulty))",
        )?;
        Ok(Self { db, routes, policy })
    }

    fn record(
        &self,
        key: &[u8],
        difficulty: u8,
        accepted: bool,
        seconds: f64,
        cost: Option<f64>,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO scores VALUES(?,?,1,?,?,?)
            ON CONFLICT(route,difficulty) DO UPDATE SET attempts=attempts+1,hits=hits+excluded.hits,
            seconds=0.8*seconds+0.2*excluded.seconds,
            cost=CASE WHEN excluded.cost IS NULL THEN cost WHEN cost IS NULL THEN excluded.cost
            ELSE 0.8*cost+0.2*excluded.cost END",
            params![key, difficulty, accepted, seconds, cost],
        )?;
        Ok(())
    }

    /// 仅向胜出的模型发送一次请求。练习和弃权不评分，推理异常不跨模型重放。
    pub async fn solve(
        &self,
        question: &str,
        difficulty: u8,
        max_cost: Option<f64>,
        practice: bool,
        review: &impl Review,
    ) -> Result<Answer> {
        if question.trim().is_empty() {
            return Err("empty question".into());
        }
        let best = self
            .scores(difficulty, max_cost)?
            .into_iter()
            .reduce(|a, b| if b.score > a.score { b } else { a })
            .ok_or("no route within cost ceiling")?;
        let (key, route) = self
            .routes
            .iter()
            .find(|(_, r)| r.name == best.name)
            .ok_or("unknown route")?;
        let strategy = route.strategy.as_ref().filter(|_| !practice);
        let applied = strategy.map(|s| s.apply(question)).transpose()?;
        let prompt = applied.as_ref().map_or(question, |a| &a.prompt);
        let start = Instant::now();
        let response = generate(&route.client, prompt).await;
        let seconds = start.elapsed().as_secs_f64();
        let cost = response
            .as_ref()
            .ok()
            .and_then(|r| route.measured(&r.usage));
        if !response.as_ref().is_ok_and(complete) {
            if !practice {
                self.record(key, difficulty, false, seconds, cost)?;
            }
            response?;
            return Err("incomplete model answer".into());
        }
        let text = response?.content;
        let accepted = review.verify(question, &text);
        let mut experiments = Vec::new();
        if let Some(pass) = accepted.filter(|_| !practice) {
            self.record(key, difficulty, pass, seconds, cost)?;
            if let (Some(search), Some(applied)) = (strategy, applied) {
                experiments = search.review(applied, pass).await?;
            }
        }
        Ok(Answer {
            route: best.name,
            text,
            accepted,
            seconds,
            cost: cost.unwrap_or(route.price.estimate),
            experiments,
        })
    }

    /// 获得选中路由的策略，供宿主在失败后使用独立评测集优化。
    pub fn strategy(&self, name: &str) -> Option<&StrategySearch> {
        self.routes
            .iter()
            .find(|(_, r)| r.name == name)?
            .1
            .strategy
            .as_ref()
    }
}

impl RankModels for ModelRouter {
    fn scores(&self, difficulty: u8, max_cost: Option<f64>) -> Result<Vec<Score>> {
        if !(1..=5).contains(&difficulty) || max_cost.is_some_and(|c| !c.is_finite() || c < 0.) {
            return Err("invalid difficulty or cost ceiling".into());
        }
        let mut rows = Vec::new();
        let mut lookup = self.db.prepare_cached(
            "SELECT attempts,hits,seconds,cost FROM scores WHERE route=? AND difficulty=?",
        )?;
        for (key, route) in &self.routes {
            let (attempts, hits, seconds, cost): (u64, u64, f64, Option<f64>) = lookup
                .query_row(params![key, difficulty], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?
                .unwrap_or((0, 0, route.price.latency.as_secs_f64(), None));
            let cost = cost.unwrap_or(route.price.estimate);
            if max_cost.is_some_and(|max| cost > max) {
                continue;
            }
            let success = (hits as f64 + 2. * route.quality) / (attempts as f64 + 2.);
            rows.push(Score {
                name: route.name.clone(),
                attempts,
                success,
                seconds,
                cost,
                score: 0.,
            });
        }
        let total = rows.iter().map(|s| s.attempts as f64).sum::<f64>();
        let policy = &self.policy;
        for item in &mut rows {
            let bonus = policy.exploration * (total.ln_1p() / (item.attempts as f64 + 1.)).sqrt();
            let penalty = item.seconds / policy.seconds_scale + item.cost / policy.cost_scale;
            item.score = item.success + bonus - penalty / f64::from(difficulty);
        }
        Ok(rows)
    }
}
