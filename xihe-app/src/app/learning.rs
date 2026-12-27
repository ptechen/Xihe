use super::*;

impl DisplayLabel for Review {
    fn label(self) -> &'static str {
        match self {
            Self::Helpful => tr(TextKey::Helpful),
            Self::Unhelpful => tr(TextKey::Unhelpful),
            Self::CheckArguments => tr(TextKey::CheckToolArguments),
            Self::VerifyResult => tr(TextKey::VerifyAnswer),
            Self::RespectDenial => tr(TextKey::AvoidDeniedRetries),
            Self::Concise => tr(TextKey::AnswerBriefly),
            Self::ExplainSteps => tr(TextKey::ExplainSteps),
            Self::DefaultStyle => tr(TextKey::ResetStyle),
        }
    }
}

pub(super) fn feedback(ui: Ui, index: usize, sequence: u64) -> Option<impl IntoView> {
    let agent = ui.session.agent.get();
    let room = ui.session.room.get();
    let (paused, review, sample) = ui.state.with(|s| {
        let profile = s.learning.get(&agent)?;
        let entry = profile
            .entries
            .iter()
            .find(|e| e.sequence == sequence && e.finished)?;
        let sample =
            if entry.review == Some(Review::Helpful) && entry.tool_errors == 0 && entry.denied == 0
            {
                s.data
                    .rooms
                    .iter()
                    .find(|r| r.id == room)
                    .and_then(|r| r.turns.get(index))
                    .and_then(|turn| {
                        let origin = turn.evolution.as_ref()?;
                        let c = s.data.evolution.get(&turn.model)?;
                        (c.enabled && c.epoch == origin.epoch)
                            .then(|| (turn.model.clone(), origin.submitted))
                    })
            } else {
                None
            };
        Some((profile.paused, entry.review, sample))
    })?;
    if paused {
        return None;
    }
    let active_model = ui.current().model;
    let drafts = review.is_some()
        && ui.state.with(|s| {
            s.data
                .desk(&agent, &active_model)
                .is_some_and(|d| d.entries.iter().any(|e| !e.pending.is_empty()))
        });
    let capture_room = room.clone();
    let choices = if let Some(review) = review {
        view! {<span role="status">{icon("check")}{tr(FormatKey::Feedback(review.label()))}</span>}
            .into_any()
    } else {
        let more = room.clone();
        view! {
            {[Review::Helpful, Review::Unhelpful].into_iter().map(|review| {
                let room=room.clone();
                view!{<button class:negative=review==Review::Unhelpful title=review.label() aria-label=review.label()
                    disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Review{room:room.clone(),index,review})>{icon("thumb")}</button>}
            }).collect_view()}
            <button on:click=move|_|ui.edit(Edit::Feedback(more.clone(),index))>{tr(TextKey::CorrectionsAndPreferences)}</button>
        }.into_any()
    };
    Some(view! {
        <div class="feedback">
          {choices}
          {sample.map(|(model,submitted)|view!{
              <button disabled=submitted on:click=move|_|ui.edit(Edit::ConfirmEvolution(model.clone(),
                  EvolutionAction::Capture{room:capture_room.clone(),index}))>
                  {if submitted{tr(TextKey::AddedToTrainingSet)}else{tr(TextKey::AddToTrainingSet)}}</button>
          })}
          {drafts.then(||view!{<button on:click=move|_|ui.goto(Route::Review)>{icon("book")}{tr(TextKey::ReviewDrafts)}</button>})}
          <button class="log-link" on:click=move|_|ui.edit(Edit::Learning(agent.clone()))>{icon("brain")}{tr(TextKey::LearningHistory)}</button>
        </div>
    })
}

pub(super) fn options(ui: Ui, room: String, index: usize) -> impl IntoView {
    let choice = |review: Review| {
        let room = room.clone();
        view! {
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Review{room:room.clone(),index,review})>{review.label()}</button>
        }
    };
    view! {
        <div class="learn-options">
            <small>{tr(TextKey::FeedbackHint)}</small>
            <h3>{tr(TextKey::CorrectAnswer)}</h3>
            {choice(Review::VerifyResult)}{choice(Review::CheckArguments)}{choice(Review::RespectDenial)}
            <h3>{tr(TextKey::AdjustStyleOnly)}</h3>
            {choice(Review::Concise)}{choice(Review::ExplainSteps)}{choice(Review::DefaultStyle)}
        </div>
    }
}

