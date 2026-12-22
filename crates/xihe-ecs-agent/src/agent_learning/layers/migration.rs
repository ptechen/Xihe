use super::*;
use crate::{ToolRegistry, agent_skill::workflow::WorkflowCase};

/// 切换模型时由目标宿主复核。各类证据默认拒绝，不复制任务、权限或版本。
pub trait MigrationVerifier {
    /// 复核宿主管理的键值事实。
    fn fact(&mut self, _key: &str, _value: &str) -> bool {
        false
    }
    /// 独立核实后，返回目标实体已经验收的任务及本地证据来源。
    fn evidence(
        &mut self,
        _scope: &super::super::Scope,
        _key: &str,
        _value: &str,
    ) -> Option<(super::super::ExperienceId, String)> {
        None
    }
    /// 复核只读工具序列及可选纠错建议。通过后仍须通过目标模型的晋级门槛。
    fn procedure(&mut self, _skill: &Skill, _reflection: Option<Reflection>) -> bool {
        false
    }
}

/// 本次复验后实际写入目标实体的变化。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// 新增的宿主事实数。
    pub facts: usize,
    /// 有目标实体独立证据的知识条数。
    pub claims: usize,
    /// 通过复核的历史经验摘要数。
    pub procedures: usize,
    /// 是否提名了一个等待本地验证的技能。
    pub nominated: bool,
    /// 通过目标宿主所有留出用例的工作流的新版本。
    pub workflow: Option<u64>,
}

impl Learning {
    /// 模型切换时在两次任务之间执行。仅填充空位，目标已有知识、策略和版本优先。
    /// registry 应只包含目标实体获准使用的工具。空 cases 会跳过可执行工作流。
    pub fn migrate_from(
        &mut self,
        source: &Learning,
        registry: &ToolRegistry,
        verifier: &mut dyn MigrationVerifier,
        cases: &[WorkflowCase],
    ) -> MigrationReport {
        let mut report = MigrationReport::default();
        if self.trial.is_some() {
            return report;
        }
        let allowed = |skill: &Skill| skill.tools().iter().all(|name| registry.is_readonly(name));
        report.claims = self.migrate_claims(source, verifier);
        let active = source.evolution.active().map(|a| &a.skill);
        let mut active_review = None;
        if let (Some(origin), Some(target)) = (&source.layers, &mut self.layers) {
            for p in origin.procedures.iter().rev() {
                if target.procedures.len() >= target.limit {
                    break;
                }
                if (p.accepted == 0 && p.rejected == 0)
                    || !allowed(&p.skill)
                    || target.procedures.iter().any(|v| v.skill == p.skill)
                {
                    continue;
                }
                let accepted = verifier.procedure(&p.skill, p.reflection);
                if Some(&p.skill) == active {
                    active_review = Some(accepted);
                }
                if !accepted {
                    continue;
                }
                target.procedures.push(Procedure {
                    skill: p.skill.clone(),
                    accepted: 0,
                    rejected: 0,
                    prior: Some(PriorEvidence {
                        accepted: p.accepted,
                        rejected: p.rejected,
                    }),
                    reflection: p.reflection,
                    updated: self.started,
                });
                report.procedures += 1;
            }
            let space = target.limit.saturating_sub(target.facts.len());
            for f in origin.facts.iter().rev() {
                if report.facts == space {
                    break;
                }
                if self.fact(&f.key).is_some() || !verifier.fact(&f.key, &f.value) {
                    continue;
                }
                let related = f
                    .related
                    .as_ref()
                    .filter(|s| allowed(s) && self.procedures().iter().any(|p| p.skill == **s))
                    .cloned();
                if self
                    .remember_fact(&f.key, &f.value, None, related)
                    .is_some()
                {
                    report.facts += 1;
                }
            }
        }
        if self.evolution.active().is_none()
            && self.evolution.candidate().is_none()
            && let Some(skill) = active
            && allowed(skill)
            && active_review.unwrap_or_else(|| verifier.procedure(skill, None))
        {
            report.nominated = self.propose(skill.clone());
        }
        if self.workflow_version().is_none()
            && cases.len() >= 2
            && let Some(flow) = source.checked_program()
        {
            report.workflow = self.publish_program(flow.clone(), registry, cases);
        }
        report
    }
}
