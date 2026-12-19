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
        world: &crate::World,
        call: &ToolCall,
        approval: Option<&ApprovalRequest>,
        require_intent: bool,
    ) -> Result<Option<ToolOutcome>, AgentError> {
        let Some(agent) = world.get::<ReactAgent>(self.ctx.agent) else {
            return Ok(Some(ToolOutcome::refused("agent no longer exists")));
        };
        if agent
            .workflow
            .as_ref()
            .is_some_and(|run| run.proposal().is_some())
            && !self.registry.is_readonly(&call.name)
        {
            return Ok(Some(ToolOutcome::refused(
                "workflow requires a read-only tool",
            )));
        }
        if require_intent && !agent.effect_pending {
            return Ok(Some(ToolOutcome::refused("tool intent no longer current")));
        }
        // 名称和描述符相同也可能是新实现。排队和落盘期间的撤销必须对本次调用生效。
        let current = world
            .resource::<ToolRegistry>()
            .and_then(|tools| tools.get(&call.name));
        if !self
            .registry
            .get(&call.name)
            .zip(current)
            .is_some_and(|(planned, live)| Arc::ptr_eq(planned, live))
        {
            return Ok(Some(ToolOutcome::refused("tool was removed or replaced")));
        }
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
            if agent.awaiting() != Some(expected) {
                return Ok(Some(ToolOutcome::refused("pending tool call changed")));
            }
            let original = agent.awaiting.as_ref().and_then(ParkedApproval::tool);
            if !original
                .zip(current)
                .is_some_and(|(original, live)| original.ptr_eq(&Arc::downgrade(live)))
            {
                return Ok(Some(ToolOutcome::refused(
                    "tool was replaced during approval",
                )));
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
        let access = agent_access(self.ctx.agent);
        let guard_effect = approval.is_some()
            || self.registry.requires_approval(&call.name)
            || !self.registry.is_readonly(&call.name);
        let denied = if guard_effect {
            self.world
                .with_existing(&access.begin_effect, |world| {
                    let denied = self.recheck(world, call, approval, false)?;
                    if denied.is_none() {
                        // 复核和锁定决定在同一次组件写入内完成。
                        let agent = world
                            .get_mut::<ReactAgent>(self.ctx.agent)
                            .expect("verified agent");
                        agent.effect_pending = true;
                        if let Some(node) = agent.graph_node.clone()
                            && let Some(graph) = world.resource::<TaskGraph>()
                        {
                            graph.set_effect_pending(&node, self.ctx.agent, self.task_id, true);
                        }
                    }
                    Ok::<_, AgentError>(denied)
                })
                .await?
        } else {
            self.world
                .with_access(&access.check_tool, |world| {
                    self.recheck(world, call, None, false)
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
                .with_access(&access.check_tool, |world| {
                    self.recheck(world, call, approval, true)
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
        decision: Option<(&ParkedApproval, &Decision)>,
        outcomes: &mut [Option<ToolOutcome>],
    ) -> Result<Option<ParkedApproval>, AgentError> {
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
            } else if index > 0
                && decision
                    .is_some_and(|(pending, _)| !pending.matches_tool(&self.registry, &call.name))
            {
                Some("tool was removed or replaced during approval".to_owned())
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
                        return Ok(Some(ParkedApproval::new(
                            request,
                            &self.registry,
                            decision.map(|(prior, _)| prior),
                        )));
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
                    .invoke(call, manual.map(|(pending, _)| &pending.request))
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