struct Source {
    room: String,
    agent: String,
    title: String,
    events: Vec<String>,
}

fn history_entry(ui: Ui, entry: LearningEntry, source: Option<Source>) -> impl IntoView {
    let mut details = Vec::new();
    if !entry.finished {
        details.push(tr(TextKey::Incomplete).into());
    }
    if entry.denied > 0 {
        details.push(tr(FormatKey::DeniedCount(entry.denied)));
    }
    if entry.tool_errors > 0 {
        details.push(tr(FormatKey::ToolErrorCount(entry.tool_errors)));
    }
    if !entry.tools.is_empty() {
        details.push(entry.tools.join(" → "));
    }
    let task = if details.is_empty() {
        tr(TextKey::TextReply).into()
    } else {
        details.join(" · ")
    };
    let verdict = if entry.finished {
        entry
            .review
            .map(Review::label)
            .unwrap_or(tr(TextKey::Unrated))
    } else {
        "—"
    };
    let label = source.map(|source| {
        let title = source.title.clone();
        view! {
            <button class="learn-source cut" title=title
                on:click=move|_|{ui.edit(Edit::Closed);ui.open(source.room.clone(),source.agent.clone());}>
                {source.title}
            </button>
            {source.events.into_iter().map(|event|view!{<small class="learn-transition">{event}</small>}).collect_view()}
        }
    });
    view! {
        <li>
            <span>{format!("#{}",entry.sequence)}</span>
            <div>{label}<small>{task}{entry.reused.then_some(tr(TextKey::ReusedSuffix))}</small></div>
            <span>{verdict}</span>
        </li>
    }
}

