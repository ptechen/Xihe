use super::*;

pub(super) enum Termination {
    Answer(String, Option<Value>),
    Failed(String),
    Cancelled,
}

pub(super) trait TaskLifecycle {
    fn terminate(&mut self, cause: Termination, journal: Option<&Journal>);
    fn fail_pending(&mut self, reason: impl ToString, journal: Option<&Journal>) {
        self.terminate(Termination::Failed(reason.to_string()), journal);
    }
}

impl TaskLifecycle for ReactAgent {
    fn terminate(&mut self, cause: Termination, journal: Option<&Journal>) {
        self.discard_pending(journal);
        self.host_cancelled = matches!(cause, Termination::Cancelled);
        match cause {
            Termination::Answer(answer, structured) => {
                self.status = AgentStatus::Finished;
                self.answer = Some(answer);
                self.parsed = structured;
                self.error = None;
            }
            failure => {
                self.status = AgentStatus::Failed;
                self.effect_interrupted |= std::mem::take(&mut self.effect_pending);
                self.answer = None;
                self.parsed = None;
                self.error = Some(if let Termination::Failed(message) = failure {
                    message
                } else {
                    "cancelled by host".to_owned()
                });
            }
        }
        self.conversation.set_task_prefix("");
        // 终态时间只计算到本任务结束，不包含同帧内其他智能体的运行或等待。
        self.previous_elapsed = self.elapsed();
        self.started = None;
        self.close_approval();
        self.flush_input();
    }
}

impl ReactAgent {
    /// 问智能体某事，若上一个任务已结束则开始一个新任务。
    #[must_use]
    pub fn ask(mut self, question: impl Into<String>) -> Self {
        self.push_question(question);
        self
    }

    /// 只为本次新任务允许已独立验证的只读流程。参数不写入学习记录。
    pub fn ask_workflow(&mut self, question: impl Into<String>, input: serde_json::Value) -> bool {
        if self.status != AgentStatus::Idle && !self.status.is_terminal() {
            return false;
        }
        self.push_question(question);
        self.workflow_input = Some(input);
        true
    }

    /// 追加问题。审批期间保留原调用和决定，整批工具结束后按顺序提交新输入。
    pub fn push_question(&mut self, question: impl Into<String>) {
        if self.awaiting.is_none() {
            let fresh = self.begin();
            self.status = AgentStatus::Working;
            if fresh {
                self.conversation.push_task_question(question);
                return;
            }
        }
        self.observe(question);
    }

    /// 追加模型在回答前应看到的内容。
    pub fn observe(&mut self, content: impl Into<String>) {
        if self.awaiting.is_some() {
            self.deferred_input.push(content.into());
        } else {
            self.conversation.push_user(content);
        }
    }

    pub(super) fn flush_input(&mut self) {
        for question in self.deferred_input.drain(..) {
            self.conversation.push_user(question);
        }
    }

    /// 清零计数器并启动时钟，除非一个任务仍未结。
    fn begin(&mut self) -> bool {
        let fresh = self.status.is_terminal() || self.status == AgentStatus::Idle;
        if fresh {
            self.task_id = next_task_id();
            self.workflow = None;
            self.workflow_input = None;
            self.graph_node = None;
            self.resident_session = None;
            self.child_run = None;
            self.attempt = 0;
            self.spend = Spend::default();
            self.previous_elapsed = Duration::ZERO;
            self.answer = None;
            self.parsed = None;
            self.error = None;
            self.awaiting = None;
            self.decision = None;
            self.tool_errors = 0;
            self.effect_pending = false;
            self.effect_interrupted = false;
            self.host_cancelled = false;
            self.repairs_left = self.format.repairs();
            self.started = Some(Instant::now());
        } else if self.started.is_none() {
            self.started = Some(Instant::now());
        }
        fresh
    }

    pub(crate) fn task_id(&self) -> u64 {
        self.task_id
    }

    pub(crate) fn interrupted_effect(&self) -> bool {
        self.effect_interrupted
    }

    pub(crate) fn host_cancelled(&self) -> bool {
        self.host_cancelled
    }

    pub(crate) fn cancel_by_host(&mut self, journal: Option<&Journal>) {
        self.terminate(Termination::Cancelled, journal);
    }

    /// 接受一个模型回答为最终答案，当格式要求时解析它。
    pub fn finish(&mut self, answer: impl Into<String>) {
        self.finish_text(answer.into());
    }

    pub(super) fn finish_text(&mut self, answer: String) {
        let parsed = match &self.format {
            ResponseFormat::Text => None,
            ResponseFormat::Json { .. } => serde_json::from_str(&answer).ok(),
        };
        self.terminate(Termination::Answer(answer, parsed), None);
    }

    /// 接受一个已被解析的模型回答。
    pub(super) fn finish_parsed(&mut self, answer: String, value: Value) {
        self.terminate(Termination::Answer(answer, Some(value)), None);
    }

    /// 以调用者可读的原因停止任务。
    pub fn fail(&mut self, error: &AgentError) {
        self.fail_with(error.to_string());
    }

    /// 以一条不是 [`AgentError`] 的消息停止任务。
    pub fn fail_with(&mut self, message: impl Into<String>) {
        self.terminate(Termination::Failed(message.into()), None);
    }
}
