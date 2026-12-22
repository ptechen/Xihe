//! 按证书限定的单向技能分发。不跨节点传递工具参数和原始经验。
use super::*;
use crate::{Access, Entity, Learning, System, SystemContext, TeamExchange, ToolRegistry};

/// 在 TeamSystem 之后发布一个任务族的已验证策略或撤回。每个任务族只配置一个发布者。
pub struct SkillPublisher {
    coordinator: Coordinator,
    family: String,
    previous: Option<Option<crate::Skill>>,
    next: Option<u64>,
}
impl SkillPublisher {
    /// 单发布者模式，在协调器事务内递增持久化序号，进程重启不必重新配置序号。
    pub fn resumable(coordinator: Coordinator, family: impl Into<String>) -> Self {
        Self {
            coordinator,
            family: family.into(),
            previous: None,
            next: None,
        }
    }
    /// 起始序号应大于该任务族过去使用的发布序号。
    pub fn new(coordinator: Coordinator, family: impl Into<String>, first_revision: u64) -> Self {
        Self {
            coordinator,
            family: family.into(),
            previous: None,
            next: Some(first_revision),
        }
    }
}
#[async_trait::async_trait]
impl System for SkillPublisher {
    fn name(&self) -> &str {
        "skill_publisher"
    }
    fn access(&self) -> Access {
        Access::read_resource::<TeamExchange>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        let Some((skill, library)) = ctx
            .world
            .with_resource::<TeamExchange, _>(|team| {
                let l = team?.library();
                let current = l
                    .report(&self.family)
                    .filter(|r| r.verified)
                    .and_then(|_| l.find(&self.family))
                    .cloned();
                (self.previous.as_ref() != Some(&current)).then(|| (current, l.clone()))
            })
            .await
        else {
            return Ok(());
        };
        if let Some(n) = self.next {
            self.coordinator
                .sync_skill_at(&self.family, &library, n)
                .await?;
            self.next = Some(
                n.checked_add(1)
                    .ok_or_else(|| error("skill version exhausted"))?,
            );
        } else {
            self.coordinator
                .publish_skill(&self.family, &library, None, true)
                .await?;
        }
        self.previous = Some(skill);
        Ok(())
    }
}

/// 在本地学习与评测系统之前按间隔拉取候选，网络故障保留旧状态。
pub struct SkillSubscriber {
    worker: RemoteWorker,
    entity: Entity,
    interval: Duration,
    due: tokio::time::Instant,
}
impl SkillSubscriber {
    /// 仅当实体的策略明确要求独立评测时接收远程技能。
    pub fn new(worker: RemoteWorker, entity: Entity, interval: Duration) -> Self {
        Self {
            worker,
            entity,
            interval,
            due: tokio::time::Instant::now(),
        }
    }
}
#[async_trait::async_trait]
impl System for SkillSubscriber {
    fn name(&self) -> &str {
        "skill_subscriber"
    }
    fn access(&self) -> Access {
        Access::write_shard::<Learning>(crate::Shard::of(self.entity))
            .and_read_resource::<ToolRegistry>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        if tokio::time::Instant::now() < self.due {
            return Ok(());
        }
        self.due = tokio::time::Instant::now() + self.interval;
        let skill = tokio::select! {
            _=ctx.stop_token().wait()=>return Ok(()),
            r=self.worker.suggested_skill()=>match r{Ok(s)=>s,Err(e)=>{tracing::warn!(%e,"skill subscription delayed");return Ok(())}}
        };
        ctx.world
            .with_existing(&self.access(), |w| {
                if let Some(registry) = w.resource::<ToolRegistry>().cloned()
                    && let Some(l) = w
                        .get_mut::<Learning>(self.entity)
                        .filter(|l| l.requires_benchmark())
                {
                    l.receive_suggestion(skill, &registry);
                }
            })
            .await;
        Ok(())
    }
}