pub(super) fn panel(ui: Ui, id: String) -> impl IntoView {
    let (name, summary, mut sources) = ui.state.with(|s| {
        // Resolve labels from existing chat history, without copying questions into the learner.
        let summary = s.learning.get(&id).cloned().unwrap_or_default();
        let mut sources = std::collections::HashMap::new();
        if let Some(oldest) = summary.entries.last() {
            for room in s.data.rooms.iter().filter(|r| r.agent == id) {
                if let Some(digest) = s.digests.get(&room.id) {
                    for link in &digest.sources {
                        sources.insert(
                            link.sequence,
                            Source {
                                title: link.title.clone(),
                                room: room.id.clone(),
                                agent: room.agent.clone(),
                                events: link
                                    .events
                                    .iter()
                                    .map(|event| event.describe(&Turn::default()).1)
                                    .collect(),
                            },
                        );
                    }
                    continue;
                }
                for turn in room.turns.iter().rev() {
                    if let Some(seq) = turn.experience {
                        if seq < oldest.sequence {
                            break;
                        }
                        let events = turn
                            .trace
                            .iter()
                            .filter(|e| {
                                matches!(e, RunEvent::Strategy { .. } | RunEvent::Guidance { .. })
                            })
                            .map(|e| e.describe(turn).1)
                            .collect();
                        sources.insert(
                            seq,
                            Source {
                                title: turn.question.chars().take(80).collect(),
                                room: room.id.clone(),
                                agent: room.agent.clone(),
                                events,
                            },
                        );
                    }
                }
            }
        }
        (
            s.data
                .agents
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.display_name())
                .unwrap_or_default(),
            summary,
            sources,
        )
    });
    let action = if summary.paused {
        LearningAction::Resume
    } else {
        LearningAction::Pause
    };
    let toggle = id.clone();
    let rollback = id.clone();
    let group = |reuse: bool| {
        let rows = summary.entries.iter().filter(|e| {
            e.reused == reuse && (!e.tools.is_empty() || e.denied > 0 || e.tool_errors > 0)
        });
        let (mut good, mut rated, mut clean, mut total) = (0, 0, 0, 0);
        for e in rows {
            total += 1;
            let ok = e.finished && e.denied == 0 && e.tool_errors == 0;
            clean += usize::from(ok);
            if matches!(
                e.review,
                Some(
                    Review::Helpful
                        | Review::Unhelpful
                        | Review::CheckArguments
                        | Review::VerifyResult
                        | Review::RespectDenial
                )
            ) {
                rated += 1;
                good += usize::from(ok && e.review == Some(Review::Helpful));
            }
        }
        let rate = |x: usize, n: usize| {
            if n == 0 {
                tr(TextKey::NoSamples).to_owned()
            } else {
                tr(FormatKey::RatingRatio {
                    x,
                    n,
                    percent: 100. * x as f32 / n as f32,
                })
            }
        };
        tr(FormatKey::LearningRates {
            clean: &rate(clean, total),
            positive: &rate(good, rated),
        })
    };
    let comparison = [group(false), group(true)];
    let count = summary.entries.len();
    let active = !summary.active.is_empty();
    let candidate = !summary.candidate.is_empty();
    let [discover, verify] = summary.thresholds;
    let style = summary
        .preference
        .map(Review::label)
        .unwrap_or(tr(TextKey::DefaultStyle));
    view! {
        <div class="learning">
          <div class="learn-heading">
            {icon("brain")}<b class="cut">{name}</b>
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Learning{agent:toggle.clone(),action})>
              {if summary.paused{tr(TextKey::ResumeLearning)}else{tr(TextKey::PauseLearning)}}
            </button>
          </div>
          <small>{if summary.paused{tr(TextKey::PausedLearningHint)}else{tr(TextKey::LearningScopeHint)} }</small>
          <dl class="learn-counts">
            <div><dt>{tr(TextKey::RecentTasks)}</dt><dd>{count}</dd></div>
            <div><dt>{tr(TextKey::Helpful)}</dt><dd>{summary.accepted}</dd></div>
            <div><dt>{tr(TextKey::WorkflowReuse)}</dt><dd>{summary.reused}</dd></div>
          </dl>
          <details class="learn-compare"><summary>{tr(TextKey::LearningComparisonTitle)}</summary>
            <p>{tr(FormatKey::WithoutReuse(&comparison[0]))}</p><p>{tr(FormatKey::WithReuse(&comparison[1]))}</p>
            <small>{tr(TextKey::ComparisonHint)}</small>
          </details>
          <dl class="learn-info">
            <div><dt>{tr(TextKey::ReplyStyle)}</dt><dd>{style}</dd></div>
            <div><dt>{tr(TextKey::ActiveWorkflow)}</dt><dd>{if active {summary.active.join(" → ")} else {tr(TextKey::None).to_string()}}</dd></div>
            {candidate.then(||view!{<div><dt>{tr(TextKey::PendingValidation)}</dt><dd>{format!("{}（{}/{verify}）",summary.candidate.join(" → "),summary.validations)}</dd></div>})}
            {(summary.rollbacks>0).then(||view!{<div><dt>{tr(TextKey::RolledBack)}</dt><dd>{tr(FormatKey::RollbackCount(summary.rollbacks))}</dd></div>})}
          </dl>
          {(count>0).then(||view!{<small>{tr(FormatKey::WorkflowThresholds { discover, verify })}</small>})}
          <h3>{tr(TextKey::RecentHistory)}</h3>
          {if count==0 {
              view!{<small>{tr(TextKey::NoLearningHistory)}</small>}.into_any()
          } else {
              view!{<ol class="learn-history">
                {summary.entries.into_iter().map(|e|{
                    let source=sources.remove(&e.sequence);
                    history_entry(ui,e,source)
                }).collect_view()}
              </ol>}.into_any()
          }}
          <div class="learn-actions">
            {active.then(||view!{<button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmLearning(rollback.clone(),LearningAction::Rollback))>{icon("history")}{tr(TextKey::RollbackWorkflow)}</button>})}
            <button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmLearning(id.clone(),LearningAction::Clear))>{icon("delete")}{tr(TextKey::ClearLearningHistory)}</button>
          </div>
        </div>
    }
}

pub(super) fn confirm(ui: Ui, agent: String, action: LearningAction) -> impl IntoView {
    let (explain, label) = if action == LearningAction::Clear {
        (tr(TextKey::ClearLearningWarning), tr(TextKey::ConfirmClear))
    } else {
        (
            tr(TextKey::RollbackWorkflowWarning),
            tr(TextKey::ConfirmRollback),
        )
    };
    view! {
        <form on:submit=move|e|{e.prevent_default();ui.apply(Request::Learning{agent:agent.clone(),action})}>
            <p>{explain}</p>
            <button class="primary save" type="submit" disabled=move||ui.pending.get()>{label}</button>
        </form>
    }
}
