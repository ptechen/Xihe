//! 每个模型只有一个等待许可的 future。仅许可已就绪的步骤才占用活动名额，
//! 所以一个已满的模型不会挤掉其他模型或已经得到审批的工具。
use super::*;
use crate::agent::pool::ModelPermit;
use futures::future::BoxFuture;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet, VecDeque};
use tokio::time::Instant as Deadline;

// None 表示恢复工具或在本地处理配置、预算错误，不需要模型许可。
type Lane = Option<String>;
type Admission = (Lane, Option<ModelPermit>);

#[derive(Default)]
struct Ready {
    lanes: HashMap<Lane, VecDeque<(TaskKey, usize)>>,
    admissions: FuturesUnordered<BoxFuture<'static, Admission>>,
    queued: HashSet<TaskKey>,
    deadlines: BinaryHeap<Reverse<(Deadline, TaskKey, Duration)>>,
}

impl Ready {
    fn push(&mut self, pool: &ExecutionPool, lane: Lane, task: TaskKey, left: usize) {
        self.queued.insert(task);
        let queue = self.lanes.entry(lane.clone()).or_default();
        queue.push_back((task, left));
        if queue.len() == 1 {
            self.request(pool, lane);
        }
    }

    fn request(&self, pool: &ExecutionPool, lane: Lane) {
        let pool = pool.clone();
        self.admissions.push(Box::pin(async move {
            let permit = match &lane {
                Some(id) => Some(pool.model(id).await),
                None => None,
            };
            (lane, permit)
        }));
    }

    fn pop(&mut self, pool: &ExecutionPool, lane: Lane) -> Option<(TaskKey, usize)> {
        let queue = self.lanes.get_mut(&lane).expect("a waiting lane");
        // 已在排队时超时的实体延迟到出队时再从 FIFO 中移除。
        let next = std::iter::from_fn(|| queue.pop_front()).find(|(e, _)| self.queued.remove(e));
        if !queue.is_empty() {
            self.request(pool, lane);
        }
        next
    }

    fn collect(world: &crate::World, steps: usize, pool: &ExecutionPool) -> Self {
        let mut ready = Self::default();
        for (entity, agent) in world.query::<(Entity, &ReactAgent)>() {
            if !agent.awaits_model() && !agent.has_decision() {
                continue;
            }
            let task = TaskKey {
                entity,
                id: agent.task_id,
            };
            if let Some(limit) = agent.guardrails.time_limit()
                && let Some(at) = Deadline::now().checked_add(limit.saturating_sub(agent.elapsed()))
            {
                ready.deadlines.push(Reverse((at, task, limit)));
            }
            ready.push(pool, agent.lane(world, pool), task, steps);
        }
        ready
    }
}

impl ReactAgent {
    pub(super) fn lane(&self, world: &crate::World, pool: &ExecutionPool) -> Lane {
        if self.effect_pending
            || !self.awaits_model()
            || self.guardrails.check(&self.spend, self.elapsed()).is_err()
        {
            return None;
        }
        let service = self.resolve_service(world, pool)?;
        Some(
            self.model
                .clone()
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| service.model()),
        )
    }
}

enum Dispatch {
    Step {
        left: usize,
        permit: Option<ModelPermit>,
    },
    Expired(Duration),
}

impl React {
    // 借用组件分片的请求必须和其他步骤一起被轮询。若调度循环直接等写权限，
    // 排在它之前的读请求可能还在 running 中等下一次轮询，双方都会停住。
    async fn dispatch(
        &self,
        ctx: &SystemContext,
        pool: &ExecutionPool,
        task: TaskKey,
        job: Dispatch,
    ) -> Option<(TaskKey, usize, Lane)> {
        let entity = task.entity;
        // 计时器只取消执行 future，已经完成的结果仍由调度器持有。
        let mut batch = None;
        let (progress, left) = match job {
            Dispatch::Step { left, permit } => (
                self.advance(ctx, task, pool, permit, &mut batch).await?,
                left,
            ),
            Dispatch::Expired(limit) => (Advance::Expired(limit), 1),
        };
        let remaining = match progress {
            Advance::Expired(limit) => {
                apply(
                    ctx.clone(),
                    task,
                    expired(entity, limit),
                    Some(limit),
                    batch,
                )
                .await;
                return None;
            }
            Advance::Completed(outcome) => {
                if !apply(ctx.clone(), task, outcome, None, batch).await || left <= 1 {
                    return None;
                }
                left - 1
            }
            Advance::Reroute => left,
        };
        let lane = ctx
            .world
            .with_access(&agent_access(entity).routing, |world| {
                world
                    .get::<ReactAgent>(entity)
                    .filter(|agent| {
                        agent.task_id == task.id && (agent.awaits_model() || agent.has_decision())
                    })
                    .map(|agent| agent.lane(world, pool))
            })
            .await?;
        Some((task, remaining, lane))
    }

    pub(super) async fn schedule(&self, ctx: &SystemContext, pool: &ExecutionPool) {
        let mut ready = ctx
            .world
            .with_access(&ROUTING, |world| Ready::collect(world, self.steps, pool))
            .await;
        let mut running = FuturesUnordered::new();
        while !running.is_empty() || !ready.queued.is_empty() {
            let next_timeout = ready.deadlines.peek().copied();
            tokio::select! {
                biased;
                _ = ctx.stop_token().wait() => {
                    drop(running);
                    stop_agents(ctx).await;
                    break;
                }
                _ = async { if let Some(Reverse((at, _, _))) = next_timeout { tokio::time::sleep_until(at).await; } },
                    if next_timeout.is_some() => {
                    let Reverse((_, task, limit)) = ready.deadlines.pop().unwrap();
                    if ready.queued.remove(&task) {
                        running.push(self.dispatch(ctx, pool, task, Dispatch::Expired(limit)));
                    }
                }
                Some((lane, permit)) = ready.admissions.next(),
                    if running.len() < pool.active && !ready.admissions.is_empty() => {
                    if let Some((task, left)) = ready.pop(pool, lane) {
                        running.push(self.dispatch(ctx, pool, task, Dispatch::Step {left, permit}));
                    }
                }
                Some(next) = running.next(), if !running.is_empty() => {
                    if let Some((task, left, lane)) = next {
                        ready.push(pool, lane, task, left);
                    }
                }
            }
        }
    }
}

pub(super) fn expired(entity: Entity, limit: Duration) -> Outcome {
    let ms = limit.as_millis().min(u128::from(u64::MAX)) as u64;
    Outcome::Failed {
        entity,
        error: AgentError::budget("time_ms", ms, ms),
    }
}
