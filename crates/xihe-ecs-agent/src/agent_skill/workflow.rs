//! 宿主定义的版本化技能。这里只生成待审批建议和验证结果，不直接执行工具。
use super::{MAX_STEPS, Skill, valid_name};
use crate::{ToolOutcome, ToolRegistry, agent_llm::ToolCall};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

/// 仅允许宿主提供的值，字段名和工具名均不能由参数替换。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum Argument {
    /// 固定 JSON 值。
    Literal(Value),
    /// 输入对象中的 JSON Pointer。
    Input(String),
}

/// 所有跳转均向前，拒绝循环。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum Route {
    /// 跳至从零开始的步骤。
    Step(usize),
    /// 通过所有检查。
    Passed,
    /// 停止执行。
    Failed,
}

/// 一个可检验的调用建议。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct SkillStep {
    /// 固定工具名。
    pub tool: String,
    /// 参数模板。
    pub arguments: BTreeMap<String, Argument>,
    /// 成功后仍需满足的 JSON Pointer 等值检查。
    pub expected: Option<(String, Value)>,
    /// 检查通过时的分支。
    pub success: Route,
    /// 只读调用失败时的分支。拒绝、写操作失败永远终止。
    pub recovery: Route,
}

impl SkillStep {
    /// 默认要求调用成功，任何失败均终止。
    pub fn new(tool: impl Into<String>, success: Route) -> Self {
        Self {
            tool: tool.into(),
            arguments: BTreeMap::new(),
            expected: None,
            success,
            recovery: Route::Failed,
        }
    }
}

/// 有界的前向工作流。组合后保留各自的输入前置条件。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct SkillWorkflow {
    steps: Vec<SkillStep>,
    conditions: Vec<(String, Value)>,
}

impl SkillWorkflow {
    /// 校验工具名、分支和长度。
    pub fn new(steps: Vec<SkillStep>) -> Option<Self> {
        if steps.is_empty() || steps.len() > MAX_STEPS {
            return None;
        }
        for (i, step) in steps.iter().enumerate() {
            if !valid_name(&step.tool)
                || step.recovery == Route::Passed
                || [step.success, step.recovery]
                    .iter()
                    .any(|route| matches!(route,Route::Step(j) if *j<=i || *j>=steps.len()))
            {
                return None;
            }
        }
        Some(Self {
            steps,
            conditions: Vec::new(),
        })
    }

    /// 仅在输入满足这个等值条件时可用。
    pub fn requires(mut self, pointer: impl Into<String>, value: Value) -> Self {
        self.conditions.push((pointer.into(), value));
        self
    }

    /// 把所有成功出口接到下一个工作流。
    pub fn then(mut self, mut next: Self) -> Option<Self> {
        let offset = self.steps.len();
        if offset + next.steps.len() > MAX_STEPS {
            return None;
        }
        for step in &mut self.steps {
            if step.success == Route::Passed {
                step.success = Route::Step(offset);
            }
        }
        for step in &mut next.steps {
            for route in [&mut step.success, &mut step.recovery] {
                if let Route::Step(index) = route {
                    *index += offset;
                }
            }
        }
        self.steps.extend(next.steps);
        self.conditions.extend(next.conditions);
        Some(self)
    }
}

/// 同一个技能的发布历史。回滚后版本号不复用。
#[derive(Default, Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct WorkflowHistory {
    version: u64,
    versions: VecDeque<(u64, SkillWorkflow)>,
    checked: std::collections::BTreeSet<u64>,
}

impl WorkflowHistory {
    /// 当前已发布的版本。
    pub fn active_version(&self) -> Option<u64> {
        self.versions.back().map(|v| v.0)
    }
    pub(crate) fn matches(&self, draft: &SkillWorkflow) -> bool {
        self.versions.back().is_some_and(|v| v.1 == *draft)
    }
    pub(crate) fn checked_flow(&self) -> Option<&SkillWorkflow> {
        let (id, flow) = self.versions.back()?;
        self.checked.contains(id).then_some(flow)
    }

    /// 保存新版本，保留最近 keep 个版本，至少一个。
    pub fn publish(&mut self, workflow: SkillWorkflow, keep: usize) -> u64 {
        self.version += 1;
        self.versions.push_back((self.version, workflow));
        while self.versions.len() > keep.max(1) {
            if let Some((version, _)) = self.versions.pop_front() {
                self.checked.remove(&version);
            }
        }
        self.version
    }

