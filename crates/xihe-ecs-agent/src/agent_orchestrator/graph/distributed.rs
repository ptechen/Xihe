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
        if outcome.is_err()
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
}

impl ClusterDriver {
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
        })
    }
}

async fn watch(
    mut route: tokio::sync::watch::Receiver<Coordinator>,
    jobs: Vec<(String, Job)>,
    interval: Duration,
    commands: CommandBuffer,
) {
    let deliver = |node: String, job: Job, outcome| {
        commands.enqueue(move |world| {
            if let Some(graph) = world.resource_mut::<TaskGraph>() {
                graph.receive_remote(&node, &job, outcome);
            }
        });
    };
    let mut pending = jobs;
    let mut accepted = false;
    let mut delay = interval;
    while !pending.is_empty() {
        let coordinator = route.borrow_and_update().clone();
        if !accepted {
            let batch = pending.iter().map(|(_, j)| j.clone()).collect();
            match coordinator.submit_many(batch).await {
                Ok(_) => accepted = true,
                Err(e) if e.retryable => tracing::warn!(%e,"waiting for coordinator takeover"),
                Err(_) => {
                    let mut retry = false;
                    for (node, job) in std::mem::take(&mut pending) {
                        match coordinator.submit(job.clone()).await {
                            Ok(_) => pending.push((node, job)),
                            Err(e) if e.retryable => {
                                pending.push((node, job));
                                retry = true
                            }
                            Err(e) => deliver(node, job, Err(e.to_string())),
                        }
                    }
                    accepted = !retry;
                }
            }
        }
        let ids: Vec<_> = pending.iter().map(|(_, job)| job.id.clone()).collect();
        let states = if accepted {
            match coordinator.status_many(&ids).await {
                Ok(states) => Some(states),
                Err(e) => {
                    tracing::warn!(%e,"remote outcome unknown, retaining job");
                    None
                }
            }
        } else {
            None
        };
        let Some(states) = states else {
            tokio::select! {_=tokio::time::sleep(delay)=>{}, changed=route.changed()=>if changed.is_err(){return}}
            delay = delay
                .saturating_mul(2)
                .min(interval.max(Duration::from_secs(5)));
            continue;
        };
        delay = interval;
        for ((node, job), state) in std::mem::take(&mut pending).into_iter().zip(states) {
            match state {
                Some(JobState::Finished(answer)) => deliver(node, job, Ok(answer)),
                Some(JobState::Failed(reason)) => deliver(node, job, Err(reason)),
                Some(JobState::Queued | JobState::Running { .. }) => pending.push((node, job)),
                // 已确认提交的 ID 突然缺失可能源于错误的切换目标。不能推断旧执行结果，更不能重发。
                None => {
                    tracing::warn!("accepted remote job missing from coordinator");
                    pending.push((node, job));
                }
            }
        }
        if !pending.is_empty() {
            tokio::select! {_=tokio::time::sleep(interval)=>{},changed=route.changed()=>if changed.is_err(){return}}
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
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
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
        let jobs = ctx
            .world
            .with_resource::<TaskGraph, _>(|graph| {
                graph.ok_or_else(|| invalid("missing TaskGraph"))?.jobs()
            })
            .await?;
        let pending: HashSet<_> = jobs.iter().map(|(_, j)| j.id.as_str()).collect();
        self.watching.retain(|batch| {
            !batch.stop.is_stopped() && batch.ids.iter().any(|id| pending.contains(id.as_str()))
        });
        let new: Vec<_> = jobs
            .into_iter()
            .filter(|(_, j)| !self.watching.iter().any(|w| w.ids.contains(&j.id)))
            .collect();
        if !new.is_empty() {
            let ids = new.iter().map(|(_, j)| j.id.clone()).collect();
            let stop = ctx.stop_token().clone();
            let cancel = stop.clone();
            let run = watch(
                self.coordinator.subscribe(),
                new,
                self.interval,
                self.commands.clone(),
            );
            let task = tokio::spawn(async move {
                tokio::select! {biased; _=cancel.wait()=>{}, _=run=>{}}
            });
            self.watching.push(Watch { ids, stop, task });
        }
        Ok(())
    }
}
