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
            // 已执行的写入在上方由 effect_pending 拦截。人工审批已提交，必须保留。
            if agent.awaits_model()
                && let Some(journal) = &journal
            {
                journal.discard_cancelled(entity, task.id);
            }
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
            let service = agent.resolve_service(world, pool);
            if let (Some(approval), Some(decision)) = (&agent.awaiting, &agent.decision) {
                let request = &approval.request;
                if request.agent != entity {
                    return Some(Step::Fail {
                        entity,
                        error: AgentError::config("approval belongs to a different entity"),
                    });
                }
                // 恢复时可以重新绑定服务。即使审批发生在切换前，回放也绝不能调用真实工具。
                let replay = service.as_ref().and_then(|service| {
                    crate::agent::ReplayProvider::source(service.shared().provider().as_ref())
                        .cloned()
                });
                let replay = if let Some(source) = replay {
                    let key = approval_key(
                        &agent.correlation_name(),
                        request.turn as usize,
                        &request.call.id,
                    );
                    let Some(pending) = journal.as_ref().and_then(|j| j.pending_approval(&key))
                    else {
                        return Some(Step::Fail {
                            entity,
                            error: AgentError::config("missing pending request for replay"),
                        });
                    };
                    Some((source, pending))
                } else {
                    None
                };
                return Some(Step::Resume(Box::new(Resume {
                    entity,
                    turn,
                    pending: approval.clone(),
                    decision: decision.clone(),
                    replay,
                    calls,
                })));
            }
            if let Err(error) = agent.guardrails.check(&agent.spend, agent.elapsed()) {
                return Some(Step::Fail { entity, error });
            }
            let Some(service) = service else {
                return Some(Step::Fail {
                    entity,
                    error: AgentError::config(
                        "no LlmService for the agent to ask: neither its own nor a world default",
                    ),
                });
            };
            let descriptors = agent.guardrails.filter_tools(calls.registry.descriptors());
            let mut request = agent
                .build_request(descriptors)
                .with_correlation(agent.correlation_name(), turn);
            let mut guidance = None;
            if let Some(learning) = world.get::<Learning>(entity)
                && let Some(sequence) = learning.sequence(task.id)
            {
                if !service.is_replay()
                    && !agent
                        .workflow
                        .as_ref()
                        .is_some_and(|w| w.proposal().is_some())
                {
                    learning.apply_context(task.id, &mut request);
                }
                if let Some(source) =
                    crate::agent::ReplayProvider::source(service.client().provider().as_ref())
                {
                    // 回放不产生验收证据，因此逐轮使用实际录下的提示，不根据当前状态猜测。
                    if let Some(text) = source.guidance(&request, sequence) {
                        Learning::apply_advice(&mut request, &text);
                    }
                } else if let Some(text) = learning.advice(turn, &request) {
                    guidance = journal.as_ref().map(|_| {
                        crate::agent::replay::Guidance::new(&request, sequence, text.clone())
                    });
                    Learning::apply_advice(&mut request, &text);
                }
            }
            let mut scripted = None;
            if !service.is_replay()
                && let Some(run) = &agent.workflow
            {
                if run.route() == crate::agent_skill::workflow::Route::Failed {
                    return Some(Step::Fail {
                        entity,
                        error: AgentError::config("verified workflow stopped"),
                    });
                }
                if let Some(call) = run.proposal() {
                    if !calls.registry.is_readonly(&call.name)
                        || !request.tools.iter().any(|d| d.name == call.name)
                    {
                        return Some(Step::Fail {
                            entity,
                            error: AgentError::config("workflow tool no longer allowed"),
                        });
                    }
                    scripted = Some(call.clone());
                }
            }
            Some(Step::Generate(Box::new(Generation {
                scripted,
                entity,
                turn,
                client: service.shared(),
                request,
                guidance,
                calls,
                format: agent.format.clone(),
                repairs_left: agent.repairs_left,
                stream_sink,
                journal,
            })))
        })
        .await
}
