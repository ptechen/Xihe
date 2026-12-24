//! 从已经验收的工具轨迹归纳参数来源。唯一保留的字面量是授权文件的逻辑名。
use crate::{Experience, Feedback, ToolRegistry, agent_llm::ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Input(String),
    File(String),
    Result(usize),
    Generate,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Step {
    tool: String,
    args: BTreeMap<String, Source>,
}

/// 单次终态的脱敏记录。宿主按主体、模型、条件与授权版本隔离记录。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowRecord {
    steps: Vec<Step>,
    accepted: bool,
    cause: Option<String>,
}

/// 由执行记录归纳的工作流建议。调用仍经过 ReAct 及宿主审批。
#[derive(Debug, Serialize)]
pub struct FlowAdvice {
    /// 保留顺序的工具列表。
    pub tools: Vec<String>,
    /// 支持该路径的独立验收数。
    pub support: usize,
    /// 逐步参数来源和选择依据。
    pub hint: String,
}

/// 提交后以实际结果为准，已有负例时撤回建议。
pub trait LearnFlow {
    /// 从新到旧的记录。不同条件应由宿主分开检索。
    fn recommend(&self, inputs: &Value, tools: &ToolRegistry) -> Option<FlowAdvice>;
}

impl FlowRecord {
    /// 仅保留完整、无错的工具序列。明确否决但缺少可复用轨迹时仍中断连续通过记录。
    pub fn capture(
        e: &Experience,
        inputs: &Value,
        calls: &[ToolCall],
        results: &[String],
    ) -> Option<Self> {
        if !e.finished || e.control {
            return None;
        }
        let accepted = match e.feedback {
            Some(Feedback::Accepted) => true,
            Some(Feedback::Rejected | Feedback::Correct(_)) => false,
            _ => return None,
        };
        let steps = match Self::capture_steps(e, inputs, calls, results) {
            Some(steps) => steps,
            None if !accepted => Vec::new(),
            None => return None,
        };
        Some(Self {
            steps,
            accepted,
            cause: e.reflection().map(|r| format!("{r:?}")),
        })
    }

    fn capture_steps(
        e: &Experience,
        inputs: &Value,
        calls: &[ToolCall],
        results: &[String],
    ) -> Option<Vec<Step>> {
        let trace = e.skill.as_ref()?.tools();
        if e.tool_errors != 0
            || e.spend.denied != 0
            || trace.len() != calls.len()
            || calls.is_empty()
            || calls.len() > 32
        {
            return None;
        }
        let fields = inputs.as_object()?;
        let mut steps = Vec::new();
        for (idx, call) in calls.iter().enumerate() {
            if trace[idx] != call.name {
                return None;
            }
            let mut args = BTreeMap::new();
            for (key, v) in call.arguments.as_object()? {
                if key.len() > 64 || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    return None;
                }
                let matches: Vec<_> = fields.iter().filter(|(_, x)| *x == v).collect();
                let prior: Vec<_> = results
                    .iter()
                    .take(idx)
                    .enumerate()
                    .filter(|(_, x)| !x.is_empty() && v.as_str() == Some(x.as_str()))
                    .collect();
                let source =
                    if key == "path" && matches!(v.as_str(), Some("source.txt" | "result.md")) {
                        Source::File(v.as_str()?.into())
                    } else if let [(name, _)] = matches.as_slice() {
                        Source::Input((*name).clone())
                    } else if let [(i, _)] = prior.as_slice() {
                        Source::Result(*i)
                    } else {
                        Source::Generate
                    };
                args.insert(key.clone(), source);
            }
            steps.push(Step {
                tool: call.name.clone(),
                args,
            });
        }
        Some(steps)
    }
}

impl LearnFlow for [FlowRecord] {
    fn recommend(&self, inputs: &Value, tools: &ToolRegistry) -> Option<FlowAdvice> {
        let steps = &self.first()?.steps;
        if steps.is_empty() {
            return None;
        }
        let mut support = 0;
        for row in self {
            if !row.accepted {
                break;
            }
            if &row.steps != steps {
                return None;
            }
            support += 1;
        }
        if support < 2 {
            return None;
        }
        let mut hint = format!(
            "同类条件下有 {support} 次独立验收通过。参考以下步骤，按当前任务重新核对参数及权限。\n"
        );
        for (i, s) in steps.iter().enumerate() {
            let schema = tools.get(&s.tool)?.descriptor().parameters;
            let mut args = Vec::new();
            for (key, src) in &s.args {
                let label = match src {
                    Source::Input(k) => {
                        inputs.get(k)?;
                        format!("输入字段 {k}")
                    }
                    Source::File(name) => name.clone(),
                    Source::Result(j) if *j < i => format!("第 {} 步结果", j + 1),
                    Source::Result(_) => return None,
                    Source::Generate => "根据本次任务生成".into(),
                };
                if schema["additionalProperties"] == false
                    && schema["properties"].get(key).is_none()
                {
                    return None;
                }
                args.push(format!("{key} → {label}"));
            }
            hint.push_str(&format!("{}. {} ({})\n", i + 1, s.tool, args.join("，")));
        }
        Some(FlowAdvice {
            tools: steps.iter().map(|s| s.tool.clone()).collect(),
            support,
            hint,
        })
    }
}

impl FlowAdvice {
    /// 组合已分别核验过的步骤。只迁移当前注册表中仍为只读的工具，保留各段的局部步骤编号。
    pub fn compose(parts: &[Self], tools: &ToolRegistry) -> Option<Self> {
        let support = parts.iter().map(|p| p.support).min()?;
        let names: Vec<_> = parts.iter().flat_map(|p| p.tools.iter().cloned()).collect();
        if support < 2
            || names.is_empty()
            || names.len() > 32
            || names.iter().any(|n| !tools.is_readonly(n))
        {
            return None;
        }
        let hint = parts
            .iter()
            .enumerate()
            .map(|(i, p)| format!("阶段 {}（内部编号从 1 开始）\n{}", i + 1, p.hint))
            .collect::<Vec<_>>()
            .join("\n");
        Some(Self {
            support,
            tools: names,
            hint,
        })
    }
}
