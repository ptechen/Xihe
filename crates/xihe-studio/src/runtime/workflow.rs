use super::mcp::Invocation;
use super::*;
use xihe_ecs_agent::{ToolOutcome, agent_llm::ToolCall, agent_skill::workflow::Route};

impl Job {
    pub(super) async fn invoke(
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
