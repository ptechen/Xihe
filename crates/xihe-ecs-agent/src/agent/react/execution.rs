//! 模型直调、并行只读调用和人工审批恢复共用的策略边界。
use super::*;

// 槽位按请求排序，只读并行调用即使乱序完成，超时后也能准确区分已完成与缺失的结果。
pub(super) struct BatchProgress {
    pub turn: usize,
    pub response: Option<Box<GenerationResponse>>,
    pub outcomes: Vec<Option<ToolOutcome>>,
}

impl BatchProgress {
    pub fn new(turn: usize, response: Option<Box<GenerationResponse>>, count: usize) -> Self {
        Self {
            turn,
            response,
            outcomes: vec![None; count],
        }
    }

    pub fn results(&mut self, calls: &[ToolCall]) -> (Vec<(ToolCall, ToolOutcome)>, usize) {
        let results: Vec<_> = calls
            .iter()
            .zip(self.outcomes.drain(..))
            .map_while(|(call, result)| result.map(|outcome| (call.clone(), outcome)))
            .collect();
        let refused = results
            .iter()
            .filter(|(_, result)| result.is_refused())
            .count();
        (results, refused)
    }
}

pub(super) struct Calls {
    pub registry: ToolRegistry,
    pub world: crate::WorldHandle,
    pub task_id: u64,
    #[cfg(feature = "persist")]
    pub effect_barriers: Arc<[crate::ecs_schedule::system::EffectBarrier]>,
    #[cfg(feature = "persist")]
    pub recorded: tokio::sync::OnceCell<()>,
    pub ctx: ToolContext,
    pub limits: Guardrails,
    pub spent: usize,
    pub pool: ExecutionPool,
    pub approver: Option<Arc<dyn Approver>>,
}

impl Calls {
    fn check(&self, call: &ToolCall) -> Result<(), String> {
        self.limits
            .check_tool(&call.name)
            .map_err(|e| e.to_string())?;
        if !self.registry.contains(&call.name) {
            return Err(format!("unknown tool `{}`", call.name));
        }
        let problems = self.registry.validate(call);
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        Ok(())
    }

    // 工具名额和组件分片访问都可能排队。以即将执行时的状态和墙钟为准。
    fn recheck(
        &self,
        agent: &ReactAgent,
        approval: Option<&ApprovalRequest>,
    ) -> Result<Option<ToolOutcome>, AgentError> {
        if agent.task_id != self.task_id
            || agent.turns() as u64 != self.ctx.turn
            || !(agent.awaits_model() || agent.has_decision())
            || agent.guardrails != self.limits
        {
            return Ok(Some(ToolOutcome::refused(
                "agent or permissions changed during execution",
            )));
        }
        if let Some(expected) = approval {
            if agent.awaiting.as_ref() != Some(expected) {
                return Ok(Some(ToolOutcome::refused("pending tool call changed")));
            }
            match &agent.decision {
                Some(Decision::Approved) => {}
                Some(rejection) => {
                    return Ok(Some(ToolOutcome::refused(rejection.transcript_text())));
                }
                None => return Ok(Some(ToolOutcome::refused("approval withdrawn"))),
            }
        }
        self.limits.check_time(agent.elapsed())?;
        Ok(None)
    }

