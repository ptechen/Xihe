//! 复用本地图的依赖排序和能力选择。远程任务仅在队列完成后通过外部命令写回。
use super::*;
use crate::{
    App, CommandBuffer,
    agent_cluster::{Coordinator, Job, JobState},
    ecs_schedule::StopToken,
};
use std::time::Duration;

impl GraphTask {
    /// 在指定能力的远端队列执行。默认只尝试一次。
    pub fn remote(id: &str, capability: &str, question: impl Into<String>) -> Self {
        let mut task = Self::new(id, capability, question);
        task.remote = Some(Remote {
            capability: capability.to_owned(),
            attempts: 1,
            prompt: None,
            dispatched: false,
        });
        task
    }
}

impl TaskGraph {
    fn remote_id(&self, node: &GraphTask) -> String {
        // JSON 数组编码不会混淆包含分隔符的任务 ID。
        let run = self
            .progress
            .as_ref()
            .and_then(|p| p.agenda_id)
            .map_or_else(
                || serde_json::json!(self.cluster_run),
                |id| serde_json::json!([self.cluster_run, id]),
            );
        serde_json::json!([
            run,
            self.progress.as_ref().map_or(0, |p| p.used),
            node.id,
            node.attempt
        ])
        .to_string()
    }

    fn jobs(&self) -> SysResult<Vec<(String, Job)>> {
        let mut jobs = Vec::new();
        for g in self.parallel.values() {
            jobs.extend(g.jobs()?);
        }
        for node in self
            .active_nodes()
            .filter(|n| n.state == TaskState::Running)
        {
            let Some(remote) = &node.remote else { continue };
            let prompt = remote
                .prompt
                .as_ref()
                .ok_or_else(|| invalid("missing remote prompt"))?;
            let job = Job::new(self.remote_id(node), &remote.capability, prompt)
                .idempotent(remote.attempts);
            jobs.push((node.id.clone(), job));
        }
        Ok(jobs)
    }

    fn job_owner(&mut self, node: &str, job: &Job) -> Option<&mut Self> {
        if self.parallel.is_empty() {
            return self
                .nodes
                .get(node)
                .is_some_and(|t| self.remote_id(t) == job.id)
                .then_some(self);
        }
        self.parallel
            .values_mut()
            .find(|g| g.nodes.get(node).is_some_and(|t| g.remote_id(t) == job.id))
    }
    // 派发前校验失败与远程回执都在下一帧写回，让图先重规划，再由目标系统判定终态。
    fn enqueue_remote(
        commands: &CommandBuffer,
        node: String,
        job: Job,
        outcome: Result<String, String>,
    ) {
        commands.enqueue(move |world| {
            if let Some(graph) = world.resource_mut::<TaskGraph>()
                && let Some(g) = graph.job_owner(&node, &job)
            {
                g.receive_remote(&node, &job, outcome);
            }
        });
    }

    fn receive_remote(&mut self, node: &str, job: &Job, outcome: Result<String, String>) {
        let Some(task) = self.nodes.get(node) else {
            return;
        };
        let Some(remote) = &task.remote else { return };
        if self.remote_id(task) != job.id
            || task.state != TaskState::Running
            || remote.capability != job.capability
            || remote.prompt.as_ref() != Some(&job.prompt)
        {
            return;
        }
        // 派发前的校验失败没有外部副作用，单次执行任务仍可换用其他工作者。
        if outcome.is_err()
            && remote.dispatched
            && remote.attempts == 1
            && let Some(goal) = &mut self.goal
        {
            goal.block_retries();
        }
        let task = self.nodes.get_mut(node).unwrap();
        task.state = match outcome {
            Ok(answer) => TaskState::Finished(answer),
            Err(reason) => TaskState::Failed(reason),
        };
        task.remote.as_mut().unwrap().prompt = None;
    }
}

struct Watch {
    ids: HashSet<String>,
    stop: StopToken,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 安装在 GraphDriver 的位置。使用同一个运行标识恢复原任务，新任务必须使用全新标识。
pub struct ClusterDriver {
    run: String,
    coordinator: tokio::sync::watch::Sender<Coordinator>,
    commands: CommandBuffer,
    interval: Duration,
    watching: Vec<Watch>,
    grace: Duration,
}

impl ClusterDriver {
    /// 连续查不到已派发的任务或无法联系协调器时的对账窗口。正常排队、执行不计时。
    pub fn with_reconciliation_timeout(mut self, grace: Duration) -> Self {
        self.grace = grace.max(Duration::from_millis(1));
        self
    }
    /// 取得接管通道。新主接管同一队列后调用 send_replace，保留在途任务的原始业务键。
    pub fn failover_handle(&self) -> tokio::sync::watch::Sender<Coordinator> {
        self.coordinator.clone()
    }

