//! 宿主提供已脱敏的条件标签和当前输入。记住来源字段，不保存原始参数或模型私有推理。
use crate::{Experience, ExperienceId, Feedback, Guardrails, ToolRegistry, agent_llm::ToolCall};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};

#[derive(PartialEq)]
struct Example {
    key: ExperienceId,
    context: BTreeMap<String, String>,
    bindings: BTreeMap<String, String>,
    tool: String,
    pass: bool,
}

/// 在单一信任域内归纳已验收的单步决策。只保留最近 256 条。
#[derive(Default)]
pub struct SemanticMemory {
    samples: VecDeque<Example>,
}

/// 提供给 ReAct 的候选建议，仍需重新检查权限、预算和审批。
#[derive(Debug)]
pub struct DecisionAdvice {
    /// 从本次输入填充的候选调用。
    pub call: ToolCall,
    /// 参数名到当前任务字段名的映射。
    pub bindings: BTreeMap<String, String>,
    /// 归纳依据，只含宿主批准的分类标签和证据数量。
    pub reason: String,
    /// 匹配的独立正例数量。
    pub support: usize,
}

/// 对同一工具的不同上下文学习不同输入选择。
pub trait LearnDecision {
    /// 调用方提供与经验绑定的实际调用、经批准的条件和允许作为参数来源的输入字段。
    fn observe(
        &mut self,
        experience: &Experience,
        context: &BTreeMap<String, String>,
        inputs: &Value,
        call: &ToolCall,
    ) -> bool;
    /// 证据冲突、条件不符、参数缺失或权限不足时放弃。
    fn suggest(
        &self,
        context: &BTreeMap<String, String>,
        inputs: &Value,
        tools: &ToolRegistry,
        limits: &Guardrails,
    ) -> Option<DecisionAdvice>;
}

impl LearnDecision for SemanticMemory {
    fn observe(
        &mut self,
        e: &Experience,
        context: &BTreeMap<String, String>,
        inputs: &Value,
        call: &ToolCall,
    ) -> bool {
        let (Some(fields), Some(args)) = (inputs.as_object(), call.arguments.as_object()) else {
            return false;
        };
        if !e.finished
            || e.tool_errors != 0
            || e.spend.denied != 0
            || e.control
            || e.skill
                .as_ref()
                .is_none_or(|s| s.tools() != std::slice::from_ref(&call.name))
            || !matches!(
                e.feedback,
                Some(Feedback::Accepted | Feedback::Rejected | Feedback::Correct(_))
            )
            || self.samples.iter().any(|s| s.key == e.key())
            || context.is_empty()
            || context.len() > 12
            || context
                .iter()
                .any(|(k, v)| [k, v].iter().any(|s| s.trim().is_empty() || s.len() > 64))
            || args.len() > 32
        {
            return false;
        }
        let mut bindings = BTreeMap::new();
        let pass = e.feedback == Some(Feedback::Accepted);
        if pass {
            for (name, value) in args {
                let mut matches = fields.iter().filter(|(_, v)| *v == value);
                let Some((key, _)) = matches.next() else {
                    return false;
                };
                if matches.next().is_some() || key.len() > 128 || name.len() > 128 {
                    return false;
                }
                bindings.insert(name.clone(), key.clone());
            }
        }
        if self.samples.len() >= 256 {
            self.samples.pop_front();
        }
        self.samples.push_back(Example {
            key: e.key(),
            context: context.clone(),
            bindings,
            tool: call.name.clone(),
            pass,
        });
        true
    }
    fn suggest(
        &self,
        context: &BTreeMap<String, String>,
        inputs: &Value,
        tools: &ToolRegistry,
        limits: &Guardrails,
    ) -> Option<DecisionAdvice> {
        let mut rejected = HashSet::new();
        let mut counts = BTreeMap::new();
        for s in self.samples.iter().rev().filter(|s| &s.context == context) {
            if !s.pass {
                rejected.insert(&s.tool);
                continue;
            }
            if rejected.contains(&s.tool)
                || !tools.contains(&s.tool)
                || limits.check_tool(&s.tool).is_err()
            {
                continue;
            }
            *counts.entry((&s.tool, &s.bindings)).or_insert(0usize) += 1;
        }
        if counts.len() != 1 {
            return None;
        }
        let ((name, bindings), support) = counts.into_iter().next()?;
        if support < 2 {
            return None;
        }
        let mut args = Map::new();
        for (arg, key) in bindings {
            args.insert(arg.clone(), inputs.as_object()?.get(key)?.clone());
        }
        let call = ToolCall::new("suggestion", name, args);
        if !tools.validate(&call).is_empty() {
            return None;
        }
        Some(DecisionAdvice {
            call,
            bindings: bindings.clone(),
            support,
            reason: format!(
                "在条件 {context:?} 下，{support} 个通过验收的任务选择了 {name}，参数均取自 {bindings:?}。"
            ),
        })
    }
}
