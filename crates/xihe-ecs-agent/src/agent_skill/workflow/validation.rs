use super::*;

/// 独立的流程验收样本。由宿主提供已知输入、预期调用及替身响应。
pub struct WorkflowCase {
    /// 独立用例标识。
    pub id: String,
    /// 当前用例输入。
    pub inputs: Value,
    /// 必须逐次匹配的工具名、参数和替身返回值。
    pub expected: Vec<(String, Value, ToolOutcome)>,
}

/// 仅返回失败类别和步骤位置，留出集的所有值及标识都留在宿主。
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[cfg_attr(feature = "persist", derive(serde::Deserialize))]
pub(crate) enum WorkflowRejection {
    InvalidProgram,
    InvalidFixtures,
    InvalidInputs,
    WrongStep(usize),
    WrongArguments(usize),
    Incomplete,
    MissingCoverage,
}

#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "persist", derive(serde::Deserialize))]
pub(crate) struct Repair {
    reason: WorkflowRejection,
    pub(super) bindings: Vec<(String, BTreeMap<String, String>)>,
}

impl Repair {
    pub(crate) fn new(reason: WorkflowRejection, program: Option<&SkillWorkflow>) -> Self {
        let bindings = program
            .into_iter()
            .flat_map(|p| &p.steps)
            .map(|step| {
                let inputs = step
                    .arguments
                    .iter()
                    .filter_map(|(name, arg)| match arg {
                        Argument::Input(path) => Some((name.clone(), path.clone())),
                        Argument::Literal(_) => None,
                    })
                    .collect();
                (step.tool.clone(), inputs)
            })
            .collect();
        Self { reason, bindings }
    }
}

impl WorkflowHistory {
    /// 在不触发真实工具的条件下验证每个步骤和恢复分支。
    /// 至少两个独立样本全部通过且覆盖所有分支才发布。失败时保留旧版本。
    pub fn publish_checked(
        &mut self,
        flow: SkillWorkflow,
        registry: &ToolRegistry,
        cases: &[WorkflowCase],
        keep: usize,
    ) -> Option<u64> {
        self.validate_and_publish(flow, registry, cases, keep).ok()
    }

    pub(crate) fn validate_and_publish(
        &mut self,
        flow: SkillWorkflow,
        registry: &ToolRegistry,
        cases: &[WorkflowCase],
        keep: usize,
    ) -> Result<u64, WorkflowRejection> {
        cases.validate(&flow, registry)?;
        let id = self.publish(flow, keep);
        self.checked.insert(id);
        Ok(id)
    }
}

trait SkillValidator {
    fn validate(
        &self,
        flow: &SkillWorkflow,
        registry: &ToolRegistry,
    ) -> Result<(), WorkflowRejection>;
}

impl SkillValidator for [WorkflowCase] {
    fn validate(
        &self,
        flow: &SkillWorkflow,
        registry: &ToolRegistry,
    ) -> Result<(), WorkflowRejection> {
        use WorkflowRejection::*;
        use std::collections::BTreeSet;
        if self.len() < 2 {
            return Err(InvalidFixtures);
        }
        if flow.steps.iter().any(|s| !registry.is_readonly(&s.tool)) {
            return Err(InvalidProgram);
        }
        let mut ids = BTreeSet::new();
        let mut passed = BTreeSet::new();
        let mut recovered = BTreeSet::new();
        let mut sandbox = WorkflowHistory::default();
        sandbox.publish(flow.clone(), 1);
        for case in self {
            if case.id.trim().is_empty() || !ids.insert(case.id.trim()) {
                return Err(InvalidFixtures);
            }
            let mut run = sandbox
                .start(&case.id, &case.inputs, registry)
                .ok_or(InvalidInputs)?;
            for (name, args, outcome) in &case.expected {
                let Route::Step(i) = run.route() else {
                    return Err(Incomplete);
                };
                let call = run.proposal().ok_or(InvalidProgram)?.clone();
                if call.name != *name {
                    return Err(WrongStep(i));
                }
                if call.arguments != *args {
                    return Err(WrongArguments(i));
                }
                if !run.observe(&call, outcome) {
                    return Err(InvalidProgram);
                }
                let step = &flow.steps[i];
                if outcome.ok
                    && step
                        .expected
                        .as_ref()
                        .is_none_or(|(path, value)| outcome.payload.pointer(path) == Some(value))
                {
                    passed.insert(i);
                } else {
                    recovered.insert(i);
                }
            }
            if run.route() != Route::Passed {
                return Err(Incomplete);
            }
        }
        if passed.len() != flow.steps.len()
            || flow
                .steps
                .iter()
                .enumerate()
                .any(|(i, s)| s.recovery != Route::Failed && !recovered.contains(&i))
        {
            return Err(MissingCoverage);
        }
        Ok(())
    }
}