    /// 宿主决定轮询间隔。等待远程结果时不保持 Work 忙碌，使用 run_events 接收唤醒。
    pub fn new(
        app: &App,
        coordinator: Coordinator,
        run: &str,
        interval: Duration,
    ) -> SysResult<Self> {
        if run.trim().is_empty() || run.len() > 128 || interval.is_zero() {
            return Err(invalid("invalid cluster run or poll interval"));
        }
        Ok(Self {
            run: run.into(),
            coordinator: tokio::sync::watch::channel(coordinator).0,
            commands: app.commands(),
            interval,
            watching: Vec::new(),
            grace: Duration::from_secs(60),
        })
    }
}

async fn watch(
    mut route: tokio::sync::watch::Receiver<Coordinator>,
    jobs: Vec<(String, Job)>,
    interval: Duration,
    commands: CommandBuffer,
    grace: Duration,
    recovered: bool,
) {
    use tokio::time::Instant;
    let deliver = |node, job, outcome| TaskGraph::enqueue_remote(&commands, node, job, outcome);
    let mut pending = jobs;
    let mut uncertain = HashMap::<String, Instant>::new();
    let mut delay = interval;
    // 已发出的请求在断线时也可能已提交。只有明确回滚的批次才拆分重试。
    if !recovered {
        let c = route.borrow_and_update().clone();
        let jobs = pending.iter().map(|(_, j)| j.clone()).collect();
        if let Ok(Err(e)) = tokio::time::timeout(grace, c.submit_many(jobs)).await
            && !e.retryable
        {
            for (node, job) in std::mem::take(&mut pending) {
                match tokio::time::timeout(grace, c.submit(job.clone())).await {
                    Ok(Err(e)) if !e.retryable => deliver(node, job, Err(e.to_string())),
                    _ => pending.push((node, job)),
                }
            }
        }
    }
    let mut activate = recovered;
    while !pending.is_empty() {
        let c = route.borrow_and_update().clone();
        let started = Instant::now();
        let jobs: Vec<_> = pending.iter().map(|(_, j)| j.clone()).collect();
        let remaining = uncertain
            .values()
            .map(|at| grace.saturating_sub(at.elapsed()))
            .min()
            .unwrap_or(grace);
        let result = tokio::time::timeout(remaining, c.reconcile(&jobs, activate)).await;
        let states = match result {
            Ok(Ok(states)) => {
                activate = activate && states.iter().any(Option::is_none);
                states
            }
            _ => vec![None; pending.len()],
        };
        for ((node, job), state) in std::mem::take(&mut pending).into_iter().zip(states) {
            if state.is_some() {
                uncertain.remove(&job.id);
            }
            match state {
                Some(JobState::Finished(answer)) => deliver(node, job, Ok(answer)),
                Some(JobState::Failed(reason)) => deliver(node, job, Err(reason)),
                Some(JobState::Queued | JobState::Running { .. }) => pending.push((node, job)),
                None => {
                    let since = uncertain.entry(job.id.clone()).or_insert_with(|| {
                        tracing::warn!("remote outcome unavailable, reconciling");
                        started
                    });
                    if since.elapsed() >= grace {
                        uncertain.remove(&job.id);
                        deliver(node,job,Err("remote outcome unknown after reconciliation deadline; check external effects".into()));
                    } else {
                        pending.push((node, job))
                    }
                }
            }
        }
        if !pending.is_empty() {
            if uncertain.len() != pending.len() {
                delay = interval
            }
            let sleep = uncertain
                .values()
                .map(|at| grace.saturating_sub(at.elapsed()))
                .min()
                .unwrap_or(delay)
                .min(delay);
            tokio::select! {_=tokio::time::sleep(sleep)=>{},changed=route.changed()=>if changed.is_err(){return}}
            delay = delay
                .saturating_mul(2)
                .min(interval.max(Duration::from_secs(5)));
        }
    }
}

#[async_trait]
impl System for ClusterDriver {
    fn name(&self) -> &str {
        "task_graph"
    }
    fn access(&self) -> Access {
        GraphDriver.access()
    }
    async fn run(&mut self, mut ctx: SystemContext) -> SysResult {
        let manual = ctx
            .world
            .with_existing(&Access::read_resource::<TaskGraph>(), |w| {
                w.checkpoint.get()
            })
            .await;
        ctx.extend_effect_barriers(manual);
        ctx.world
            .with_existing(&Access::write_resource::<TaskGraph>(), |world| {
                let graph = world
                    .resource_mut::<TaskGraph>()
                    .ok_or_else(|| invalid("missing TaskGraph"))?;
                if graph.cluster_run.get_or_insert_with(|| self.run.clone()) != &self.run {
                    return Err(invalid("cluster run differs from restored task graph"));
                }
                Ok(())
            })
            .await?;
        GraphDriver.drive(ctx.clone(), true).await?;
        let mut new_batches = ctx
            .world
            .with_existing(&Access::write_resource::<TaskGraph>(), |world| {
                let graph = world
                    .resource_mut::<TaskGraph>()
                    .ok_or_else(|| invalid("missing TaskGraph"))?;
                let jobs = graph.jobs()?;
                let pending: HashSet<_> = jobs.iter().map(|(_, job)| job.id.as_str()).collect();
                self.watching.retain(|batch| {
                    !batch.stop.is_stopped()
                        && batch.ids.iter().any(|id| pending.contains(id.as_str()))
                });
                let mut batches = [Vec::new(), Vec::new()];
                for (node, job) in jobs {
                    if self.watching.iter().any(|w| w.ids.contains(&job.id)) {
                        continue;
                    }
                    // 依赖输出和运行标识拼接后才知道最终长度。无效节点不能阻塞整批预留。
                    if let Err(err) = job.validate() {
                        TaskGraph::enqueue_remote(&self.commands, node, job, Err(err.to_string()));
                        continue;
                    }
                    let owner = graph.job_owner(&node, &job).unwrap();
                    let remote = owner.nodes.get_mut(&node).unwrap().remote.as_mut().unwrap();
                    batches[usize::from(remote.dispatched)].push((node, job));
                    if ctx.effect_barriers.is_empty() {
                        remote.dispatched = true;
                    }
                }
                Ok::<_, SystemError>(batches)
            })
            .await?;
        if !ctx.effect_barriers.is_empty() && new_batches.iter().any(|batch| !batch.is_empty()) {
            if !new_batches[0].is_empty() {
                // 预留事务成功后，检查点写失败或进程中断都不会让节点提前领取。
                let broker = self.coordinator.borrow().clone();
                broker
                    .store_jobs(
                        new_batches[0].iter().map(|(_, j)| j.clone()).collect(),
                        true,
                    )
                    .await?;
                ctx.world
                    .with_existing(
                        &Access::write_resource::<TaskGraph>(),
                        |world| -> SysResult {
                            let graph = world
                                .resource_mut::<TaskGraph>()
                                .ok_or_else(|| invalid("missing graph"))?;
                            for (node, job) in &new_batches[0] {
                                let graph = graph
                                    .job_owner(node, job)
                                    .ok_or_else(|| invalid("missing staged graph"))?;
                                let task = graph
                                    .nodes
                                    .get(node)
                                    .ok_or_else(|| invalid("missing staged task"))?;
                                if graph.remote_id(task) != job.id
                                    || task.state != TaskState::Running
                                {
                                    return Err(invalid("staged task changed"));
                                }
                                graph
                                    .nodes
                                    .get_mut(node)
                                    .unwrap()
                                    .remote
                                    .as_mut()
                                    .unwrap()
                                    .dispatched = true;
                            }
                            Ok(())
                        },
                    )
                    .await?;
            }
            for barrier in ctx.effect_barriers.iter() {
                barrier.prepare_dispatch(&ctx.world).await?;
            }
            let [fresh, recovered] = &mut new_batches;
            recovered.append(fresh);
        }
        for (recovered, batch) in new_batches.iter_mut().enumerate() {
            if batch.is_empty() {
                continue;
            }
            let new = std::mem::take(batch);
            let ids = new.iter().map(|(_, j)| j.id.clone()).collect();
            let stop = ctx.stop_token().clone();
            let cancel = stop.clone();
            let run = watch(
                self.coordinator.subscribe(),
                new,
                self.interval,
                self.commands.clone(),
                self.grace,
                recovered == 1,
            );
            let task = tokio::spawn(async move {
                tokio::select! {biased; _=cancel.wait()=>{}, _=run=>{}}
            });
            self.watching.push(Watch { ids, stop, task });
        }
        Ok(())
    }
}

#[test]
fn dispatched_single_attempt_job_blocks_replanning_after_failure() {
    let mut world = World::new();
    world.spawn_with((
        ReactAgent::new("proxy", ""),
        WorkerProfile::default().remote_offer("goal", 1, &[], "write", 1),
    ));
    world.spawn_with((
        ReactAgent::new("local", ""),
        WorkerProfile::default().offer("goal", 2, &[], "write"),
    ));
    let mut graph = TaskGraph::plan(&world, "goal", "work", 1).unwrap();
    graph.tick(&mut world).unwrap();
    let (node, job) = graph.jobs().unwrap().pop().unwrap();
    let task = graph.nodes.get_mut(&node).unwrap();
    task.remote.as_mut().unwrap().dispatched = true;
    graph.receive_remote(&node, &job, Err("unknown outcome".into()));
    assert!(matches!(graph.state(&node), Some(TaskState::Failed(_))));
    assert!(!graph.replan(&world));
}
