use super::*;
/// 在锁之外，折叠每个已增长超过 `threshold` 的对话。
///
/// 读取窗口快照后释放视图，并发生成摘要，仅当智能体仍在同一轮时
/// 才写回对应分片。
pub(super) async fn fold_one(
    ctx: &SystemContext,
    task: TaskKey,
    threshold: usize,
    keep_last: usize,
    pool: &ExecutionPool,
    permitted_model: &str,
) {
    let entity = task.entity;
    let snapshot = ctx
        .world
        .with_access(&agent_access(entity).folding, |world| {
            let agent = world.get::<ReactAgent>(entity)?;
            if agent.task_id != task.id
                || agent.conversation.turns().len() <= threshold
                || agent.lane(world, pool).as_deref() != Some(permitted_model)
            {
                return None;
            }
            Some((
                agent.spend.turns,
                agent.correlation_name(),
                agent.conversation.clone(),
                agent
                    .resolve_service(world, pool)
                    .map(|svc| match &agent.model {
                        Some(model) if !model.is_empty() => {
                            LlmService::new(svc.client().clone().with_default_model(model.clone()))
                        }
                        _ => svc,
                    }),
                world.resource::<Journal>().cloned(),
            ))
        })
        .await;
    let Some((turn, name, mut window, service, journal)) = snapshot else {
        return;
    };
    let report = crate::agent::memory::FoldReport::new();
    let summariser: Box<dyn Summariser> = match &service {
        Some(service) => {
            let mut chat = crate::agent::memory::ChatSummariser::new(service.shared())
                .with_correlation(name, window.fold_count())
                .with_report(report.clone());
            if let Some(journal) = journal {
                chat = chat.with_journal(journal);
            }
            Box::new(chat)
        }
        None => Box::new(HeuristicSummariser::new(6, 160)),
    };
    let result = window.fold(summariser.as_ref(), keep_last).await;
    let call = report.take();
    ctx.world
        .with_access(&agent_access(entity).events, |world| {
            let mut events = Vec::new();
            // 折叠的模型调用无论成败都记一条 Observer 事件：回退启发式后
            // 折叠仍成功，故据调用报告而非折叠结果计量。归因到该智能体
            // 实际使用的提供方，而非世界默认。
            if let Some(call) = call {
                let (provider, model) = service
                    .map(|service| (service.provider_id(), service.model()))
                    .unwrap_or_default();
                events.push(EventKind::Model {
                    provider,
                    model,
                    input_tokens: call.input_tokens,
                    output_tokens: call.output_tokens,
                    failed: call.failed,
                });
            }
            if let Ok(summary) = result
                && let Some(agent) = world.get_mut::<ReactAgent>(entity)
                && agent.task_id == task.id
                && agent.spend.turns == turn
                && agent.awaits_model()
            {
                agent.conversation = window;
                if summary.is_some() {
                    tracing::debug!(%entity, "folded a long conversation");
                }
            }
            if let Some(observer) = world.resource_mut::<Observer>() {
                for event in events {
                    observer.record(event);
                }
            }
        })
        .await;
}
