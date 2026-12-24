use super::*;
/// 编译仅含前向分支、输入映射和结果断言的声明式程序。编译过程不会调用工具。
pub struct SkillCompiler<'a> {
    registry: &'a ToolRegistry,
    allowed: std::collections::BTreeSet<String>,
}
impl<'a> SkillCompiler<'a> {
    /// 将宿主白名单与实际注册的只读工具取交集。
    pub fn new(
        registry: &'a ToolRegistry,
        tools: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            registry,
            allowed: tools
                .into_iter()
                .map(Into::into)
                .filter(|s| registry.is_readonly(s))
                .collect(),
        }
    }
    /// 输入为 JSON 步骤数组。默认顺序执行，pass 表示提前成功结束，recover 为失败跳转。
    pub fn compile(&self, source: &str) -> Option<SkillWorkflow> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Step {
            tool: String,
            inputs: BTreeMap<String, String>,
            #[serde(default)]
            pass: bool,
            recover: Option<usize>,
            expect: Option<(String, Value)>,
        }
        if source.len() > 16384 {
            return None;
        }
        let code: Vec<Step> = serde_json::from_str(source).ok()?;
        let count = code.len();
        let mut steps = Vec::new();
        for (i, entry) in code.into_iter().enumerate() {
            if !self.allowed.contains(&entry.tool)
                || !self.registry.is_readonly(&entry.tool)
                || entry
                    .inputs
                    .iter()
                    .any(|(k, v)| k.trim().is_empty() || !v.starts_with('/'))
                || entry
                    .expect
                    .as_ref()
                    .is_some_and(|(k, _)| !k.is_empty() && !k.starts_with('/'))
            {
                return None;
            }
            let route = if entry.pass || i + 1 == count {
                Route::Passed
            } else {
                Route::Step(i + 1)
            };
            let mut step = SkillStep::new(entry.tool, route);
            step.arguments = entry
                .inputs
                .into_iter()
                .map(|(k, v)| (k, Argument::Input(v)))
                .collect();
            step.recovery = entry.recover.map_or(Route::Failed, Route::Step);
            step.expected = entry.expect;
            steps.push(step);
        }
        SkillWorkflow::new(steps)
    }
    /// 仅提供宿主明确传入的规格和工具名，拒绝工具调用、超时、截断或越权的程序。
    pub async fn synthesize(
        &self,
        service: &crate::LlmService,
        spec: &str,
    ) -> Option<SkillWorkflow> {
        self.revise(service, spec, &[], None).await
    }

    pub(crate) fn valid_spec(spec: &str) -> bool {
        !spec.trim().is_empty() && spec.len() <= 16384
    }

    pub(crate) async fn revise(
        &self,
        service: &crate::LlmService,
        spec: &str,
        traces: &[Skill],
        failure: Option<&Repair>,
    ) -> Option<SkillWorkflow> {
        use crate::agent_llm::{ChatMessage, FinishReason};
        if !Self::valid_spec(spec) || self.allowed.is_empty() {
            return None;
        }
        let paths: Vec<_> = traces
            .iter()
            .map(Skill::tools)
            .filter(|tools| tools.iter().all(|name| self.allowed.contains(name)))
            .take(8)
            .collect();
        let failure = failure.filter(|r| {
            r.bindings
                .iter()
                .all(|(name, _)| self.allowed.contains(name))
        });
        let prompt = serde_json::json!({"allowed":self.allowed,"spec":spec,"max_steps":MAX_STEPS,
            "verified_tool_paths":paths,"previous_failure":failure});
        let answer=tokio::time::timeout(std::time::Duration::from_secs(30),service.client().complete(vec![
            ChatMessage::system("Return only a JSON array. Each step has tool (allowed name), inputs (map argument names to JSON pointers in input), optional expect [pointer,value], pass (true to finish on success, otherwise proceed), recover (zero-based forward index for failure). Use verified paths as examples. If previous_failure is present, correct the rejected bindings and branches. Never call tools."),
            ChatMessage::user(prompt.to_string())])).await.ok()?.ok()?;
        if !answer.tool_calls.is_empty()
            || !matches!(answer.finish_reason, None | Some(FinishReason::Stop))
        {
            return None;
        }
        self.compile(&answer.content)
    }
}
