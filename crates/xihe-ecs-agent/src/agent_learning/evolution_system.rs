use super::*;

/// 在 LearningSystem 之后按实体运行对照实验。仅处理启用 require_benchmark 的组件。
/// 评测期间不持有 ECS 视图。宿主显式选择样本集、模型工厂和报告处理器。
pub struct EvolutionSystem {
    entity: Entity,
    suite: Arc<crate::Benchmark>,
    factory: Arc<dyn Fn(&str) -> crate::LlmService + Send + Sync>,
    report: Box<dyn Fn(&[crate::Report], bool) + Send + Sync>,
    previous: Option<Arc<()>>,
    background: Option<(crate::CommandBuffer, usize, usize)>,
    job: Option<EvaluationJob>,
    version: Option<String>,

    snapshot: Option<(Journal, u64, u64)>,
    on_error: Box<dyn Fn(&crate::ecs_schedule::SystemError) + Send + Sync>,
}

struct EvaluationJob {
    stop: crate::ecs_schedule::StopToken,
    handle: tokio::task::JoinHandle<()>,
    result: tokio::sync::oneshot::Receiver<SysResult<crate::Comparison>>,
}

impl Drop for EvaluationJob {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl EvolutionSystem {
    /// 绑定本地实体和评测套件。检查点恢复后须使用重新映射的实体句柄。
    pub fn new(
        entity: Entity,
        suite: crate::Benchmark,
        factory: impl Fn(&str) -> crate::LlmService + Send + Sync + 'static,
    ) -> Self {
        Self {
            entity,
            suite: Arc::new(suite),
            factory: Arc::new(factory),
            background: None,
            job: None,
            version: None,

            snapshot: None,
            on_error: Box::new(|error| tracing::warn!(%error,"background evaluation failed")),
            report: Box::new(|_, _| {}),
            previous: None,
        }
    }

    /// 后台评测。传入所属应用的外部命令队列。每个系统只启动一场对照实验。
    /// 样本预算包含基线。关停或恢复后，尚未消耗的证据可重新评测。
    pub fn background(mut self, app: &App, parallelism: usize, max_samples: usize) -> Self {
        self.background = Some((app.commands(), parallelism, max_samples));
        self
    }

    /// 允许后台实验跨越普通任务和检查点。宿主必须在模型、输入、工具替身、
    /// 评分器或预算变化时更换实验版本。负反馈、重新提名和策略切换会取消旧结果。
    pub fn continuous(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into()).filter(|v| !v.trim().is_empty());
        self
    }

    /// 后台评测失败时通知宿主。相同证据不会每帧反复扣费。
    pub fn on_error(
        mut self,
        callback: impl Fn(&crate::ecs_schedule::SystemError) + Send + Sync + 'static,
    ) -> Self {
        self.on_error = Box::new(callback);
        self
    }

    async fn apply(&mut self, ctx: &SystemContext, comparison: crate::Comparison) {
        let snapshot = self.snapshot.take();
        let installed = ctx
            .world
            .with_component_mut::<Learning, _>(self.entity, |learning| {
                let Some(l) = learning else { return false };
                if let Some((log, revision, through)) = snapshot {
                    if l.evolution.revision() != revision
                        || !l.progress.as_ref().is_some_and(|p| Arc::ptr_eq(&log, p))
                    {
                        return false;
                    }
                    l.finish_automatic_comparison(&comparison, through, true)
                } else {
                    l.finish_automatic_comparison(&comparison, l.started, false)
                }
            })
            .await;
        self.previous = Some(comparison.identity.clone());
        (self.report)(comparison.reports(), installed);
    }

    /// 在写回之后报告基线、候选和是否晋级。回调运行时不持有 ECS 视图。
    pub fn on_report(
        mut self,
        report: impl Fn(&[crate::Report], bool) + Send + Sync + 'static,
    ) -> Self {
        self.report = Box::new(report);
        self
    }
}

#[async_trait::async_trait]
impl System for EvolutionSystem {
    fn name(&self) -> &str {
        "evolution"
    }
    fn access(&self) -> Access {
        Access::write_shard::<Learning>(Shard::of(self.entity))
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        if let Some(job) = &mut self.job {
            use tokio::sync::oneshot::error::TryRecvError;
            let result = if job.stop.is_stopped() {
                Err(TryRecvError::Closed)
            } else {
                job.result.try_recv()
            };
            match result {
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Closed) => self.previous = None,
                Ok(Ok(comparison)) => self.apply(&ctx, comparison).await,
                Ok(Err(error)) => (self.on_error)(&error),
            }
            self.job = None;
        }
        let plan = ctx
            .world
            .with_component::<Learning, _>(self.entity, |learning| {
                let learning = learning?;
                if !learning.benchmark_required
                    || (learning.trial.is_some()
                        && (self.version.is_none() || self.background.is_none()))
                    || self
                        .previous
                        .as_ref()
                        .is_some_and(|v| Arc::ptr_eq(v, &learning.identity))
                {
                    return None;
                }
                Some(learning.compete([]))
            })
            .await;
        let Some(mut plan) = plan else { return Ok(()) };
        plan.options.retain(|skill| self.suite.supports(skill));
        if plan.options.is_empty() {
            self.previous = Some(plan.identity);
            return Ok(());
        }
        if let Some((queue, parallelism, max_samples)) = self.background.clone() {
            use futures::FutureExt;
            let suite = self.suite.clone();
            let factory = self.factory.clone();
            let stop = ctx.stop_token().clone();
            let cancel = stop.clone();
            let (send, result) = tokio::sync::oneshot::channel();
            self.previous = Some(plan.identity.clone());
            let mut checkpoint = None;
            self.snapshot = None;
            if let Some(version) = self.version.clone() {
                let snap = ctx
                    .world
                    .with_component_mut::<Learning, _>(self.entity, |l| {
                        let l = l.filter(|l| Arc::ptr_eq(&l.identity, &plan.identity))?;
                        let log = Arc::new(std::sync::Mutex::new(
                            l.progress
                                .as_ref()
                                .map(|p| p.lock().unwrap().clone())
                                .unwrap_or_default(),
                        ));
                        l.progress = Some(log.clone());
                        Some((log, l.evolution.revision(), l.started))
                    })
                    .await;
                let Some((log, rev, through)) = snap else {
                    return Ok(());
                };
                self.snapshot = Some((log.clone(), rev, through));
                checkpoint = Some((version, rev, log));
            }
            let handle = tokio::spawn(async move {
                let run = plan.resume(&suite, &*factory, parallelism, max_samples, checkpoint);
                let outcome = tokio::select! {
                    biased;
                    _ = cancel.wait() => return,
                    result = std::panic::AssertUnwindSafe(run).catch_unwind() =>
                        result.unwrap_or_else(|_| Err(crate::ecs_schedule::SystemError::new("evolution", "evaluation panicked"))),
                };
                queue.enqueue(move |_| {
                    let _ = send.send(outcome);
                });
            });
            self.job = Some(EvaluationJob {
                stop,
                handle,
                result,
            });
            return Ok(());
        }
        let comparison = tokio::select! {
            biased;
            _=ctx.stop_token().wait()=>return Ok(()),
            result=plan.run(&self.suite,&*self.factory)=>result?,
        };
        self.apply(&ctx, comparison).await;
        Ok(())
    }
}
