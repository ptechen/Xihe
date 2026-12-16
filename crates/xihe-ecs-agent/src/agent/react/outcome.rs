use super::*;
pub(super) async fn apply(
    ctx: SystemContext,
    task: TaskKey,
    outcome: Outcome,
    timeout: Option<Duration>,
    partial: Option<BatchProgress>,
) -> bool {
    let expected_turn = match &outcome {
        Outcome::Answered { turn, .. }
        | Outcome::Repaired { turn, .. }
        | Outcome::Acted { turn, .. }
        | Outcome::Observed { turn, .. } => *turn,
        Outcome::Failed { .. } => usize::MAX,
    };
    let entity = outcome_entity(&outcome);
    ctx.world
        .with_access(&agent_access(entity).writeback, move |world| {
            let world_service = world
                .get::<ReactAgent>(entity)
                .and_then(|agent| {
                    world
                        .resource::<ExecutionPool>()?
                        .service(agent.model.as_deref())
                })
                .or_else(|| LlmService::from_world(world));
            let journal = if matches!(outcome, Outcome::Failed { .. }) {
                world.resource::<Journal>().cloned()
            } else {
                None
            };
            let Some(agent) = world.get_mut::<ReactAgent>(entity) else {
                tracing::debug!(%entity, "the agent the step was planned for is gone");
                return false;
            };
            // 任务切换会将轮数归零。旧计时器和在途结果必须同时匹配任务身份。
            if agent.task_id != task.id {
                return false;
            }
            if let Some(batch) = &partial
                && (agent.turns() != batch.turn
                    || (batch.response.is_some() && !agent.awaits_model())
                    || (batch.response.is_none() && agent.awaiting.is_none()))
            {
                return false;
            }
            if let Some(limit) = timeout
                && (agent.guardrails.time_limit() != Some(limit) || agent.elapsed() < limit)
            {
                return false;
            }
            if outcome_turns(&outcome) && agent.spend.turns != expected_turn {
                tracing::debug!(
                    %entity,
                    expected_turn,
                    actual = agent.spend.turns,
                    "stale step dropped"
                );
                return false;
            }
            let service = agent.service.clone().or(world_service);
            let provider = service
                .as_ref()
                .map(|service| service.provider_id())
                .unwrap_or_default();
            let default_model = service
                .as_ref()
                .map(|service| service.model())
                .unwrap_or_default();
            let old_status = agent.status;
            let mut events = Vec::new();
            let wrote = match outcome {
                Outcome::Answered {
                    response, parsed, ..
                } => {
                    if !agent.awaits_model() {
                        return false;
                    }
                    agent.record_response(&response);
                    events.push(model_event(&provider, &response, false));
                    let content = answer_text(&response);
                    match parsed {
                        Some(value) => agent.finish_parsed(content, value),
                        None => agent.finish_text(content),
                    }
                    true
                }
                Outcome::Repaired {
                    response, repair, ..
                } => {
                    if !agent.awaits_model() {
                        return false;
                    }
                    agent.record_response(&response);
                    events.push(model_event(&provider, &response, false));
                    agent.repairs_left = agent.repairs_left.saturating_sub(1);
                    agent.conversation.push_user(repair);
                    true
                }
                Outcome::Acted {
                    response,
                    results,
                    refused,
                    parked,
                    ..
                } => {
                    if !agent.awaits_model() {
                        return false;
                    }
                    agent.record_response(&response);
                    events.push(model_event(&provider, &response, false));
                    agent.spend.denied += refused;
                    for (call, outcome) in &results {
                        record_tool(agent, &mut events, call, outcome);
                    }
                    if let Some(request) = parked {
                        agent.park(request);
                    }
                    true
                }
                Outcome::Observed {
                    results,
                    refused,
                    parked,
                    ..
                } => {
                    if agent.status != AgentStatus::AwaitingApproval {
                        return false;
                    }
                    agent.spend.denied += refused;
                    for (call, outcome) in &results {
                        record_tool(agent, &mut events, call, outcome);
                    }
                    match parked {
                        Some(request) => agent.park(request),
                        None => {
                            agent.status = AgentStatus::Working;
                            agent.awaiting = None;
                            agent.decision = None;
                        }
                    }
                    true
                }
                Outcome::Failed { error, .. } => {
                    if !agent.status.is_open() || agent.status == AgentStatus::Idle {
                        return false;
                    }
                    if error.kind() == "provider" {
                        events.push(EventKind::Model {
                            provider: provider.clone(),
                            model: agent.model.clone().unwrap_or(default_model),
                            input_tokens: 0,
                            output_tokens: 0,
                            failed: true,
                        });
                    }
                    agent.discard_pending(journal.as_ref());
                    if let Some(batch) = partial {
                        record_partial(agent, &mut events, &provider, batch);
                    }
                    agent.fail(&error);
                    true
                }
            };
            agent.effect_pending = false;
            if wrote && agent.status != old_status {
                events.push(EventKind::Agent {
                    name: agent.name().to_string(),
                    status: agent.status.as_str().to_string(),
                });
            }
            let again = agent.awaits_model() || agent.has_decision();
            if let Some(observer) = world.resource_mut::<Observer>() {
                for event in events {
                    observer.record(event);
                }
            }
            wrote && again
        })
        .await
}

fn record_tool(
    agent: &mut ReactAgent,
    events: &mut Vec<EventKind>,
    call: &ToolCall,
    outcome: &ToolOutcome,
) {
    events.push(if outcome.is_refused() {
        EventKind::Refused {
            name: call.name.clone(),
            reason: outcome.text.clone(),
        }
    } else {
        EventKind::Tool {
            name: call.name.clone(),
            ok: outcome.ok,
        }
    });
    agent.record_tool_result(call, outcome);
}

// 只更新本地账目与对话，不把未完成批次提交给回放日志。
fn record_partial(
    agent: &mut ReactAgent,
    events: &mut Vec<EventKind>,
    provider: &str,
    batch: BatchProgress,
) {
    let calls = if let Some(response) = batch.response {
        agent.record_response(&response);
        events.push(model_event(provider, &response, false));
        response.tool_calls
    } else {
        // 恢复审批时，模型响应和此前已完成的调用已经在挂起时入账。
        let pending = agent.awaiting.take().expect("verified pending approval");
        std::iter::once(pending.call)
            .chain(pending.remaining)
            .collect()
    };
    for (call, result) in calls.into_iter().zip(batch.outcomes) {
        if let Some(outcome) = result {
            if outcome.is_refused() {
                agent.spend.record_denial();
            }
            record_tool(agent, events, &call, &outcome);
        } else {
            agent.record_missing_tool(call);
        }
    }
}

fn model_event(provider: &str, response: &GenerationResponse, failed: bool) -> EventKind {
    EventKind::Model {
        provider: provider.to_string(),
        model: response.model.clone(),
        input_tokens: response.usage.prompt_tokens,
        output_tokens: response.usage.completion_tokens,
        failed,
    }
}
