use super::mcp::Invocation;
use super::*;
use xihe_ecs_agent::{ToolOutcome, agent_llm::ToolCall, agent_skill::workflow::Route};

use xihe_ecs_agent::agent_llm::{GenerationResponse, ToolDescriptor};

/// Both direct commands and provider batches use the same authorization and accounting.
pub(super) trait ExecuteTools {
    async fn direct(&mut self, tools: &Toolbox, call: &ToolCall, steps: &mut Steps) -> Result<()>;
    async fn batch(
        &mut self,
        tools: &mut Toolbox,
        steps: &mut Steps,
        request: &mut GenerationRequest,
        result: GenerationResponse,
        discovery: &mut Option<ToolDescriptor>,
    ) -> Result<()>;
}
impl ExecuteTools for Job {
    async fn direct(&mut self, tools: &Toolbox, call: &ToolCall, steps: &mut Steps) -> Result<()> {
        let result = self.invoke(tools, call, steps).await?;
        if result.failed() {
            return Err(result.output["error"]
                .as_str()
                .unwrap_or("直调工具执行失败")
                .to_string());
        }
        let output = result.output;
        let answer = output
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| output.to_string());
        if answer.len() > 96000 {
            return Err("工具输出超过 96 KB".into());
        }
        self.progress.lock().unwrap().answer = answer;
        Ok(())
    }

    async fn batch(
        &mut self,
        tools: &mut Toolbox,
        steps: &mut Steps,
        request: &mut GenerationRequest,
        result: GenerationResponse,
        discovery: &mut Option<ToolDescriptor>,
    ) -> Result<()> {
        steps
            .budget
            .start_batch(tools, request, &result.tool_calls, steps.chained())?;
        request.messages.push(
            ChatMessage::assistant(result.content).with_tool_calls(result.tool_calls.clone()),
        );
        let delegated = result.tool_calls.iter().any(|call| {
            matches!(
                tools.agent_tools.get(&call.name),
                Some(crate::extensions::AgentTool::Delegate)
            )
        });
        for call in result.tool_calls {
            let result = self.invoke(tools, &call, steps).await?;
            if matches!(result.state, ToolState::Interrupted | ToolState::Skipped) {
                if steps.chained() {
                    return Err("已中断".into());
                }
                tools.clear_mention_hint(request);
            }
            if result.failed() && steps.chained() {
                return Err(format!(
                    "工具 {} 被拒绝或执行失败，后续技能未执行",
                    call.name
                ));
            }
            request
                .messages
                .push(ChatMessage::tool_result(call.id, result.output));
        }
        // After trying the named peers the model can find additional help
        // or recover if a peer became unavailable during this turn.
        if delegated && let Some(list) = discovery.take() {
            request.tools.push(list.clone());
            tools.descriptors.push(list);
        }
        Ok(())
    }
}

impl Job {
    async fn invoke(
        &mut self,
        tools: &Toolbox,
        call: &ToolCall,
        steps: &mut Steps,
    ) -> Result<Invocation> {
        if call.name != "read_skill_file" || call.arguments.get("additional_paths").is_none() {
            return self.invoke_one(tools, call, steps).await;
        }
        let (mut run, count) = tools.read_plan(call)?;
        if steps.budget.check_calls(count).is_err() {
            return Err("剩余工具次数不足，未开始批量读取".into());
        }
        self.trace(RunEvent::Workflow { count });
        let mut values = Vec::with_capacity(count);
        while let Some(next) = run.proposal().cloned() {
            let result = self.invoke_one(tools, &next, steps).await?;
            if result.failed() {
                return Ok(result);
            }
            let outcome = ToolOutcome::ok(result.output, "已读取");
            if !run.observe(&next, &outcome) {
                return Err("读取结果与步骤不匹配".into());
            }
            values.push(outcome.payload);
        }
        if run.route() != Route::Passed {
            return Err("资料读取未完成".into());
        }
        let batch = Invocation::executed(Ok(Value::Array(values)));
        if batch.failed() {
            return Err("批量读取结果超过 96 KB，请减少文件数量".into());
        }
        Ok(batch)
    }
}
