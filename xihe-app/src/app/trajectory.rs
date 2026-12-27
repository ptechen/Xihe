use super::*;

impl DisplayLabel for Scene {
    fn label(self) -> &'static str {
        match self {
            Self::Standard => tr(TextKey::Collaboration),
            Self::Knowledge => tr(TextKey::KnowledgeQa),
            Self::Isolated => tr(TextKey::IsolatedQa),
        }
    }
}

impl DisplayLabel for BranchStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Running => tr(TextKey::Collaborating),
            Self::Completed => tr(TextKey::ViewCollaboratorFeedback),
            Self::Failed => tr(TextKey::CollaborationFailed),
            Self::Interrupted => tr(TextKey::Interrupted),
        }
    }
}

impl DisplayLabel for ToolState {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => tr(TextKey::AwaitingConfirmation),
            Self::Running => tr(TextKey::InProgress),
            Self::Completed => tr(TextKey::Succeeded),
            Self::Interrupted => tr(TextKey::Interrupted),
            Self::Skipped => tr(TextKey::Skipped),
            Self::Failed => tr(TextKey::RunFailed),
            Self::Refused => tr(TextKey::DeniedNotRun),
            Self::Unavailable => tr(TextKey::ApprovalUnavailable),
            Self::Disconnected => tr(TextKey::ConnectionExpiredNotSent),
            Self::Expired => tr(TextKey::ApprovalTimedOut),
            Self::Cancelled => tr(TextKey::ApprovalCancelled),
            Self::Unknown => tr(TextKey::VerifyInterruptedRun),
        }
    }
}

impl DisplayLabel for FileIssue {
    fn label(self) -> &'static str {
        tr(match self {
            Self::NameOccupied => TextKey::FileIssueNameOccupied,
            Self::Registered => TextKey::FileIssueRegistered,
            Self::InvalidName => TextKey::FileIssueInvalidName,
            Self::DirectoryRequired => TextKey::FileIssueDirectoryRequired,
            Self::InvalidArguments => TextKey::FileIssueInvalidArguments,
            Self::AlreadyExists => TextKey::FileIssueAlreadyExists,
            Self::NotFound => TextKey::FileIssueNotFound,
            Self::PermissionDenied => TextKey::FileIssuePermissionDenied,
            Self::InvalidPath => TextKey::FileIssueInvalidPath,
        })
    }
}

pub(super) trait BranchPath {
    fn branch_path(&self, index: usize) -> Option<String>;
}

impl BranchPath for [Consultation] {
    fn branch_path(&self, mut index: usize) -> Option<String> {
        let mut branch = self.get(index)?;
        let mut path = vec![branch.name.as_str()];
        // Parents precede their children. Ignore malformed links in imported history.
        while let Some(parent) = branch.parent.filter(|&parent| parent < index) {
            index = parent;
            branch = &self[index];
            path.push(&branch.name);
        }
        path.reverse();
        Some(path.join(" → "))
    }
}

