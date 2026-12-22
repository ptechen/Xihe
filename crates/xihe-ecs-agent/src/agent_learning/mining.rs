//! 仅从独立验收记录推导工具名，绝不记忆调用值。
use super::{Feedback, Learning, Skill};
use crate::{
    ToolRegistry,
    agent_skill::workflow::{Argument, Route, SkillStep, SkillWorkflow},
};
use std::collections::{BTreeMap, BTreeSet};

impl Learning {
    /// 验收后自动提名有充分独立支持的公共子路径，必须经过隔离评测才能启用。
    pub fn with_mining(mut self, minimum: usize) -> Self {
        self.mining = Some(minimum.max(2));
        self.benchmark_required = true;
        self
    }

    /// 提名公共步骤，强制后续通过本地隔离评测才能晋级。
    pub fn propose_common(&mut self, minimum: usize) -> bool {
        let Some(skill) = self.common_skill(minimum) else {
            return false;
        };
        if !self.propose(skill) {
            return false;
        }
        self.benchmark_required = true;
        true
    }
}
/// 根据已验收的独立任务发现可复用的步骤和工作流。
pub trait SkillDiscovery {
    /// 归纳多个独立任务共同的最长连续步骤。相同长度优先支持数，负反馈截断旧证据。
    fn common_skill(&self, minimum: usize) -> Option<Skill>;
    /// 从已验收路径生成只读建议。每步必填参数取自输入对象 /步骤索引/字段名。
    /// 只有同一流程出现至少两次相同的单步失败及成功替代才生成恢复分支。
    fn mine_workflow(&self, registry: &ToolRegistry, minimum: usize) -> Option<SkillWorkflow>;
}
impl SkillDiscovery for Learning {
    fn common_skill(&self, minimum: usize) -> Option<Skill> {
        let mut support: BTreeMap<&[String], (usize, bool)> = BTreeMap::new();
        for e in self.evolution.discovery_records(&self.records) {
            let Some(skill) = &e.skill else { continue };
            let mut seen = BTreeSet::new();
            for n in 1..=skill.tools().len() {
                for path in skill.tools().windows(n) {
                    if !seen.insert(path) {
                        continue;
                    }
                    let (count, closed) = support.entry(path).or_default();
                    if !*closed {
                        match e.feedback {
                            Some(Feedback::Accepted) => *count += 1,
                            Some(Feedback::Rejected | Feedback::Correct(_)) => *closed = true,
                            _ => {}
                        }
                    }
                }
            }
        }
        let (tools, _) = support
            .into_iter()
            .filter(|(_, (n, _))| *n >= minimum.max(2))
            .max_by_key(|(path, (n, _))| (path.len(), *n))?;
        Skill::sequence(tools.iter().cloned())
    }

    fn mine_workflow(&self, registry: &ToolRegistry, minimum: usize) -> Option<SkillWorkflow> {
        let skill = self.common_skill(minimum)?;
        let path = skill.tools();
        let mut alternatives = BTreeMap::new();
        for e in self.evolution.discovery_records(&self.records) {
            let Some((trace, i)) = &e.recovered else {
                continue;
            };
            let t = trace.tools();
            if e.feedback != Some(Feedback::Accepted)
                || t.len() != path.len() + 1
                || *i >= path.len()
                || t[..=*i] != path[..=*i]
                || t[*i + 2..] != path[*i + 1..]
                || !registry.is_readonly(&t[*i + 1])
            {
                continue;
            }
            *alternatives.entry((*i, &t[*i + 1])).or_insert(0usize) += 1;
        }
        let fallback = alternatives
            .into_iter()
            .filter(|(_, n)| *n >= minimum.max(2))
            .max_by_key(|(_, n)| *n)
            .map(|(p, _)| p);
        let tools = registry.descriptors();
        let build = |i: usize, name: &str, route: Route| {
            if !registry.is_readonly(name) {
                return None;
            }
            let schema = &tools.iter().find(|d| d.name == name)?.parameters;
            let mut step = SkillStep::new(name, route);
            if let Some(keys) = schema.get("required") {
                for key in keys.as_array()? {
                    let key = key.as_str()?;
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    step.arguments
                        .insert(key.to_owned(), Argument::Input(format!("/{i}/{escaped}")));
                }
            }
            Some(step)
        };
        let mut steps = Vec::new();
        for (i, name) in path.iter().enumerate() {
            let alt = fallback.filter(|(index, _)| *index == i);
            let at = steps.len();
            let next = if i + 1 == path.len() {
                Route::Passed
            } else {
                Route::Step(at + 1 + usize::from(alt.is_some()))
            };
            let mut step = build(at, name, next)?;
            if let Some((_, backup)) = alt {
                step.recovery = Route::Step(at + 1);
                steps.push(step);
                steps.push(build(at + 1, backup, next)?);
            } else {
                steps.push(step)
            }
        }
        SkillWorkflow::new(steps)
    }
}
