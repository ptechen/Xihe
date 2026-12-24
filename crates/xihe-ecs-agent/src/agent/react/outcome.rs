use super::*;
pub(super) async fn apply(
    ctx: &ReactFrame,
    task: TaskKey,
    outcome: Outcome,
    timeout: Option<Duration>,
    partial: Option<BatchProgress>,
    replay: Option<bool>,
) -> bool {
    let expected_turn = match &outcome {
        Outcome::Answered { turn, .. }
        | Outcome::Repaired { turn, .. }
        | Outcome::Acted { turn, .. }
        | Outcome::Observed { turn, .. } => *turn,
        Outcome::Failed { .. } => usize::MAX,
    };
    let entity = outcome_entity(&outcome);
    let access = agent_access(entity);
    let commits_tools = matches!(outcome, Outcome::Acted { .. } | Outcome::Observed { .. });
    let access = if commits_tools {
        &access.commit_effect
    } else {
        &access.writeback
    };
    ctx.world
        .with_existing(access, move |world| {
            let journal = world.resource::<Journal>().cloned();
            let Some(agent) = world.get::<ReactAgent>(entity) else {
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
            if let Some(journal) = &journal {
                journal.finish_generation(entity, task.id);
            }
            // 与组件一起提交审批结果，避免快照取到尚未推进的审批和已经删除的日志。
            let outcome = if let Outcome::Observed {
                results,
                refused,
                parked,
                ..
            } = &outcome
                && let Some(journal) = &journal
                && let Some(request) = agent.awaiting()
                && let Err(error) = commit_approval(
                    journal,
                    &agent.correlation_name(),
                    request,
                    results,
                    *refused,
                    parked.as_ref().map(|pending| &pending.request),
                ) {
                Outcome::Failed { entity, error }
            } else {
                outcome
            };
            let service = agent.service_for(
                world.resource::<ExecutionPool>(),
                world.resource::<LlmService>(),
            );
            let provider = service
                .as_ref()
                .map(|service| service.provider_id())
                .unwrap_or_default();
            let default_model = service
                .as_ref()
                .map(|service| service.model())
                .unwrap_or_default();
            let old_status = agent.status;
            let valid = match &outcome {
                Outcome::Observed { .. } => old_status == AgentStatus::AwaitingApproval,
                Outcome::Failed { .. } => old_status.is_open() && old_status != AgentStatus::Idle,
                _ => agent.awaits_model(),
            };
            if !valid {
                return false;
            }
            if let Some(learning) = world.get_mut::<Learning>(entity) {
                let results = match &outcome {
                    Outcome::Acted { results, .. } | Outcome::Observed { results, .. } => {
                        results.as_slice()
                    }
                    _ => &[],
                };
                let reused = matches!(outcome, Outcome::Acted { reused: true, .. });
                // 排队期间可能切换服务。没有执行到生成或审批时，按写回时的路由判断。
                let replay =
                    replay.unwrap_or_else(|| service.as_ref().is_some_and(LlmService::is_replay));
                learning.observe(task.id, replay || reused, results);
            }
            let agent = world
                .get_mut::<ReactAgent>(entity)
                .expect("validated agent");
            let mut events = Vec::new();
            match outcome {
                Outcome::Answered {
                    response, parsed, ..
                } => {
                    agent.record_response(&response);
                    events.push(model_event(&provider, &response, false));
                    let content = answer_text(&response);
                    match parsed {
                        Some(value) => agent.finish_parsed(content, value),
                        None => agent.finish_text(content),
                    }
                }
                Outcome::Repaired {
                    response, repair, ..
                } => {
                    agent.record_response(&response);
                    events.push(model_event(&provider, &response, false));
                    agent.repairs_left = agent.repairs_left.saturating_sub(1);
                    agent.conversation.push_user(repair);
                }
                Outcome::Acted {
                    response,
                    results,
                    refused,
                    parked,
                    ..
                } => {
                    agent.record_response(&response);
                    events.push(model_event(&provider, &response, false));
                    agent.spend.denied += refused;
                    for (call, outcome) in &results {
                        record_tool(agent, &mut events, call, outcome);
                    }
                    if let Some(request) = parked {
                        agent.park(request);
                    }
                }
                Outcome::Observed {
                    results,
                    refused,
                    parked,
                    ..
                } => {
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
                            agent.flush_input();
                        }
                    }
                }
                Outcome::Failed { error, .. } => {
                    let provider_failed = error.kind() == "provider";
                    if provider_failed && partial.is_none() {
                        events.push(EventKind::Model {
                            provider: provider.clone(),
                            model: agent.model.clone().unwrap_or(default_model),
                            input_tokens: 0,
                            output_tokens: 0,
                            failed: true,
                        });
                    }
                    if let Some(batch) = partial {
                        // 恢复批次入账时会取走审批请求，须先用它清除挂起日志。
                        agent.discard_pending(journal.as_ref());
                        // 参数或文本不完整时仍按实结算，本轮模型调用记为失败。
                        let failed = provider_failed || matches!(error, AgentError::Output { .. });
                        record_partial(agent, &mut events, &provider, batch, failed);
                    }
                    agent.fail_pending(error, journal.as_ref());
                }
            }
            // 失败和取消不解除任务图的保护，组件可能在下一次采集前已被回收。
            let completed = if commits_tools && agent.effect_pending {
                agent.graph_node.clone()
            } else {
                None
            };
            agent.effect_pending = false;
            if agent.status != old_status {
                events.push(EventKind::Agent {
                    name: agent.name().to_string(),
                    status: agent.status.as_str().to_string(),
                });
            }
            let again = agent.awaits_model() || agent.has_decision();
            if let Some(node) = completed
                && let Some(graph) = world.resource::<TaskGraph>()
            {
                graph.set_effect_pending(&node, entity, task.id, false);
            }
            ctx.emit(events);
            again
        })
        .await
}

fn commit_approval(
    journal: &Journal,
    session: &str,
    approval: &ApprovalRequest,
    results: &[(ToolCall, ToolOutcome)],
    refused: usize,
    parked: Option<&ApprovalRequest>,
) -> Result<(), AgentError> {
    let turn = approval.turn as usize;
    let key = approval_key(session, turn, &approval.call.id);
    let Some((request, mut done, base_refused)) = journal.take_pending(&key) else {
        return Ok(());
    };
    done.extend_from_slice(results);
    let total = base_refused + refused;
    if let Some(next) = parked {
        journal.record_pending(
            approval_key(session, turn, &next.call.id),
            request,
            done,
            total,
        );
        Ok(())
    } else {
        journal.record_tools(&request, done, total)
    }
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
    provider_failed: bool,
) {
    let calls = if let Some(response) = batch.response {
        agent.record_response(&response);
        events.push(model_event(provider, &response, provider_failed));
        response.tool_calls
    } else {
        // 恢复审批时，模型响应和此前已完成的调用已经在挂起时入账。
        let pending = agent
            .awaiting
            .take()
            .expect("verified pending approval")
            .request;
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
