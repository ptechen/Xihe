use super::*;

/// 受信任的验收端可以选择的纠错建议。每项映射到固定文本。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum Reflection {
    /// 工具失败后重新核对参数。
    CheckArguments,
    /// 再次核对最终结果。
    VerifyResult,
    /// 避免重试被拒的调用。
    RespectDenial,
}

impl Reflection {
    fn hint(self) -> &'static str {
        match self {
            Self::CheckArguments => "Check tool arguments against the schema before calling.",
            Self::VerifyResult => "Verify the result against the task before answering.",
            Self::RespectDenial => "Respect denied calls and avoid retrying them.",
        }
    }
}

/// 宿主确认的偏好。保留在近期经验内，最新一次设置覆盖先前选择。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum AnswerStyle {
    /// 取消此前的偏好。
    Default,
    /// 简明作答。
    Concise,
    /// 解释步骤。
    ExplainSteps,
}

/// 宿主从测试、业务检查或用户验收中得到的反馈。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub enum Feedback {
    /// 通过验收。
    Accepted,
    /// 没有通过验收。
    Rejected,
    /// 没有通过验收，并给出结构化纠正意见。
    Correct(Reflection),
    /// 只记住偏好，不对工具流程计分。
    Prefer(AnswerStyle),
}

/// 单条经验的反馈凭据。不同实体之间不能互换，检查点恢复后重新取用。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ExperienceId(u64);

pub(super) fn next_key() -> ExperienceId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ExperienceId(NEXT.fetch_add(1, Ordering::Relaxed))
}

/// 一次已经结束的任务。只有成功终止的任务可以接受验收反馈。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Experience {
    #[cfg_attr(feature = "persist", serde(skip, default = "next_key"))]
    pub(super) key: ExperienceId,
    pub(crate) id: u64,
    // 该条成功反馈已经参加过未晋级的自动评测。随经验一起淘汰和恢复。
    #[cfg_attr(feature = "persist", serde(default))]
    pub(super) benchmarked: bool,
    /// 开始任务时的策略修订号。
    pub revision: u64,
    /// 智能体是否产出了最终回答。回答质量另由反馈确认。
    pub finished: bool,
    /// 模型和工具调用的实际账目。
    pub spend: Spend,
    /// 工具错误数，不含审批拒绝。
    pub tool_errors: usize,
    /// 任务运行时间。
    pub elapsed: Duration,
    /// 完整、无错的工具序列。该序列尚需验收才能贡献证据。
    pub skill: Option<Skill>,
    /// 只接受一次宿主反馈。
    pub feedback: Option<Feedback>,
    /// 实际成功执行了本次任务开始时建议的技能。
    #[cfg_attr(feature = "persist", serde(default))]
    pub reused: bool,
    /// 通过受控执行器实际使用的工作流版本。
    #[cfg_attr(feature = "persist", serde(default))]
    pub workflow_version: Option<u64>,
    /// 处于灰度对照组，结果不计入新版本的回滚和成功计数。
    #[cfg_attr(feature = "persist", serde(default))]
    pub control: bool,
    #[cfg_attr(feature = "persist", serde(default))]
    pub(super) recovered: Option<(Skill, usize)>,
}

impl Experience {
    /// 工具调用没有发生错误或审批拒绝。是否完成、是否获验收需分别判断。
    pub fn tools_succeeded(&self) -> bool {
        self.tool_errors == 0 && self.spend.denied == 0
    }

    /// 可作为正向学习样本的已验收回答，排除失败、中断及被拒绝的操作。
    pub fn accepted_sample(&self) -> bool {
        self.finished && self.feedback == Some(Feedback::Accepted) && self.tools_succeeded()
    }

    /// 本组件内按启动顺序分配的持久序号。反馈仍须使用当前实例的 [Experience::key]。
    pub fn sequence(&self) -> u64 {
        self.id
    }

    /// 用于 [`FeedbackReceiver::feedback`]，防止延迟反馈误评新任务。
    pub fn key(&self) -> ExperienceId {
        self.key
    }

    /// 由反馈和执行计数推导纠错建议。
    pub fn reflection(&self) -> Option<Reflection> {
        match self.feedback {
            Some(Feedback::Correct(hint)) => Some(hint),
            _ if self.spend.denied > 0 => Some(Reflection::RespectDenial),
            _ if self.tool_errors > 0 => Some(Reflection::CheckArguments),
            Some(Feedback::Rejected) => Some(Reflection::VerifyResult),
            _ => None,
        }
    }
}

