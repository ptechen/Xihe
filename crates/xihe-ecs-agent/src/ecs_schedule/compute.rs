//! 同步计算阶段。先取得一批不重叠的视图，再提交线程池，按注册顺序收集命令。
use std::borrow::Cow;

use super::{
    Access, Command, CommandBuffer, ComputeTask, SysResult, System, SystemContext, SystemError,
    SystemSpec, WorldView, run_guarded,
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
        let mut output = Vec::new();
        run_one(
            &self.label,
            self.task.clone(),
            ctx.view().await,
            &mut output,
        )
        .await?;
        ctx.commands.append(output);
        Ok(())
    }
}

async fn run_one(
    name: &str,
    task: ComputeTask,
    mut view: WorldView,
    output: &mut Vec<Command>,
) -> SysResult {
    let commands = tokio::task::spawn_blocking(move || {
        let commands = CommandBuffer::new();
        task(&mut view, &commands)?;
        Ok::<_, SystemError>(commands.into_commands())
    })
    .await
    .map_err(|error| SystemError::new(name.to_owned(), error.to_string()))??;
    *output = commands;
    Ok(())
}

pub(super) async fn run_parallel(
    specs: &mut [&mut SystemSpec],
    ctx: &SystemContext,
    batch: &super::access::BatchAccess,
    isolate: bool,
) -> Vec<SysResult> {
    if specs.is_empty() {
        return Vec::new();
    }
    let tasks: Vec<_> = specs
        .iter()
        .map(|spec| spec.system.compute_task())
        .collect();
    let results = if tasks.iter().all(Option::is_some) {
        let requests: Vec<_> = specs.iter().map(|spec| &spec.access).collect();
        let views = ctx.world.batch(&requests, batch).await;
        let pending = specs
            .iter()
            .zip(tasks.into_iter().flatten())
            .zip(views)
            .map(|((spec, task), view)| async move {
                let mut output = Vec::new();
                let result =
                    run_guarded(&spec.label, run_one(&spec.label, task, view, &mut output)).await;
                (result, output)
            });
        futures::future::join_all(pending).await
    } else {
        // 包含异步成员的阶段按需借列，不在等待异步成员时预占视图。每个成员只看到自己的
        // 延迟命令，让整个阶段沿用纯计算批次的提交顺序和错误隔离规则。
        let pending = specs.iter_mut().map(|spec| async {
            let output = ctx.commands.isolated();
            let mut scoped = ctx.for_system(&spec.access);
            scoped.commands = output.clone();
            let result = run_guarded(&spec.label, spec.system.run(scoped)).await;
            (result, output.into_commands())
        });
        futures::future::join_all(pending).await
    };
    let publish = isolate || results.iter().all(|(result, _)| result.is_ok());
    let mut commands = Vec::new();
    let outcomes = results
        .into_iter()
        .map(|(result, output)| {
            if publish && result.is_ok() {
                if commands.is_empty() {
                    commands = output;
                } else {
                    commands.extend(output);
                }
            }
            result
        })
        .collect();
    ctx.commands.append(commands);
    outcomes
}