pub(crate) trait EventDescription {
    fn describe(&self, turn: &Turn) -> (&'static str, String);
}

impl EventDescription for RunEvent {
    fn describe(&self, turn: &Turn) -> (&'static str, String) {
        let tool_label = |name: &str, branch: &Option<usize>| match branch
            .and_then(|i| turn.consulted.branch_path(i))
        {
            Some(path) => format!("{path} · {name}"),
            None => name.to_owned(),
        };
        match self {
            Self::Started { model, scene } => (
                tr(TextKey::Model),
                format!("{} · {model} · {}", scene.label(), turn.mode.label()),
            ),
            Self::Context {
                step,
                skill,
                recall_start,
                recalled,
                tools,
            } => {
                let mut detail = tr(FormatKey::RunContext {
                    step: *step,
                    recalled: *recalled,
                    tools: *tools,
                });
                if let Some(usage) = skill.and_then(|i| turn.skill_uses.get(i)) {
                    let version = match &usage.version {
                        SkillVersion::Package { digest, .. } => digest.chars().take(10).collect(),
                        SkillVersion::Desk { revision, .. } => {
                            tr(FormatKey::Version(revision.saturating_add(1)))
                        }
                    };
                    detail.push_str(&format!(" · /{} {version}", usage.name));
                }
                if *recalled > 0
                    && let Some(items) = turn
                        .recalled
                        .get(*recall_start..recall_start.saturating_add(*recalled))
                {
                    detail.push_str(&format!(" · {}", items.join(tr(TextKey::ListSeparator))));
                }
                (tr(TextKey::Context), detail)
            }
            Self::Request {
                estimated,
                budget,
                removed,
                compacted,
            } => {
                let mut label = tr(FormatKey::TokenBudget {
                    estimated: *estimated,
                    budget: *budget,
                });
                if *removed > 0 {
                    label.push_str(&tr(FormatKey::OmittedTurnsSuffix(*removed)));
                }
                if *compacted > 0 {
                    label.push_str(&tr(FormatKey::CompressedMessagesSuffix(*compacted)));
                }
                (tr(TextKey::Request), label)
            }
            Self::Overflow => (
                tr(TextKey::ContextLimitExceeded),
                tr(TextKey::ReducingContext).into(),
            ),
            Self::Response {
                input: 0,
                output: 0,
            } => (tr(TextKey::Response), tr(TextKey::UsageUnavailable).into()),
            Self::Response { input, output } => (
                tr(TextKey::Response),
                tr(FormatKey::TokenUsage {
                    input: *input,
                    output: *output,
                }),
            ),
            Self::Guidance { version } => (
                tr(TextKey::StrategyHint),
                tr(FormatKey::WorkflowHint(*version)),
            ),
            Self::Approval {
                branch,
                name,
                allowed,
                remember,
            } => (
                tr(TextKey::Approval),
                format!(
                    "{} · {}",
                    tool_label(name, branch),
                    if *remember {
                        tr(TextKey::AllowSame)
                    } else if *allowed {
                        tr(TextKey::AllowOnce)
                    } else {
                        tr(TextKey::NotApproved)
                    }
                ),
            ),
            Self::Tool {
                branch,
                name,
                state,
                issue,
                reused_approval,
            } => {
                let status = match (state, turn.mode) {
                    (ToolState::Refused, PermissionMode::Auto | PermissionMode::Plan) => {
                        tr(TextKey::AutomaticallyBlocked)
                    }
                    _ => state.label(),
                };
                let mut detail = format!("{} · {status}", tool_label(name, branch));
                if *reused_approval {
                    detail.push_str(" · ");
                    detail.push_str(tr(TextKey::ReusedApproval));
                }
                if let Some(reason) = issue {
                    detail.push_str(" · ");
                    detail.push_str(reason.label());
                }
                (tr(TextKey::Tools), detail)
            }
            Self::Workflow { count } => (
                tr(TextKey::ReadOnlyWorkflow),
                tr(FormatKey::ReadSkillFiles(*count)),
            ),
            Self::Branch { index, reused } => {
                let detail = turn.consulted.get(*index).map(|c| {
                    format!(
                        "{} · {}",
                        turn.consulted.branch_path(*index).unwrap_or_default(),
                        if *reused {
                            tr(TextKey::ReusedFeedback)
                        } else if c.status == BranchStatus::Completed {
                            tr(TextKey::Completed)
                        } else {
                            c.status.label()
                        }
                    )
                });
                (tr(TextKey::Collaborator), detail.unwrap_or_default())
            }
            Self::Finished { elapsed_ms } => (
                if turn.error.is_empty() {
                    tr(TextKey::Done)
                } else {
                    tr(TextKey::Stop)
                },
                tr(FormatKey::ElapsedSeconds(*elapsed_ms as f64 / 1000.)),
            ),
            Self::Review { value } => (tr(TextKey::UserFeedback), value.label().into()),
            Self::Strategy {
                change,
                evidence,
                tools,
                version,
                validations,
            } => {
                let current =
                    version.map_or_else(|| tr(TextKey::Baseline).to_owned(), |v| format!("v{v}"));
                let mut label = match change {
                    StrategyChange::Candidate => tr(TextKey::CandidateCreated).into(),
                    StrategyChange::Validated => tr(FormatKey::ValidationCount(*validations)),
                    StrategyChange::Discarded => tr(TextKey::CandidateWithdrawn).into(),
                    StrategyChange::Activated => tr(FormatKey::StrategyActivated(&current)),
                    StrategyChange::RolledBack => tr(FormatKey::StrategyRolledBack(&current)),
                    StrategyChange::ManualRollback => {
                        tr(FormatKey::StrategyManualRollback(&current))
                    }
                };
                if !evidence.is_empty() {
                    let ids = evidence
                        .iter()
                        .map(|seq| format!("#{seq}"))
                        .collect::<Vec<_>>()
                        .join(tr(TextKey::ListSeparator));
                    label.push_str(&tr(FormatKey::EvidenceSuffix(&ids)));
                }
                if !tools.is_empty() {
                    label.push_str(&format!(" · {}", tools.join(" → ")));
                }
                (tr(TextKey::StrategyChanged), label)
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
                Ok(id) => self.track_run(id),
            }
            self.pending.set(false);
        });
    }
}

