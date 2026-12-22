use super::*;

// 弱引用只标识发起审批的实现，不延长已注销工具的生命周期。
// 检查点只保存原始请求，恢复时重新绑定本进程的工具并要求重新审批。
#[derive(Clone, Debug)]
#[cfg_attr(
    feature = "persist",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
pub(super) struct ParkedApproval {
    pub(super) request: ApprovalRequest,
    #[cfg_attr(feature = "persist", serde(skip))]
    // 缺少键表示恢复后尚待安装。显式 None 表示原始规划中工具就不存在。
    pub(super) tools: Arc<HashMap<String, Option<Weak<dyn Tool>>>>,
}

impl ParkedApproval {
    pub(super) fn new(
        request: ApprovalRequest,
        registry: &ToolRegistry,
        prior: Option<&Self>,
    ) -> Self {
        // 后续审批沿用同一批工具的原始身份。初次挂起时也记录尚未注册的名称。
        let tools = match prior {
            Some(prior) => prior.tools.clone(),
            None => Arc::new(
                std::iter::once(&request.call)
                    .chain(&request.remaining)
                    .map(|call| {
                        (
                            call.name.clone(),
                            registry.get(&call.name).map(Arc::downgrade),
                        )
                    })
                    .collect(),
            ),
        };
        Self { request, tools }
    }

    pub(super) fn tool(&self) -> Option<&Weak<dyn Tool>> {
        self.tools.get(self.request.tool())?.as_ref()
    }

    pub(super) fn needs_binding(&self) -> bool {
        std::iter::once(&self.request.call)
            .chain(&self.request.remaining)
            .any(|call| !self.tools.contains_key(&call.name))
    }

    pub(super) fn bind_if_missing(&mut self, registry: Option<&ToolRegistry>) {
        let Some(registry) = registry else { return };
        // 检查点恢复后允许分批安装，已绑定、被撤销和原本不存在的工具均不可替换。
        for call in std::iter::once(&self.request.call).chain(&self.request.remaining) {
            if !self.tools.contains_key(&call.name)
                && let Some(tool) = registry.get(&call.name)
            {
                Arc::make_mut(&mut self.tools)
                    .insert(call.name.clone(), Some(Arc::downgrade(tool)));
            }
        }
    }

    pub(super) fn matches_tool(&self, registry: &ToolRegistry, name: &str) -> bool {
        self.tools
            .get(name)
            .and_then(Option::as_ref)
            .zip(registry.get(name))
            .is_some_and(|(original, live)| original.ptr_eq(&Arc::downgrade(live)))
    }
}

impl ReactAgent {
    /// 循环挂起时，正在等待人的请求。
    pub fn awaiting(&self) -> Option<&ApprovalRequest> {
        self.awaiting.as_ref().map(|pending| &pending.request)
    }

    /// 模型做出、正在等待人的那次调用。
    pub fn pending_call(&self) -> Option<&ToolCall> {
        self.awaiting().map(|request| &request.call)
    }

    /// 循环是否挂起在一个人类此后已回答的调用上。
    pub fn has_decision(&self) -> bool {
        self.status == AgentStatus::AwaitingApproval && self.decision.is_some()
    }

    /// 批准挂起的调用；无挂起或已开始执行时为 `false`。
    /// 恢复后若工具尚未绑定，首次绑定时需要重新确认，旧决定不会放行新实现。
    pub fn approve(&mut self) -> bool {
        self.decide(Decision::Approved)
    }

    /// 以 `reason` 拒绝挂起的调用；无挂起或已开始执行时为 `false`。
    pub fn reject(&mut self, reason: impl Into<String>) -> bool {
        self.decide(Decision::reject(reason))
    }

    fn decide(&mut self, decision: Decision) -> bool {
        if self.awaiting.is_none() || self.effect_pending {
            return false;
        }
        self.decision = Some(decision);
        true
    }

    pub(super) fn close_approval(&mut self) {
        // 助手已宣告整批调用。只补齐缺少的结果，既不重复已完成的调用，
        // 也不把中断当成执行成功或确认未执行。
        if let Some(pending) = self.awaiting.take() {
            let request = pending.request;
            for call in std::iter::once(request.call).chain(request.remaining) {
                self.record_missing_tool(call);
            }
        }
        self.decision = None;
    }
    pub(super) fn record_missing_tool(&mut self, call: ToolCall) {
        self.conversation.push(Turn::tool(
            call.id,
            "error: task terminated before a tool result was available",
        ));
    }

    pub(super) fn discard_pending(&self, journal: Option<&Journal>) {
        if let (Some(request), Some(journal)) = (self.awaiting(), journal) {
            journal.take_pending(&approval_key(
                &self.correlation_name(),
                request.turn as usize,
                &request.call.id,
            ));
        }
    }

    /// 把循环挂起在 `request` 上，记住该调用以便恢复。
    pub(super) fn park(&mut self, request: ParkedApproval) {
        self.status = AgentStatus::AwaitingApproval;
        self.awaiting = Some(request);
        self.decision = None;
    }
}
