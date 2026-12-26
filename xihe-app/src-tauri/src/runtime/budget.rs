//! A file task may need a separate exchange per document. Extend its budget
//! only while it actually uses built-in file tools, regardless of plugin names.
use super::*;
use xihe_ecs_agent::agent_llm::ToolCall;

const STANDARD_ROUNDS: usize = 8;
const STANDARD_CALLS: usize = 12;
const FILE_ROUNDS: usize = 24;
const FILE_CALLS: usize = 32;

#[derive(Default)]
pub(super) struct Budget {
    rounds: usize,
    calls: usize,
    files_only: bool,
}

impl Budget {
    pub(super) fn check_round(&self) -> Result<()> {
        let limit = if self.files_only {
            FILE_ROUNDS
        } else {
            STANDARD_ROUNDS
        };
        if self.rounds >= limit {
            return Err("本轮推理已达上限".into());
        }
        Ok(())
    }

    pub(super) fn start_round(
        &mut self,
        tools: &Toolbox,
        request: &mut GenerationRequest,
    ) -> Result<()> {
        self.check_round()?;
        self.rounds += 1;
        if !self.files_only {
            return Ok(());
        }
        if self.rounds == FILE_ROUNDS || self.calls == FILE_CALLS {
            // Leave one response for the results of the last permitted batch.
            if !request.tools.is_empty() {
                request.tools.clear();
                request.messages[0].content.push_str(
                    "\n本次文件工具调用已结束。请根据实际返回结果，直接说明已完成和未完成的操作。不得声称未执行的操作已成功。"
                );
            }
        } else if self.rounds > STANDARD_ROUNDS || self.calls >= STANDARD_CALLS {
            request
                .tools
                .retain(|t| tools.local_tools.contains_key(&t.name));
        }
        Ok(())
    }

    pub(super) fn start_batch(
        &mut self,
        tools: &Toolbox,
        request: &GenerationRequest,
        calls: &[ToolCall],
        chained: bool,
    ) -> Result<()> {
        if request.tools.is_empty() {
            return Err("纯文本对话收到意外的工具调用".into());
        }
        let files = !chained
            && (self.calls == 0 || self.files_only)
            && calls.iter().all(|c| {
                tools.local_tools.contains_key(&c.name)
                    && request.tools.iter().any(|t| t.name == c.name)
            });
        // Providers can still return calls for tools no longer advertised.
        if !files && self.rounds > STANDARD_ROUNDS {
            return Err("达到工具调用轮次上限".into());
        }
        self.files_only = files;
        // Reject an oversized batch before its first write or other side effect.
        self.check_calls(calls.len())
    }

    pub(super) fn check_calls(&self, count: usize) -> Result<()> {
        let limit = if self.files_only {
            FILE_CALLS
        } else {
            STANDARD_CALLS
        };
        if self.calls + count > limit {
            return Err("本轮工具调用已达上限".into());
        }
        Ok(())
    }

    pub(super) fn record_call(&mut self) -> Result<()> {
        self.check_calls(1)?;
        self.calls += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xihe_ecs_agent::agent_llm::ToolDescriptor;

    fn fixture() -> (Toolbox, GenerationRequest) {
        let mut tools = Toolbox::default();
        // Plugin "write" owns the short name, so only xihe_write is local.
        tools
            .local_tools
            .insert("xihe_write".into(), "write".into());
        tools.descriptors = ["xihe_write", "write"]
            .map(|n| ToolDescriptor::new(n, n))
            .to_vec();
        let request = GenerationRequest::new("test")
            .with_system("test")
            .with_user("work")
            .with_tools(tools.descriptors.clone());
        (tools, request)
    }

    #[test]
    fn extra_rounds_are_only_for_file_calls_and_the_last_round_is_text_only() {
        let (tools, mut request) = fixture();
        let mut budget = Budget::default();
        let file = [ToolCall::new("id", "xihe_write", json!({}))];
        for i in 1..FILE_ROUNDS {
            budget.start_round(&tools, &mut request).unwrap();
            assert_eq!(
                request.tools.len(),
                if i <= STANDARD_ROUNDS { 2 } else { 1 }
            );
            budget.start_batch(&tools, &request, &file, false).unwrap();
            budget.record_call().unwrap();
            if i > STANDARD_ROUNDS {
                let plugin = [ToolCall::new("id", "write", json!({}))];
                assert!(
                    budget
                        .start_batch(&tools, &request, &plugin, false)
                        .is_err()
                );
            }
        }
        budget.start_round(&tools, &mut request).unwrap();
        assert!(request.tools.is_empty());
        assert!(budget.start_batch(&tools, &request, &file, false).is_err());
        assert!(budget.start_round(&tools, &mut request).is_err());
    }

    #[test]
    fn plugins_and_chained_file_calls_use_the_standard_limits() {
        let (tools, request) = fixture();
        for (name, chained) in [("write", false), ("xihe_write", true)] {
            let mut budget = Budget::default();
            let mut request = request.clone();
            let call = [ToolCall::new("id", name, json!({}))];
            for _ in 0..STANDARD_ROUNDS {
                budget.start_round(&tools, &mut request).unwrap();
                budget
                    .start_batch(&tools, &request, &call, chained)
                    .unwrap();
                budget.record_call().unwrap();
            }
            assert!(
                budget
                    .check_calls(STANDARD_CALLS - STANDARD_ROUNDS + 1)
                    .is_err()
            );
            assert!(budget.start_round(&tools, &mut request).is_err());
        }
    }

    #[test]
    fn the_last_file_batch_cannot_be_partially_applied() {
        let (tools, mut request) = fixture();
        let mut budget = Budget::default();
        let call = ToolCall::new("id", "xihe_write", json!({}));
        budget.start_round(&tools, &mut request).unwrap();
        budget
            .start_batch(&tools, &request, &vec![call.clone(); FILE_CALLS - 1], false)
            .unwrap();
        for _ in 1..FILE_CALLS {
            budget.record_call().unwrap();
        }
        budget.start_round(&tools, &mut request).unwrap();
        assert!(
            budget
                .start_batch(&tools, &request, &[call.clone(), call.clone()], false)
                .is_err()
        );
        assert_eq!(budget.calls, FILE_CALLS - 1);
        budget
            .start_batch(&tools, &request, &[call], false)
            .unwrap();
        budget.record_call().unwrap();
        budget.start_round(&tools, &mut request).unwrap();
        assert!(request.tools.is_empty());
    }
}
