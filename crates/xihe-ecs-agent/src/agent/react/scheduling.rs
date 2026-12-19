//! 每个模型只有一个等待许可的 future。仅许可已就绪的步骤才占用活动名额，
//! 所以一个已满的模型不会挤掉其他模型或已经得到审批的工具。
use super::*;
use crate::agent::pool::{Admission, ModelPermit, ModelRequests};
use crate::ecs_schedule::WorldEdit;
use futures::future::poll_fn;
use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::task::Poll;
use tokio::time::Instant as Deadline;

// None 表示恢复工具或在本地处理配置、预算错误，不需要模型许可。
type Lane = Option<String>;

struct Route {
    lane: Lane,
    deadline: Option<(Deadline, Duration)>,
}

struct Waiting {
    task: TaskKey,
    left: usize,
    route: Route,
    ticket: u64,
}

#[derive(Clone, Copy)]
enum Refresh {
    Shards(u16),
    All,
}

#[derive(Default)]
struct Ready {
    // 票号保留同一模型内的 FIFO，允许改路和超时按实体直接移除。
    lanes: HashMap<Lane, BTreeMap<u64, Entity>>,
    next_ticket: u64,
    // 仅索引非空队列的队首，模型之间也按原始票号竞争名额。
    heads: BTreeMap<u64, Entity>,
    requests: ModelRequests,
    queued: HashMap<Entity, Waiting>,
    by_shard: [BTreeMap<u64, Entity>; Shard::COUNT],
    deadlines: BTreeSet<(Deadline, TaskKey, Duration)>,
}

impl Ready {
    fn push(&mut self, route: Route, task: TaskKey, left: usize) {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        let queue = self.lanes.entry(route.lane.clone()).or_default();
        if queue.is_empty() {
            self.heads.insert(ticket, task.entity);
        }
        queue.insert(ticket, task.entity);
        self.by_shard[Shard::of(task.entity).index()].insert(ticket, task.entity);
        if let Some((at, limit)) = route.deadline {
            self.deadlines.insert((at, task, limit));
        }
        self.queued.insert(
            task.entity,
            Waiting {
                task,
                left,
                route,
                ticket,
            },
        );
    }

    // 许可获准、过期、改路共用同一条出队路径，避免遗留计时器或信号量申请。
    fn remove(&mut self, entity: Entity) -> Waiting {
        let waiting = self.queued.remove(&entity).expect("queued task");
        self.by_shard[Shard::of(entity).index()].remove(&waiting.ticket);
        if let Some((at, limit)) = waiting.route.deadline {
            self.deadlines.remove(&(at, waiting.task, limit));
        }
        let lane = &waiting.route.lane;
        let queue = self.lanes.get_mut(lane).expect("queued lane");
        queue.remove(&waiting.ticket);
        if self.heads.remove(&waiting.ticket).is_some() {
            self.requests.cancel(waiting.ticket);
            if let Some((&ticket, &next)) = queue.first_key_value() {
                self.heads.insert(ticket, next);
            } else {
                self.lanes.remove(lane);
            }
        }
        waiting
    }

    async fn admit(&mut self, pool: &ExecutionPool) -> (Entity, Option<ModelPermit>) {
        poll_fn(|cx| {
            for (&ticket, &entity) in &self.heads {
                let Some(id) = &self.queued[&entity].route.lane else {
                    return Poll::Ready((entity, None));
                };
                match self.requests.poll(pool, ticket, id, cx) {
                    Admission::LocalBusy => continue,
                    Admission::Granted(permit) => return Poll::Ready((entity, Some(permit))),
                    Admission::GlobalBusy => {
                        // 模型都不可用时，已批准的工具和本地失败仍可推进。
                        if let Some((_, &local)) =
                            self.lanes.get(&None).and_then(BTreeMap::first_key_value)
                        {
                            return Poll::Ready((local, None));
                        }
                        break;
                    }
                }
            }
            Poll::Pending
        })
        .await
    }

    fn drain_shards(&mut self, mask: u16) -> Vec<Waiting> {
        if mask == u16::MAX {
            return self.drain();
        }
        let mut tickets: Vec<_> = Shard::all()
            .filter(|shard| shard.bit() & mask != 0)
            .flat_map(|shard| {
                self.by_shard[shard.index()]
                    .iter()
                    .map(|(&ticket, &entity)| (ticket, entity))
            })
            .collect();
        tickets.sort_unstable();
        tickets
            .into_iter()
            .map(|(_, entity)| self.remove(entity))
            .collect()
    }

    // 服务替换、整列变更或通知丢失时，保留原有排队顺序。
    fn drain(&mut self) -> Vec<Waiting> {
        let old = std::mem::take(self);
        let mut entries: Vec<_> = old.queued.into_values().collect();
        entries.sort_unstable_by_key(|waiting| waiting.ticket);
        entries
    }

    // 信号量会直接把归还的许可转给等待者。满额时必须撤销申请，不能只暂停轮询。
    fn suspend(&mut self) {
        self.requests = ModelRequests::default();
    }