    /// 删除当前版本。已启动的任务继续使用它们的快照。
    pub fn rollback(&mut self) -> bool {
        self.versions.pop_back().is_some_and(|(version, _)| {
            self.checked.remove(&version);
            true
        })
    }

    /// 预检全部路径。registry 必须是宿主为本任务筛选后的可见工具。
    pub fn start(
        &self,
        task: &str,
        inputs: &Value,
        registry: &ToolRegistry,
    ) -> Option<WorkflowRun> {
        let (version, workflow) = self.versions.back()?;
        if task.trim().is_empty()
            || !workflow
                .conditions
                .iter()
                .all(|(k, v)| inputs.pointer(k) == Some(v))
        {
            return None;
        }
        let mut calls = Vec::new();
        for (i, step) in workflow.steps.iter().enumerate() {
            let mut args = serde_json::Map::new();
            for (key, template) in &step.arguments {
                args.insert(
                    key.clone(),
                    match template {
                        Argument::Literal(v) => v,
                        Argument::Input(path) => inputs.pointer(path)?,
                    }
                    .clone(),
                );
            }
            let call = ToolCall::new(format!("{task}:{version}:{i}"), &step.tool, args);
            if !registry.validate(&call).is_empty()
                || ((self.checked.contains(version) || step.recovery != Route::Failed)
                    && !registry.is_readonly(&step.tool))
            {
                return None;
            }
            calls.push(call);
        }
        Some(WorkflowRun {
            version: *version,
            steps: workflow.steps.clone(),
            calls,
            route: Route::Step(0),
            trace: Vec::new(),
            clean: true,
        })
    }
}

/// 单个任务的不可变流程快照与当前位置。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct WorkflowRun {
    version: u64,
    steps: Vec<SkillStep>,
    calls: Vec<ToolCall>,
    route: Route,
    trace: Vec<String>,
    clean: bool,
}

impl WorkflowRun {
    /// 本次使用的技能版本。
    pub fn version(&self) -> u64 {
        self.version
    }
    /// 执行进度。
    pub fn route(&self) -> Route {
        self.route
    }
    /// 待宿主按当前权限、预算和审批策略处理的建议。
    pub fn proposal(&self) -> Option<&ToolCall> {
        match self.route {
            Route::Step(i) => Some(&self.calls[i]),
            _ => None,
        }
    }
    /// 只接收当前建议的实际结果。过期回执、审批挂起不推进，拒绝立即终止。
    pub fn observe(&mut self, call: &ToolCall, outcome: &ToolOutcome) -> bool {
        let Route::Step(i) = self.route else {
            return false;
        };
        if &self.calls[i] != call || outcome.is_approval_request() {
            return false;
        }
        let step = &self.steps[i];
        self.trace.push(step.tool.clone());
        self.route = if outcome.is_refused() {
            Route::Failed
        } else if outcome.ok
            && step
                .expected
                .as_ref()
                .is_none_or(|(path, v)| outcome.payload.pointer(path) == Some(v))
        {
            step.success
        } else {
            self.clean = false;
            step.recovery
        };
        true
    }

    /// 干净的成功路径可作为本地独立验证的候选，不传递原始参数。
    pub fn candidate(&self) -> Option<Skill> {
        if !self.clean || self.route != Route::Passed {
            return None;
        }
        Skill::sequence(self.trace.clone())
    }
}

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
    bindings: Vec<(String, BTreeMap<String, String>)>,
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
        use WorkflowRejection::*;
        use std::collections::BTreeSet;
        if cases.len() < 2 {
            return Err(InvalidFixtures);
        }
        if flow.steps.iter().any(|s| !registry.is_readonly(&s.tool)) {
            return Err(InvalidProgram);
        }
        let mut ids = BTreeSet::new();
        let mut passed = BTreeSet::new();
        let mut recovered = BTreeSet::new();
        let mut sandbox = Self::default();
        sandbox.publish(flow.clone(), 1);
        for case in cases {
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
        let id = self.publish(flow, keep);
        self.checked.insert(id);
        Ok(id)
    }
}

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

    pub(crate) async fn revise(
        &self,
        service: &crate::LlmService,
        spec: &str,
        traces: &[Skill],
        failure: Option<&Repair>,
    ) -> Option<SkillWorkflow> {
        use crate::agent_llm::{ChatMessage, FinishReason};
        if spec.trim().is_empty() || spec.len() > 16384 || self.allowed.is_empty() {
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
