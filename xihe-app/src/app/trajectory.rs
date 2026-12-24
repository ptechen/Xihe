use super::*;

impl Scene {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Standard => "标准协作",
            Self::Knowledge => "知识问答",
            Self::Isolated => "独立问答",
        }
    }
}

impl BranchStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Running => "协作中",
            Self::Completed => "查看协作意见",
            Self::Failed => "协作失败",
            Self::Interrupted => "已中断",
        }
    }
}

impl ToolState {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => "等待确认",
            Self::Running => "执行中",
            Self::Completed => "成功",
            Self::Failed => "执行失败",
            Self::Refused => "已拒绝，未执行",
            Self::Unavailable => "无法审批，未执行",
            Self::Disconnected => "连接失效，未发送",
            Self::Expired => "审批超时，未执行",
            Self::Cancelled => "审批取消，未执行",
            Self::Unknown => "已中断，请核实执行结果",
        }
    }
}

impl RunEvent {
    pub(super) fn describe(&self, turn: &Turn) -> (&'static str, String) {
        match self {
            Self::Started { model, scene } => ("模型", format!("{} · {model}", scene.label())),
            Self::Context {
                step,
                skill,
                recall_start,
                recalled,
                tools,
            } => {
                let mut detail = format!("第 {step} 步 · 引用 {recalled} 项 · 可用工具 {tools} 个");
                if let Some(usage) = skill.and_then(|i| turn.skill_uses.get(i)) {
                    let version = match &usage.version {
                        SkillVersion::Package { digest, .. } => digest.chars().take(10).collect(),
                        SkillVersion::Desk { revision, .. } => {
                            format!("第 {} 版", revision.saturating_add(1))
                        }
                    };
                    detail.push_str(&format!(" · /{} {version}", usage.name));
                }
                if *recalled > 0
                    && let Some(items) = turn
                        .recalled
                        .get(*recall_start..recall_start.saturating_add(*recalled))
                {
                    detail.push_str(&format!(" · {}", items.join("、")));
                }
                ("上下文", detail)
            }
            Self::Request {
                estimated,
                budget,
                removed,
                compacted,
            } => {
                let mut label = format!("输入约 {estimated} / {budget} token");
                if *removed > 0 {
                    label.push_str(&format!(" · 省略 {removed} 轮"));
                }
                if *compacted > 0 {
                    label.push_str(&format!(" · 压缩 {compacted} 条"));
                }
                ("请求", label)
            }
            Self::Overflow => ("窗口超限", "服务拒绝请求，尝试缩减上下文".into()),
            Self::Response {
                input: 0,
                output: 0,
            } => ("响应", "已收到，服务未报告用量".into()),
            Self::Response { input, output } => {
                ("响应", format!("输入 {input} · 输出 {output} token"))
            }
            Self::Guidance { version } => ("策略提示", format!("已提供流程提示 v{version}")),
            Self::Approval { name, allowed } => (
                "审批",
                format!(
                    "{name} · {}",
                    if *allowed {
                        "允许一次"
                    } else {
                        "未批准"
                    }
                ),
            ),
            Self::Tool { name, state } => ("工具", format!("{name} · {}", state.label())),
            Self::Workflow { count } => ("只读流程", format!("按顺序读取 {count} 份技能资料")),
            Self::Branch { index, reused } => {
                let detail = turn.consulted.get(*index).map(|c| {
                    format!(
                        "{} · {}",
                        c.name,
                        if *reused {
                            "沿用已完成意见"
                        } else if c.status == BranchStatus::Completed {
                            "已完成"
                        } else {
                            c.status.label()
                        }
                    )
                });
                ("协作者", detail.unwrap_or_default())
            }
            Self::Finished { elapsed_ms } => (
                if turn.error.is_empty() {
                    "完成"
                } else {
                    "停止"
                },
                format!("耗时 {:.2} 秒", *elapsed_ms as f64 / 1000.),
            ),
            Self::Review { value } => ("用户反馈", value.label().into()),
            Self::Strategy {
                change,
                evidence,
                tools,
                version,
                validations,
            } => {
                let current = version.map_or_else(|| "基线".to_owned(), |v| format!("v{v}"));
                let mut label = match change {
                    StrategyChange::Candidate => "产生候选，等待新任务验证".into(),
                    StrategyChange::Validated => format!("独立验证已通过 {validations} 次"),
                    StrategyChange::Discarded => "候选已撤下".into(),
                    StrategyChange::Activated => format!("验证通过，启用 {current}"),
                    StrategyChange::RolledBack => format!("自动回滚至 {current}"),
                    StrategyChange::ManualRollback => format!("用户手动回滚至 {current}"),
                };
                if !evidence.is_empty() {
                    let ids = evidence
                        .iter()
                        .map(|seq| format!("#{seq}"))
                        .collect::<Vec<_>>()
                        .join("、");
                    label.push_str(&format!(" · 依据 {ids}"));
                }
                if !tools.is_empty() {
                    label.push_str(&format!(" · {}", tools.join(" → ")));
                }
                ("策略变化", label)
            }
        }
    }
}

impl Ui {
    fn retry_team(self, room: String, index: usize) {
        if self.pending.get_untracked() {
            return;
        }
        self.pending.set(true);
        self.error.set(String::new());
        spawn_local(async move {
            match call::<String>(Request::RetryTeam { room, index }).await {
                Err(e) => self.error.set(e),
                Ok(id) => {
                    if let Ok(snapshot) = call::<Snapshot>(Request::Load).await {
                        self.refresh(snapshot);
                    }
                    self.watch(id);
                }
            }
            self.pending.set(false);
        });
    }
}

pub(super) fn timeline(ui: Ui, turn: &Turn, index: Option<usize>) -> AnyView {
    if turn.trace.is_empty() || index.is_none() {
        return ().into_any();
    }
    let room = ui.room.get_untracked();
    let retry = index.filter(|i| {
        turn.retry_team
            && ui.state.with_untracked(|s| {
                !s.busy.contains(&room)
                    && s.data
                        .rooms
                        .iter()
                        .any(|r| r.id == room && r.turns.len() == i + 1)
            })
    });
    let calls = turn
        .trace
        .iter()
        .filter(|e| matches!(e, RunEvent::Request { .. }))
        .count();
    let headline = match turn
        .trace
        .iter()
        .rev()
        .find(|e| matches!(e, RunEvent::Strategy { .. }))
    {
        Some(event) => event.describe(turn).1,
        None => format!("{calls} 次主模型请求 · {} 次工具请求", turn.tools.len()),
    };
    let lines = turn
        .trace
        .iter()
        .map(|event| {
            let (label, value) = event.describe(turn);
            let important = matches!(
                event,
                RunEvent::Strategy { .. }
                    | RunEvent::Guidance { .. }
                    | RunEvent::Tool {
                        state: ToolState::Refused | ToolState::Failed | ToolState::Unknown,
                        ..
                    }
            );
            view! {<li class:important=important><span>{label}</span><span>{value}</span></li>}
        })
        .collect_view();
    view!{
        <details class="trajectory">
            <summary><strong>"本次执行"</strong><span class="cut">{headline}</span>{icon("down")}</summary>
            <ol>{lines}</ol>
        </details>
        {retry.map(|i|view!{<button class="retry-team" disabled=move||ui.pending.get()
            on:click=move|_|ui.retry_team(room.clone(),i)>{icon("refresh")}"仅重试未完成的协作并汇总"</button>})}
    }.into_any()
}