fn trace_lines(turn: &Turn) -> impl IntoView + use<> {
    turn.trace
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
        .collect_view()
}

pub(super) fn timeline(ui: Ui, turn: &Turn, index: Option<usize>) -> AnyView {
    if turn.trace.is_empty() || index.is_none() {
        return ().into_any();
    }
    let room = ui.session.room.get_untracked();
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
        None => tr(FormatKey::RequestCounts {
            calls,
            tools: turn
                .trace
                .iter()
                .filter(|event| matches!(event, RunEvent::Tool { .. }))
                .count(),
        }),
    };
    let revealed = RwSignal::new(false);
    let source = room.clone();
    let lines = move || {
        if !revealed.get() {
            return None;
        }
        ui.state.with_untracked(|s| {
            let turn = s
                .data
                .rooms
                .iter()
                .find(|r| r.id == source)?
                .turns
                .get(index?)?;
            Some(trace_lines(turn))
        })
    };
    view!{
        <details class="trajectory" on:toggle=move|ev|revealed.set(event_target::<web_sys::Element>(&ev).has_attribute("open"))>
            <summary><strong>{tr(TextKey::CurrentRun)}</strong><span class="cut">{headline}</span>{icon("down")}</summary>
            <ol>{lines}</ol>
        </details>
        {retry.map(|i|view!{<button class="retry-team" disabled=move||ui.pending.get()
            on:click=move|_|ui.retry_team(room.clone(),i)>{icon("refresh")}{tr(TextKey::RetryCollaborationHint)}</button>})}
    }.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_tool_labels_show_the_path_and_accept_legacy_branches() {
        let mut turn: Turn = serde_json::from_value(serde_json::json!({
            "consulted":[
                {"name":"作者", "assignment":"", "reply":"", "peer":"a:p"},
                {"name":"编辑", "assignment":"", "reply":"", "peer":"b:p", "parent":0},
                {"name":"校对", "assignment":"", "reply":"", "peer":"c:p", "parent":1}
            ]
        }))
        .unwrap();
        assert_eq!(turn.consulted[0].stop_key(), "a:p");
        let event: RunEvent =
            serde_json::from_str(r#"{"kind":"tool","name":"read","branch":2,"state":"completed"}"#)
                .unwrap();
        assert!(
            event
                .describe(&turn)
                .1
                .starts_with("作者 → 编辑 → 校对 · read")
        );
        turn.consulted[1].parent = Some(2);
        assert_eq!(turn.consulted.branch_path(2).unwrap(), "编辑 → 校对");
    }

    #[test]
    fn contributor_events_are_attributed_without_relabeling_legacy_calls() {
        let turn = Turn {
            consulted: vec![Consultation {
                peer: "a:p".into(),
                parent: None,
                name: "作者".into(),
                status: BranchStatus::Interrupted,
                stoppable: false,
                assignment: String::new(),
                output_schema: None,
                artifacts: vec![],
                result_ref: None,
                reply: String::new(),
                tools: vec!["write".into()],
            }],
            ..Default::default()
        };
        for raw in [
            r#"{"kind":"approval","name":"write","allowed":true}"#,
            r#"{"kind":"tool","name":"write","state":"completed","reused_approval":true}"#,
        ] {
            let mut json: serde_json::Value = serde_json::from_str(raw).unwrap();
            let old: RunEvent = serde_json::from_value(json.clone()).unwrap();
            assert!(old.describe(&turn).1.starts_with("write · "));
            json["branch"] = 0.into();
            let event: RunEvent = serde_json::from_value(json).unwrap();
            assert_eq!(
                event.describe(&turn).1,
                format!("作者 · {}", old.describe(&turn).1)
            );
        }
    }
}