/// 绑定单个团队和主题的知识桥。证书能力和协调器允许的主题构成第二层限制。
pub struct KnowledgeBridge {
    worker: RemoteWorker,
    team: String,
    key: String,
    topic: String,
    quorum: u32,
}
impl KnowledgeBridge {
    /// 主题名由团队和键的 JSON 数组生成，需在协调器端显式允许。
    pub fn new(worker: RemoteWorker, team: &str, key: &str, quorum: u32) -> SysResult<Self> {
        let topic = serde_json::json!([team, key]).to_string();
        if quorum < 2 || !valid_key(team) || !valid_key(key) || !valid_key(&topic) {
            return Err(error("invalid team or topic"));
        }
        Ok(Self {
            worker,
            team: team.into(),
            key: key.into(),
            topic,
            quorum,
        })
    }
    /// 取协调器需允许的主题标识。
    pub fn topic(&self) -> &str {
        &self.topic
    }
    /// 仅发布本地至少有两个独立验收样本的短结论。宿主最后检查是否适合披露。
    pub async fn publish(
        &self,
        l: &Learning,
        revision: i64,
        allow: impl FnOnce(&str) -> bool,
    ) -> SysResult<bool> {
        let Some(r) = l.recall(&self.key, usize::MAX).into_iter().find(|r| {
            r.key == self.key
                && r.scope == crate::agent_learning::Scope::Team(self.team.clone())
                && r.support >= 2
        }) else {
            return Ok(false);
        };
        if !valid_key(&r.value) || !allow(&r.value) {
            return Ok(false);
        }
        self.worker.vote(&self.topic, &r.value, revision).await
    }
    /// 读取多数意见。无共识时弃权，不能替代本地验收。
    pub async fn proposal(&self) -> SysResult<Option<String>> {
        self.worker.consensus(&self.topic, self.quorum).await
    }
    /// 仅在本地重新核验并绑定到已通过验收的任务后入库。每个本地任务至多贡献一票。
    pub async fn adopt(
        &self,
        l: &mut Learning,
        proof: crate::ExperienceId,
        verify: impl FnOnce(&str) -> bool,
    ) -> SysResult<bool> {
        let Some(value) = self.proposal().await? else {
            return Ok(false);
        };
        if !verify(&value) {
            return Ok(false);
        }
        Ok(l.learn_fact(
            proof,
            crate::agent_learning::Claim {
                scope: crate::agent_learning::Scope::Team(self.team.clone()),
                key: self.key.clone(),
                value,
                source: self.topic.clone(),
                importance: 1,
            },
        ))
    }
}

/// 同能力成员的有限轮协商。每次协商须使用新的会话名，服务端预先允许每一轮的主题。
#[derive(Clone)]
pub struct Negotiation {
    topics: Vec<String>,
    quorum: u32,
    window: Duration,
}
impl Negotiation {
    /// 每个证书每轮只能投一票。过半且达到法定票数才能得到建议。
    pub fn new(session: &str, rounds: u8, quorum: u32, window: Duration) -> SysResult<Self> {
        if !valid_key(session)
            || rounds == 0
            || quorum < 2
            || window.as_millis() == 0
            || window > Duration::from_secs(86400)
        {
            return Err(error("invalid negotiation policy"));
        }
        let topics: Vec<_> = (1..=rounds)
            .map(|r| serde_json::json!(["round", session, r]).to_string())
            .collect();
        if topics.iter().any(|s| !valid_key(s)) {
            return Err(error("invalid round topic"));
        }
        Ok(Self {
            topics,
            quorum,
            window,
        })
    }
    /// 供协调器加入允许清单。
    pub fn topics(&self) -> &[String] {
        &self.topics
    }

    /// 每轮由宿主根据上一轮的建议重新决定是否披露一个值。平票时上一轮建议为空。
    /// 只返回末轮通过本地验收的建议，不直接修改知识库。
    pub async fn run(
        &self,
        worker: &RemoteWorker,
        mut propose: impl FnMut(usize, Option<&str>) -> Option<String>,
        verify: impl FnOnce(&str) -> bool,
    ) -> SysResult<Option<String>> {
        let mut last: Option<String> = None;
        for (i, topic) in self.topics.iter().enumerate() {
            let value = propose(i + 1, last.as_deref());
            let mut remaining = worker.round(topic, self.window, value).await?;
            while !remaining.is_zero() {
                tokio::time::sleep(remaining).await;
                remaining = worker.round(topic, self.window, None).await?;
            }
            last = worker.consensus(topic, self.quorum).await?;
        }
        Ok(last.filter(|value| verify(value)))
    }
}

