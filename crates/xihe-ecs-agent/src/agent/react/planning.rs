use super::*;
/// 为单个智能体收集下一步。只在读取状态时持有锁。
pub(super) async fn plan_one(
    ctx: &SystemContext,
    task: TaskKey,
    approver: Option<Arc<dyn Approver>>,
    stream_sink: Option<StreamSink>,
    pool: &ExecutionPool,
) -> Option<Step> {
    let entity = task.entity;
    ctx.world
        .with_access(&agent_access(entity).planning, |world| {
            let agent = world
                .get::<ReactAgent>(entity)
                .filter(|agent| agent.task_id == task.id)?;
            let turn = agent.spend.turns;
            if !agent.has_decision() && !agent.awaits_model() {
                return None;
            }
            if agent.effect_pending {
                return Some(Step::Fail {
                    entity,
                    error: interrupted_tool(),
                });
            }
            let journal = world.resource::<Journal>().cloned();
            let calls = Calls {
                world: ctx.world.clone(),
                task_id: task.id,
                #[cfg(feature = "persist")]
                effect_barriers: ctx.effect_barriers.clone(),
                #[cfg(feature = "persist")]
                recorded: tokio::sync::OnceCell::new(),
                registry: world
                    .resource::<ToolRegistry>()
                    .cloned()
                    .unwrap_or_default(),
                ctx: tool_context(entity, agent, world.resource::<MemoryService>()),
                limits: agent.guardrails.clone(),
                spent: agent.spend.tool_calls,
                pool: pool.clone(),
                approver,
            };
            if let (Some(request), Some(decision)) = (&agent.awaiting, &agent.decision) {
                return Some(Step::Resume(Box::new(Resume {
                    entity,
                    correlation_name: agent.correlation_name(),
                    turn,
                    request: request.clone(),
                    decision: decision.clone(),
                    calls,
                    journal,
                })));
            }
            if let Err(error) = agent.guardrails.check(&agent.spend, agent.elapsed()) {
                return Some(Step::Fail { entity, error });
            }
            let Some(service) = agent.resolve_service(world, pool) else {
                return Some(Step::Fail {
                    entity,
                    error: AgentError::config(
                        "no LlmService for the agent to ask: neither its own nor a world default",
                    ),
                });
            };
            let descriptors = agent.guardrails.filter_tools(calls.registry.descriptors());
            Some(Step::Generate(Box::new(Generation {
                entity,
                turn,
                client: service.shared(),
                request: agent
                    .build_request(descriptors)
                    .with_correlation(agent.correlation_name(), turn),
                calls,
                format: agent.format.clone(),
                repairs_left: agent.repairs_left,
                stream_sink,
                journal,
            })))
        })
        .await
}
