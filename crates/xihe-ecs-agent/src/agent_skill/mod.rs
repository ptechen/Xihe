//! 从通过验收的执行轨迹提炼工具流程。技能只描述步骤，不含参数、结果或授权。

use crate::agent_llm::ToolDescriptor;

/// 一条可在其他实体上重新验证的工具流程。步骤按模型提出调用的顺序排列。
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Skill {
    tools: Vec<String>,
}

impl Skill {
    /// 将宿主定义的流程作为候选。仅允许完整的有效工具名序列。
    pub fn sequence(steps: impl IntoIterator<Item = impl Into<String>>) -> Option<Self> {
        let tools: Vec<_> = steps
            .into_iter()
            .take(MAX_STEPS + 1)
            .map(Into::into)
            .collect();
        ((1..=MAX_STEPS).contains(&tools.len()) && tools.iter().all(|s| valid_name(s)))
            .then_some(Self { tools })
    }

    /// 完整的工具名序列。无效或过长的轨迹不会截成一个不同的技能。
    pub fn tools(&self) -> &[String] {
        &self.tools
    }

    pub(crate) fn visible(&self, tools: &[ToolDescriptor]) -> bool {
        !self.tools.is_empty()
            && self.tools.len() <= MAX_STEPS
            && self
                .tools
                .iter()
                .all(|name| valid_name(name) && tools.iter().any(|tool| tool.name == *name))
    }
}

const MAX_STEPS: usize = 16;

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// 只在成功写回后累计，独立于对话窗口的裁剪和摘要。
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub(crate) struct ToolTrace {
    tools: Vec<String>,
    discarded: bool,
}

impl ToolTrace {
    pub(crate) fn len(&self) -> usize {
        self.tools.len()
    }
    pub(crate) fn record(&mut self, name: &str) {
        if self.discarded {
            return;
        }
        if self.tools.len() >= MAX_STEPS || !valid_name(name) {
            self.discarded = true;
            self.tools.clear();
        } else {
            self.tools.push(name.to_owned());
        }
    }

    pub(crate) fn finish(self, calls: usize) -> Option<Skill> {
        (!self.discarded && calls > 0 && self.tools.len() == calls)
            .then_some(Skill { tools: self.tools })
    }
}

/// 宿主定义的技能模板。参数只能选择预先定义的分支，不能注入工具名或调用参数。
#[derive(Clone, Debug)]
pub enum SkillPlan {
    /// 已校验的连续步骤。
    Steps(Skill),
    /// 根据一个命名参数选择分支，未提供或未知的值会阻止展开。
    Choose {
        /// 由宿主提供的选择参数。
        parameter: String,
        /// 允许的值和对应的子流程。
        branches: std::collections::BTreeMap<String, SkillPlan>,
    },
    /// 从左到右组合若干子流程。
    Chain(Vec<SkillPlan>),
}

impl SkillPlan {
    /// 解析为可供独立评测的技能。缺少分支、过度嵌套或超长路径都整条拒绝。
    pub fn resolve(
        &self,
        parameters: &std::collections::BTreeMap<String, String>,
    ) -> Option<Skill> {
        let mut steps = Vec::new();
        self.expand(parameters, &mut steps, 0)?;
        Skill::sequence(steps)
    }

    fn expand(
        &self,
        params: &std::collections::BTreeMap<String, String>,
        steps: &mut Vec<String>,
        depth: usize,
    ) -> Option<()> {
        if depth > MAX_STEPS {
            return None;
        }
        match self {
            Self::Steps(skill) => steps.extend_from_slice(skill.tools()),
            Self::Choose {
                parameter,
                branches,
            } => branches
                .get(params.get(parameter)?)?
                .expand(params, steps, depth + 1)?,
            Self::Chain(parts) => {
                if parts.is_empty() {
                    return None;
                }
                for part in parts {
                    part.expand(params, steps, depth + 1)?;
                }
            }
        }
        (steps.len() <= MAX_STEPS).then_some(())
    }
}

mod intent;
pub use intent::Intent;
pub mod program;
/// 带前置条件、参数和验收分支的宿主工作流。
pub mod workflow;

/// 在独立进程中执行通过宿主样例验收的 WebAssembly 数据转换。
#[cfg(feature = "wasm")]
pub mod wasm;
