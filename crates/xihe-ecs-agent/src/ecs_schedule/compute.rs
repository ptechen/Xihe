//! 同步计算阶段。先取得一批不重叠的视图，再提交线程池，按注册顺序收集命令。
use std::borrow::Cow;

use super::{
    Access, CommandBuffer, ComputeTask, SysResult, System, SystemContext, SystemError, SystemSpec,
    WorldView, run_guarded,
};

pub(super) struct Compute {
    pub label: Cow<'static, str>,
    pub access: Access,
    pub task: ComputeTask,
}

#[async_trait::async_trait]
impl System for Compute {
    fn name(&self) -> &str {
        &self.label
    }

    fn access(&self) -> Access {
        self.access.clone()
    }

    fn compute_task(&self) -> Option<ComputeTask> {
        Some(self.task.clone())
    }

    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        let ctx = ctx.with_default_access(&Some(self.access.clone()));
        run_one(
            &self.label,
            self.task.clone(),
            ctx.view().await,
            &ctx.commands,
        )
        .await
    }
}

async fn run_one(
    name: &str,
    task: ComputeTask,
    mut view: WorldView,
    output: &CommandBuffer,
) -> SysResult {
    let commands = tokio::task::spawn_blocking(move || {
        let commands = CommandBuffer::new();
        task(&mut view, &commands)?;
        Ok::<_, SystemError>(commands.take_all())
    })
    .await
    .map_err(|error| SystemError::new(name.to_owned(), error.to_string()))??;
    output.append(commands);
    Ok(())
}

pub(super) async fn run_parallel(
    specs: &mut [&mut SystemSpec],
    ctx: &SystemContext,
    union: &Access,
    isolate: bool,
) -> Vec<SysResult> {
    if specs.is_empty() {
        return Vec::new();
    }
    let tasks: Option<Vec<_>> = specs
        .iter()
        .map(|spec| spec.system.compute_task())
        .collect();
    let Some(tasks) = tasks else {
        // 显式 parallel 允许混合异步系统，不在等待外部 I/O 时提前借出数据。
        return futures::future::join_all(
            specs.iter_mut().map(|spec| {
                run_guarded(&spec.label, spec.system.run(ctx.for_system(&spec.access)))
            }),
        )
        .await;
    };
    let requests: Vec<_> = specs.iter().map(|spec| &spec.access).collect();
    let views = ctx.world.batch(&requests, union).await;
    let pending = specs
        .iter()
        .zip(tasks)
        .zip(views)
        .map(|((spec, task), view)| async move {
            let output = CommandBuffer::new();
            let result = run_guarded(&spec.label, run_one(&spec.label, task, view, &output)).await;
            (result, output)
        });
    let results = futures::future::join_all(pending).await;
    let publish = isolate || results.iter().all(|(result, _)| result.is_ok());
    results
        .into_iter()
        .map(|(result, output)| {
            if publish && result.is_ok() {
                ctx.commands.append(output.take_all());
            }
            result
        })
        .collect()
}