    fn collect(
        world: &crate::World,
        steps: usize,
        pool: &ExecutionPool,
        active: &[Entity],
    ) -> Self {
        let mut ready = Self::default();
        let agents = active.iter().map(|&entity| {
            (
                entity,
                world.get::<ReactAgent>(entity).expect("indexed agent"),
            )
        });
        let mut enqueue = |(entity, agent): (Entity, &ReactAgent)| {
            let task = TaskKey {
                entity,
                id: agent.task_id,
            };
            ready.push(agent.route(world, pool), task, steps);
        };
        if let Some(graph) = world.resource::<TaskGraph>() {
            // 图按优先级和节点 ID 分派，实体槽位与分派顺序无关。
            // 仅重排图任务占用的位置，普通智能体保持原先的入队顺序。
            let mut entries: Vec<_> = agents.collect();
            let mut positions = Vec::new();
            let mut ranked = Vec::new();
            for (index, &(entity, agent)) in entries.iter().enumerate() {
                if let Some(key) = graph.dispatch_order(entity, agent) {
                    positions.push(index);
                    ranked.push((key, (entity, agent)));
                }
            }
            ranked.sort_unstable_by_key(|(key, _)| *key);
            for (index, (_, worker)) in positions.into_iter().zip(ranked) {
                entries[index] = worker;
            }
            entries.into_iter().for_each(&mut enqueue);
        } else {
            agents.for_each(&mut enqueue);
        }
        ready
    }
}

impl ReactAgent {
    fn route(&self, world: &crate::World, pool: &ExecutionPool) -> Route {
        let deadline = self.guardrails.time_limit().and_then(|limit| {
            Deadline::now()
                .checked_add(limit.saturating_sub(self.elapsed()))
                .map(|at| (at, limit))
        });
        Route {
            lane: self.lane(world, pool),
            deadline,
        }
    }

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
        ctx: &ReactFrame,
        pool: &ExecutionPool,
        task: TaskKey,
        job: Dispatch,
    ) -> Option<(TaskKey, usize, Route)> {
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
                apply(ctx, task, expired(entity, limit), Some(limit), batch, None).await;
                return None;
            }
            Advance::Completed(outcome, replay) => {
                if !apply(ctx, task, outcome, None, batch, replay).await || left <= 1 {
                    return None;
                }
                left - 1
            }
            Advance::Reroute => left,
        };
        Self::route_task(ctx, pool, task, remaining).await
    }

    async fn route_task(
        ctx: &SystemContext,
        pool: &ExecutionPool,
        task: TaskKey,
        left: usize,
    ) -> Option<(TaskKey, usize, Route)> {
        ctx.world
            .with_access(&agent_access(task.entity).routing, |world| {
                world
                    .get::<ReactAgent>(task.entity)
                    .filter(|agent| {
                        agent.task_id == task.id && (agent.awaits_model() || agent.has_decision())
                    })
                    .map(|agent| (task, left, agent.route(world, pool)))
            })
            .await
    }

    pub(super) async fn schedule(&mut self, ctx: &ReactFrame, pool: &ExecutionPool) {
        let mut edits = ctx.world.edits().await;
        static COLLECT: LazyLock<Access> = LazyLock::new(|| {
            INDEX_READ
                .clone()
                .and_read_resource::<LlmService>()
                .and_read_resource::<TaskGraph>()
        });
        let mut ready = ctx
            .world
            .with_access(&COLLECT, |world| {
                self.index.refresh(world);
                Ready::collect(world, self.steps, pool, self.index.runnable())
            })
            .await;
        let mut running = FuturesUnordered::new();
        // 读分片可能等待外部写者。刷新中的任务不持有许可，也不占用其他实体的调度名额。
        let mut refreshing = FuturesUnordered::new();
        while !running.is_empty() || !ready.queued.is_empty() || !refreshing.is_empty() {
            let can_admit = running.len() < pool.active && !ready.queued.is_empty();
            if !can_admit {
                ready.suspend();
            }
            let next_timeout = ready.deadlines.first().copied();
            tokio::select! {
                biased;
                _ = ctx.stop_token().wait() => {
                    // 先撤销全部读票和许可申请，否则整列停机写入可能排在无人轮询的读票之后。
                    drop(running);
                    drop(refreshing);
                    drop(ready);
                    stop_agents(ctx).await;
                    break;
                }
                edit = edits.recv(), if !ready.queued.is_empty() => {
                    let refresh = match edit {
                        Ok(WorldEdit::Component(id, mask)) if id == TypeId::of::<ReactAgent>() => Some(Refresh::Shards(mask)),
                        Ok(WorldEdit::Resource(id)) if id == TypeId::of::<LlmService>() => Some(Refresh::All),
                        Ok(WorldEdit::All) | Err(_) => Some(Refresh::All),
                        _ => None,
                    };
                    let entries = match refresh {
                        Some(Refresh::Shards(mask)) => ready.drain_shards(mask),
                        Some(Refresh::All) => ready.drain(),
                        None => continue,
                    };
                    for old in entries {
                        refreshing.push(Self::route_task(ctx, pool, old.task, old.left));
                    }
                }
                Some(next) = refreshing.next(), if !refreshing.is_empty() => {
                    if let Some((task, left, route)) = next {
                        ready.push(route, task, left);
                    }
                }
                _ = async { if let Some((at, _, _)) = next_timeout { tokio::time::sleep_until(at).await; } },
                    if next_timeout.is_some() => {
                    let (_, task, limit) = next_timeout.unwrap();
                    ready.remove(task.entity);
                    running.push(self.dispatch(ctx, pool, task, Dispatch::Expired(limit)));
                }
                (entity, permit) = ready.admit(pool), if can_admit => {
                    let Waiting { task, left, .. } = ready.remove(entity);
                    running.push(self.dispatch(ctx, pool, task, Dispatch::Step {left, permit}));
                }
                Some(next) = running.next(), if !running.is_empty() => {
                    if let Some((task, left, route)) = next {
                        ready.push(route, task, left);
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
