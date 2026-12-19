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
