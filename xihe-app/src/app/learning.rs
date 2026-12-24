use super::*;

impl Review {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Helpful => "有帮助",
            Self::Unhelpful => "没帮助",
            Self::CheckArguments => "检查工具参数",
            Self::VerifyResult => "核实回答结果",
            Self::RespectDenial => "避免重试被拒的调用",
            Self::Concise => "简洁回答",
            Self::ExplainSteps => "解释步骤",
            Self::DefaultStyle => "恢复默认风格",
        }
    }
}

pub(super) fn feedback(ui: Ui, index: usize, sequence: u64) -> Option<impl IntoView> {
    let agent = ui.agent.get();
    let room = ui.room.get();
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
        view! {<span role="status">{icon("check")}{format!("已反馈 · {}",review.label())}</span>}
            .into_any()
    } else {
        let more = room.clone();
        view! {
            {[Review::Helpful, Review::Unhelpful].into_iter().map(|review| {
                let room=room.clone();
                view!{<button class:negative=review==Review::Unhelpful title=review.label() aria-label=review.label()
                    disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Review{room:room.clone(),index,review})>{icon("thumb")}</button>}
            }).collect_view()}
            <button on:click=move|_|ui.edit(Edit::Feedback(more.clone(),index))>"纠正与偏好"</button>
        }.into_any()
    };
    Some(view! {
        <div class="feedback">
          {choices}
          {sample.map(|(model,submitted)|view!{
              <button disabled=submitted on:click=move|_|ui.edit(Edit::ConfirmEvolution(model.clone(),
                  EvolutionAction::Capture{room:capture_room.clone(),index}))>
                  {if submitted{"已加入训练集"}else{"加入训练集"}}</button>
          })}
          {drafts.then(||view!{<button on:click=move|_|ui.goto(Route::Review)>{icon("book")}"审核草稿"</button>})}
          <button class="log-link" on:click=move|_|ui.edit(Edit::Learning(agent.clone()))>{icon("brain")}"学习记录"</button>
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
            <small>"每条回答只能反馈一次。选择后会应用到这个智能体的后续对话。"</small>
            <h3>"纠正这次回答"</h3>
            {choice(Review::VerifyResult)}{choice(Review::CheckArguments)}{choice(Review::RespectDenial)}
            <h3>"只调整回答风格"</h3>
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
        details.push("未完成".into());
    }
    if entry.denied > 0 {
        details.push(format!("未获授权 {} 次", entry.denied));
    }
    if entry.tool_errors > 0 {
        details.push(format!("工具出错 {} 次", entry.tool_errors));
    }
    if !entry.tools.is_empty() {
        details.push(entry.tools.join(" → "));
    }
    let task = if details.is_empty() {
        "文本回答".into()
    } else {
        details.join(" · ")
    };
    let verdict = if entry.finished {
        entry.review.map(Review::label).unwrap_or("未反馈")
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
            <div>{label}<small>{task}{entry.reused.then_some(" · 已复用")}</small></div>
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
                .map(|a| a.name.clone())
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
                "暂无样本".to_owned()
            } else {
                format!("{x}/{n}（{:.0}%）", 100. * x as f32 / n as f32)
            }
        };
        format!(
            "无错完成 {}，有效好评 {}",
            rate(clean, total),
            rate(good, rated)
        )
    };
    let comparison = [group(false), group(true)];
    let count = summary.entries.len();
    let active = !summary.active.is_empty();
    let candidate = !summary.candidate.is_empty();
    let [discover, verify] = summary.thresholds;
    let style = summary.preference.map(Review::label).unwrap_or("默认风格");
    view! {
        <div class="learning">
          <div class="learn-heading">
            {icon("brain")}<b class="cut">{name}</b>
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Learning{agent:toggle.clone(),action})>
              {if summary.paused{"恢复学习"}else{"暂停学习"}}
            </button>
          </div>
          <small>{if summary.paused{"学习已暂停。已保存的经验会保留，期间的对话不读取或新增经验。"}else{"在此智能体的各个会话和模型间沿用反馈。学习记录保存在本机，最多保留最近 64 次任务。"} }</small>
          <dl class="learn-counts">
            <div><dt>"近期任务"</dt><dd>{count}</dd></div>
            <div><dt>"有帮助"</dt><dd>{summary.accepted}</dd></div>
            <div><dt>"流程复用"</dt><dd>{summary.reused}</dd></div>
          </dl>
          <details class="learn-compare"><summary>"学习效果对比"</summary>
            <p>{format!("未复用　{}",comparison[0])}</p><p>{format!("已复用　{}",comparison[1])}</p>
            <small>"统计近期工具任务。有效好评只计已评价且无错完成的好评，忽略风格偏好。两组任务难度可能不同。"</small>
          </details>
          <dl class="learn-info">
            <div><dt>"回答风格"</dt><dd>{style}</dd></div>
            <div><dt>"生效流程"</dt><dd>{if active {summary.active.join(" → ")} else {"暂无".to_string()}}</dd></div>
            {candidate.then(||view!{<div><dt>"待验证"</dt><dd>{format!("{}（{}/{verify}）",summary.candidate.join(" → "),summary.validations)}</dd></div>})}
            {(summary.rollbacks>0).then(||view!{<div><dt>"已回滚"</dt><dd>{format!("{} 次",summary.rollbacks)}</dd></div>})}
          </dl>
          {(count>0).then(||view!{<small>{format!("同一工具流程获得 {discover} 次好评后进入候选，另需 {verify} 次新任务好评才会推荐。")}</small>})}
          <h3>"近期记录"</h3>
          {if count==0 {
              view!{<small>"还没有学习记录。对话完成后，可在回答下方评价或设置偏好。"</small>}.into_any()
          } else {
              view!{<ol class="learn-history">
                {summary.entries.into_iter().map(|e|{
                    let source=sources.remove(&e.sequence);
                    history_entry(ui,e,source)
                }).collect_view()}
              </ol>}.into_any()
          }}
          <div class="learn-actions">
            {active.then(||view!{<button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmLearning(rollback.clone(),LearningAction::Rollback))>{icon("history")}"回滚流程"</button>})}
            <button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmLearning(id.clone(),LearningAction::Clear))>{icon("delete")}"清除学习记录"</button>
          </div>
        </div>
    }
}

pub(super) fn confirm(ui: Ui, agent: String, action: LearningAction) -> impl IntoView {
    let (explain, label) = if action == LearningAction::Clear {
        (
            "清除该智能体的全部经验、反馈、偏好和工具流程？聊天记录、专属记忆和技能会保留，旧回答将无法再次反馈。此操作不可撤销。",
            "确认清除",
        )
    } else {
        (
            "回滚当前工具流程？后续任务将使用上一个已验证的版本。没有更早版本时，将停止推荐流程。",
            "确认回滚",
        )
    };
    view! {
        <form on:submit=move|e|{e.prevent_default();ui.apply(Request::Learning{agent:agent.clone(),action})}>
            <p>{explain}</p>
            <button class="primary save" type="submit" disabled=move||ui.pending.get()>{label}</button>
        </form>
    }
}