impl Learning {
    /// 按当前组件的持久序号查找仍保留的记录。写反馈时还需用该记录的实例标识。
    pub fn experience_by_sequence(&self, sequence: u64) -> Option<&Experience> {
        self.experiences()
            .iter()
            .find(|record| record.sequence() == sequence)
    }

    /// 从最早到最近的任务记录。
    pub fn experiences(&self) -> &VecDeque<Experience> {
        &self.records
    }

    /// 读取保留窗口内最后一条明确的用户偏好，按任务顺序处理迟到反馈。
    pub fn preference(&self) -> AnswerStyle {
        self.records
            .iter()
            .rev()
            .find_map(|record| match record.feedback {
                Some(Feedback::Prefer(style)) => Some(style),
                _ => None,
            })
            .unwrap_or(AnswerStyle::Default)
    }

    pub(crate) fn begin(&mut self, agent: &ReactAgent, replay: bool) {
        if let Some(trial) = self.trial.as_mut().filter(|t| t.task == agent.task_id()) {
            trial.replay |= replay;
            return;
        }
        if agent.status() != AgentStatus::Working || agent.turns() != 0 {
            return;
        }
        self.trial = Some(self.start_trial(agent.task_id(), replay, || {
            agent
                .conversation()
                .turns()
                .iter()
                .rev()
                .find(|t| t.speaker == crate::agent_memory::Speaker::User)
                .map_or("", |t| t.content.as_str())
        }));
    }

    pub(super) fn start_trial<'a>(
        &mut self,
        task: u64,
        replay: bool,
        question: impl FnOnce() -> &'a str,
    ) -> Trial {
        Arc::make_mut(&mut self.identity);
        self.started += 1;
        if let Some(memory) = &mut self.layers {
            memory.expire(self.started);
        }
        if let Some(memory) = &mut self.knowledge {
            memory.begin(self.started, question());
        }
        Trial {
            task,
            revision: self.evolution.revision(),
            style: self.preference(),
            reflection: self
                .records
                .back()
                .filter(|_| self.policy.reflect)
                .and_then(|e| {
                    self.diagnosis
                        .as_ref()
                        .filter(|d| d.task == e.id && e.feedback == Some(Feedback::Rejected))
                        .map(|d| d.cause)
                        .or_else(|| e.reflection())
                })
                .or_else(|| {
                    let active = self.evolution.active().filter(|_| self.policy.reflect)?;
                    self.procedures()
                        .iter()
                        .find(|p| p.skill == active.skill)?
                        .reflection
                }),
            suggestion: self
                .evolution
                .active()
                .filter(|_| {
                    self.canary_remaining() == 0
                        || self.canary.as_ref().is_some_and(|c| {
                            self.started
                                .saturating_sub(c.since)
                                .saturating_sub(1)
                                .is_multiple_of(c.every.max(1))
                        })
                })
                .map(|s| s.skill.clone()),
            trace: ToolTrace::default(),
            failed_step: None,
            replay,
        }
    }

    // 同一会话的轮号会在每个任务开始时归零。序号用于区分裁剪历史后完全相同的请求。
    pub(crate) fn sequence(&self, task: u64) -> Option<u64> {
        self.trial
            .as_ref()
            .filter(|t| t.task == task)
            .map(|_| self.started)
    }

    pub(crate) fn advice(&self, turn: usize, request: &GenerationRequest) -> Option<String> {
        Self::trial_advice(self.trial.as_ref()?, turn, request)
    }

    pub(super) fn trial_advice(
        trial: &Trial,
        turn: usize,
        request: &GenerationRequest,
    ) -> Option<String> {
        let mut hints = Vec::new();
        match trial.style {
            AnswerStyle::Default => {}
            AnswerStyle::Concise => hints.push("Keep the answer concise.".to_owned()),
            AnswerStyle::ExplainSteps => hints.push("Explain the steps taken.".to_owned()),
        }
        if let Some(reflection) = trial.reflection {
            hints.push(reflection.hint().to_owned());
        }
        // 工具结果写回后不再重复建议整条流程，避免暗示重新执行已有副作用的步骤。
        if turn == 0
            && let Some(skill) = &trial.suggestion
            && skill.visible(&request.tools)
        {
            hints.push(format!(
                "Previously verified tool sequence, if relevant: {}. Use current inputs and follow all approval rules.",
                skill.tools().join(" -> ")
            ));
        }
        (!hints.is_empty())
            .then(|| format!("Optional guidance from earlier tasks. {}", hints.join(" ")))
    }

    pub(crate) fn apply_advice(request: &mut GenerationRequest, text: &str) {
        if let Some(first) = request.messages.first_mut()
            && first.role == Role::System
        {
            first.content.push('\n');
            first.content.push_str(text);
        } else {
            request.messages.insert(0, ChatMessage::system(text));
        }
    }

    pub(crate) fn observe(&mut self, task: u64, replay: bool, tools: &[(ToolCall, ToolOutcome)]) {
        if let Some(trial) = self.trial.as_mut().filter(|t| t.task == task) {
            trial.replay |= replay;
            for (call, outcome) in tools {
                if !outcome.is_refused() {
                    if !outcome.ok {
                        trial.failed_step = Some(trial.trace.len());
                    }
                    trial.trace.record(&call.name);
                }
            }
        }
    }

    #[cfg(feature = "persist")]
    pub(crate) fn remap(&mut self, old: u64, new: u64) {
        self.trial = self.trial.take().filter(|t| t.task == old);
        if let Some(trial) = &mut self.trial {
            trial.task = new;
        }
    }
}