    async fn invoke(
        &self,
        call: &ToolCall,
        approval: Option<&ApprovalRequest>,
    ) -> Result<ToolOutcome, AgentError> {
        let _slot = self.pool.tool().await;
        let guard_effect = approval.is_some()
            || self.registry.requires_approval(&call.name)
            || !self.registry.is_readonly(&call.name);
        let denied = if guard_effect {
            self.world
                .with_component_mut::<ReactAgent, _>(self.ctx.agent, |agent| {
                    let Some(agent) = agent else {
                        return Ok(Some(ToolOutcome::refused("agent no longer exists")));
                    };
                    let denied = self.recheck(agent, approval)?;
                    if denied.is_none() {
                        // 复核和锁定决定在同一次组件写入内完成。
                        agent.effect_pending = true;
                    }
                    Ok::<_, AgentError>(denied)
                })
                .await?
        } else {
            self.world
                .with_component::<ReactAgent, _>(self.ctx.agent, |agent| match agent {
                    Some(agent) => self.recheck(agent, None),
                    None => Ok(Some(ToolOutcome::refused("agent no longer exists"))),
                })
                .await?
        };
        if let Some(denied) = denied {
            return Ok(denied);
        }
        #[cfg(feature = "persist")]
        if guard_effect && !self.effect_barriers.is_empty() {
            // 同一批工具只在整批写回时解除标记。首次调用前确保落盘，后续调用仍逐个复核权限。
            self.recorded
                .get_or_try_init(|| async {
                    for sink in self.effect_barriers.iter() {
                        sink.record(&self.world, self.ctx.agent, self.task_id)
                            .await
                            .map_err(|error| AgentError::tool(&call.name, error))?;
                    }
                    Ok::<(), AgentError>(())
                })
                .await?;
            // 写盘可以跨越超时、撤销或实体回收，重新检查调用条件。
            let denied = self
                .world
                .with_component::<ReactAgent, _>(self.ctx.agent, |agent| match agent {
                    Some(agent) if agent.effect_pending => self.recheck(agent, approval),
                    _ => Ok(Some(ToolOutcome::refused("tool intent no longer current"))),
                })
                .await?;
            if let Some(denied) = denied {
                return Ok(denied);
            }
        }
        Ok(match self.registry.execute(&self.ctx, call).await {
            // refused 是执行器的保留标记。工具自身返回的错误仍须消耗调用预算。
            Ok(outcome) if outcome.is_refused() => ToolOutcome::error(outcome.text),
            Ok(outcome) => outcome,
            Err(error) => ToolOutcome::refused(error.to_string()),
        })
    }

    /// 只有首个调用可以使用已保存的人工决定，余下的各自重新审批。
    pub(super) async fn run(
        &self,
        turn: usize,
        calls: &[ToolCall],
        decision: Option<(&ApprovalRequest, &Decision)>,
        outcomes: &mut [Option<ToolOutcome>],
    ) -> Result<Option<ApprovalRequest>, AgentError> {
        let room = match self.limits.max_tool_calls {
            0 => usize::MAX,
            limit => limit.saturating_sub(self.spent),
        };
        if decision.is_none()
            && calls.len() > 1
            && calls.len() <= room
            && calls.iter().all(|call| {
                self.check(call).is_ok()
                    && self.registry.is_readonly(&call.name)
                    && !self.registry.requires_approval(&call.name)
            })
        {
            let mut pending = futures::stream::iter(0..calls.len())
                .map(|index| async move { (index, self.invoke(&calls[index], None).await) })
                .buffer_unordered(self.pool.tool_limit.min(calls.len()));
            while let Some((index, result)) = pending.next().await {
                outcomes[index] = Some(result?);
            }
            return Ok(None);
        }
        let mut ran = 0;
        for (index, call) in calls.iter().enumerate() {
            let manual = decision.filter(|_| index == 0);
            let mut reject = if ran >= room {
                Some(format!(
                    "`{}` was not run: this task has used its tool-call budget",
                    call.name
                ))
            } else {
                self.check(call).err()
            };
            if reject.is_none() {
                if let Some((_, d)) = manual {
                    if !d.is_approved() {
                        reject = Some(d.transcript_text());
                    }
                } else if self.registry.requires_approval(&call.name) {
                    let request = ApprovalRequest::new(
                        self.ctx.agent,
                        turn as u64,
                        call,
                        calls[index + 1..].to_vec(),
                    );
                    let Some(approver) = &self.approver else {
                        return Ok(Some(request));
                    };
                    let d = approver.decide(&request).await;
                    if !d.is_approved() {
                        reject = Some(d.transcript_text());
                    }
                }
            }
            let outcome = if let Some(reason) = reject {
                ToolOutcome::refused(reason)
            } else {
                let outcome = self
                    .invoke(call, manual.map(|(request, _)| request))
                    .await?;
                if !outcome.is_refused() {
                    ran += 1;
                }
                outcome
            };
            outcomes[index] = Some(outcome);
        }
        Ok(None)
    }
}