/// 本地样本达到阈值后，后台发起一次多轮策略协商。每轮协商用不同会话名。
pub struct StrategyCouncil {
    worker: RemoteWorker,
    domain: String,
    session: Negotiation,
    minimum: u64,
    allow: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pending: Option<tokio::task::JoinHandle<SysResult<Option<String>>>>,
    finished: bool,
    future_sessions: std::collections::VecDeque<(u64, Negotiation)>,
    launched_at: u64,
    failures_at: u64,
    required_failures: u64,
    failure_floor: u64,
    authorization: Option<std::sync::Arc<()>>,
}
impl StrategyCouncil {
    /// 用宿主检查器同时限制可发布、可采用的策略标识。不会发送问题、参数或答案。
    pub fn new(
        worker: RemoteWorker,
        domain: &str,
        session: Negotiation,
        minimum: u64,
        allow: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            worker,
            session,
            domain: domain.into(),
            minimum,
            allow: std::sync::Arc::new(allow),
            pending: None,
            finished: false,
            future_sessions: Default::default(),
            launched_at: 0,
            failures_at: 0,
            required_failures: 0,
            failure_floor: 0,
            authorization: None,
        }
    }
    /// 达到新增失败门槛才主动发起协商。调用 then 预授权的后续会话也遵守该门槛。
    pub fn on_failures(mut self, failures: std::num::NonZeroU64) -> Self {
        self.required_failures = failures.get();
        self
    }

    fn key(&self) -> String {
        serde_json::json!([
            self.domain,
            self.session.topics,
            self.session.quorum,
            self.session.window.as_millis()
        ])
        .to_string()
    }

    fn advance(&mut self, observations: u64, failures: u64) {
        self.finished = true;
        if let Some((reviews, session)) = self.future_sessions.pop_front()
            && let Some(minimum) = observations.checked_add(reviews)
        {
            self.minimum = minimum;
            self.failure_floor = failures;
            self.session = session;
            self.finished = false;
        }
    }
    /// 在新增指定数量的本地样本后再次协商。每个会话使用独立主题，宿主决定预算。
    pub fn then(mut self, reviews: std::num::NonZeroU64, session: Negotiation) -> SysResult<Self> {
        if self.pending.is_some()
            || self.finished
            || self.session.topics[0] == session.topics[0]
            || self
                .future_sessions
                .iter()
                .any(|(_, s)| s.topics[0] == session.topics[0])
        {
            return Err(error("duplicate or already started session"));
        }
        self.future_sessions.push_back((reviews.get(), session));
        Ok(self)
    }
}
impl Drop for StrategyCouncil {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            task.abort()
        }
    }
}
#[async_trait::async_trait]
impl System for StrategyCouncil {
    fn name(&self) -> &str {
        "strategy_council"
    }
    fn access(&self) -> Access {
        Access::write_resource::<crate::agent_learning::MetaRouter>()
    }
    fn period(&self) -> Option<crate::ecs_schedule::Period> {
        Some(crate::ecs_schedule::Period::Time(Duration::from_millis(
            100,
        )))
    }
    fn wake_when_idle(&self) -> bool {
        self.pending.is_some()
    }
    fn run_on_event(&self) -> bool {
        // 最后一条反馈可能早于下次轮询。只有已启动的协商需要限频等待。
        !self.finished && self.pending.is_none()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        use crate::agent_learning::MetaRouter;
        if self.finished {
            return Ok(());
        }
        if let Some(task) = self.pending.as_ref() {
            if !task.is_finished() {
                return Ok(());
            }
            let authorization = self.authorization.take().unwrap();
            let proposal = self.pending.take().unwrap().await.map_err(error)??;
            let proposal = proposal.filter(|id| (self.allow)(id));
            let key = self.key();
            ctx.world
                .with_existing(&self.access(), |w| {
                    if let Some(router) = w.resource_mut::<MetaRouter>()
                        && std::sync::Arc::ptr_eq(&authorization, &router.authorization())
                        && !router.councils.contains_key(&key)
                    {
                        router
                            .councils
                            .insert(key, (self.launched_at, self.failures_at));
                        if let Some(proposal) = proposal {
                            router.advise(&self.domain, &proposal);
                        }
                    }
                })
                .await;
            self.advance(self.launched_at, self.failures_at);
            if self.finished {
                return Ok(());
            }
        }
        // 恢复时跳过已完成轮次。进行中的轮次沿用协调器保存的截止时间和唯一票。
        while let Some((observations, failures)) = ctx
            .world
            .with_resource::<MetaRouter, _>(|r| r?.councils.get(&self.key()).copied())
            .await
        {
            self.advance(observations, failures);
            if self.finished {
                return Ok(());
            }
        }
        let candidate = ctx
            .world
            .with_resource::<MetaRouter, _>(|r| {
                let r = r?;
                if r.observations(&self.domain) < self.minimum
                    || r.failures(&self.domain).saturating_sub(self.failure_floor)
                        < self.required_failures
                {
                    return None;
                }
                Some((
                    r.select(&self.domain)?.id.clone(),
                    r.observations(&self.domain),
                    r.authorization(),
                    r.failures(&self.domain),
                ))
            })
            .await;
        if let Some((candidate, observed, authorization, failures)) = candidate
            && (self.allow)(&candidate)
        {
            self.launched_at = observed;
            self.failures_at = failures;
            self.authorization = Some(authorization);
            let (worker, session, allow) = (
                self.worker.clone(),
                self.session.clone(),
                self.allow.clone(),
            );
            self.pending = Some(tokio::spawn(async move {
                session
                    .run(
                        &worker,
                        |_, previous| {
                            Some(
                                previous
                                    .filter(|s| allow(s))
                                    .unwrap_or(&candidate)
                                    .to_owned(),
                            )
                        },
                        |s| allow(s),
                    )
                    .await
            }));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        App, SystemSpec, World, WorldHandle,
        agent_learning::{MetaRouter, Strategy},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn reviewed_router() -> MetaRouter {
        let mut router: MetaRouter = serde_json::from_value(serde_json::json!({
            "stats":{"qa":{"a":{"trials":1.0,"reward":1.0,"lifetime":1,"accepted":1}}}
        }))
        .unwrap();
        router.allow(
            "qa",
            Strategy {
                id: "a".into(),
                model: "local".into(),
                planning: String::new(),
                tools: vec![],
            },
        );
        router
    }

    fn council(attempts: Arc<AtomicUsize>) -> StrategyCouncil {
        let pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = pair.cert.der().to_vec();
        let key = Identity::new(cert.clone(), pair.signing_key.serialize_der());
        let worker = RemoteWorker::new(
            "127.0.0.1:1".parse().unwrap(),
            "localhost".into(),
            cert,
            key,
        )
        .unwrap();
        let session = Negotiation::new("first", 1, 2, Duration::from_secs(1)).unwrap();
        StrategyCouncil::new(worker, "qa", session, 1, move |_| {
            attempts.fetch_add(1, Ordering::Relaxed);
            false
        })
    }

    #[tokio::test(start_paused = true)]
    async fn final_feedback_event_is_checked_even_inside_the_poll_interval() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let mut app = App::new();
        app.add_system(SystemSpec::new("council", council(attempts.clone())));
        app.commands().enqueue(|w| {
            w.insert_resource(MetaRouter::default());
        });
        app.run_events(1).await.unwrap();
        app.commands().enqueue(|w| {
            w.insert_resource(reviewed_router());
        });
        app.run_events(1).await.unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        // 没有发起协商时，事件驱动器应继续休眠。
        assert!(
            tokio::time::timeout(Duration::from_secs(1), app.run_events(1))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn followup_checks_reviews_received_while_the_first_session_was_pending() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let next = Negotiation::new("next", 1, 2, Duration::from_secs(1)).unwrap();
        let mut system = council(attempts.clone())
            .then(1.try_into().unwrap(), next)
            .unwrap();
        let router = reviewed_router();
        system.authorization = Some(router.authorization());
        system.pending = Some(tokio::spawn(async { Ok(None) }));
        while !system.pending.as_ref().unwrap().is_finished() {
            tokio::task::yield_now().await;
        }
        let mut world = World::new();
        world.insert_resource(router);
        system
            .run(SystemContext::new(WorldHandle::new(world)))
            .await
            .unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert!(!system.wake_when_idle());
    }
}