pub(crate) trait ExperienceRecorder {
    fn collect(&mut self, agent: &ReactAgent) -> Option<&Experience>;
}
impl ExperienceRecorder for Learning {
    fn collect(&mut self, agent: &ReactAgent) -> Option<&Experience> {
        if !agent.status().is_terminal() {
            return None;
        }
        let trial = self.trial.take()?;
        Arc::make_mut(&mut self.identity);
        if trial.task != agent.task_id() || trial.replay {
            return None;
        }
        let workflow_version = agent.workflow.as_ref().map(|run| run.version());
        if agent
            .workflow
            .as_ref()
            .is_some_and(|r| r.route() == crate::agent_skill::workflow::Route::Failed)
            && let Some(w) = &mut self.workflows
            && let Some(v) = workflow_version
        {
            w.withdraw(v, self.started);
        }
        self.record_trial(
            trial,
            self.started,
            agent.status() == AgentStatus::Finished,
            agent.spend(),
            agent.tool_errors(),
            agent.elapsed(),
            workflow_version,
        )
    }
}

impl Learning {
    pub(super) fn record_trial(
        &mut self,
        trial: Trial,
        id: u64,
        finished: bool,
        spend: Spend,
        tool_errors: usize,
        elapsed: Duration,
        workflow_version: Option<u64>,
    ) -> Option<&Experience> {
        let control = self.canary.is_some()
            && trial.suggestion.is_none()
            && trial.revision == self.evolution.revision()
            && self.evolution.active().is_some();
        // 只有实际执行过的完整同名流程才能归因。审批拒绝和模型超时不计为策略失败。
        let mut skill = trial
            .trace
            .finish(spend.tool_calls)
            .filter(|_| spend.denied == 0);
        let recovered = if finished && tool_errors == 1 {
            skill
                .clone()
                .zip(trial.failed_step)
                .filter(|(s, i)| i + 1 < s.tools().len())
        } else {
            None
        };
        if tool_errors > 0 && trial.revision == self.evolution.revision() {
            self.progress = None;
        }
        if tool_errors > 0
            && let Some(attempt) = skill.take()
            && !(control && self.evolution.active().is_some_and(|s| s.skill == attempt))
            && trial.revision == self.evolution.revision()
        {
            self.evolution.reject(&attempt, id, self.started);
        }
        if !finished {
            skill = None;
        }
        // 并行会话可能乱序完成。偏好、过期与新任务验证都按启动顺序计算。
        let index = self.records.partition_point(|e| e.id < id);
        self.records.insert(
            index,
            Experience {
                id,
                benchmarked: false,
                key: next_key(),
                revision: trial.revision,
                finished,
                spend,
                tool_errors,
                elapsed,
                recovered,
                control,
                workflow_version,
                reused: skill.is_some() && skill == trial.suggestion,
                skill,
                feedback: None,
            },
        );
        while self.records.len() > self.policy.max_experiences.max(1) {
            let evicted = self.records.pop_front().expect("over capacity");
            self.evolution.retire(&evicted);
        }
        self.review_active_strategy();
        self.records.iter().rev().find(|e| e.id == id)
    }
}
