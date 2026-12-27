use super::*;
use i18n::LogText;
use input_history::{BrowseHistory, Direction};
use trajectory::BranchPath;

impl Ui {
    fn submit(self) {
        if self.pending.get_untracked() {
            return;
        }
        self.menu.set(Menu::Closed);
        let room = self.room.get_untracked();
        if self.state.with_untracked(|s| s.busy.contains(&room)) {
            spawn_local(async move {
                let _ = call::<()>(Request::Stop { room }).await;
            });
            return;
        }
        let text = self.draft.get_untracked();
        if text.trim().is_empty() {
            return;
        }
        let Some(model) = self.model() else {
            if self.state.with_untracked(|s| s.data.models.is_empty()) {
                self.edit(Edit::Model(Model::default()))
            } else {
                self.edit(Edit::Agent(self.current()))
            }
            return;
        };
        if model.needs_key
            && !self
                .state
                .with_untracked(|s| s.unlocked.contains(&model.id))
        {
            self.edit(Edit::Model(model));
            return;
        }
        let image = self.image.get_untracked();
        let agent = self.agent.get_untracked();
        let mode = untrack(|| self.permission_mode());
        self.pending.set(true);
        self.error.set(String::new());
        spawn_local(async move {
            let request = if image.is_empty() {
                Request::Send {
                    mode,
                    agent,
                    room,
                    text: text.clone(),
                }
            } else {
                Request::Vision {
                    mode,
                    agent,
                    room,
                    text: text.clone(),
                    image,
                }
            };
            match call::<String>(request).await {
                Ok(id) => {
                    let turn = Turn {
                        mode,
                        question: text,
                        ..Default::default()
                    };
                    self.set_room(id.clone(), Some(turn));
                    self.draft.set(String::new());
                    self.image.set(String::new());
                    if let Ok(s) = call::<Snapshot>(Request::Load).await {
                        let busy = s.busy.contains(&id);
                        self.refresh(s);
                        if !busy {
                            self.live.set(None)
                        }
                    }
                    self.watch(id);
                    scroll();
                }
                Err(e) => self.error.set(e),
            }
            self.pending.set(false);
        })
    }
}

fn approval_menu(
    ui: Ui,
    waiting: RwSignal<bool>,
    allow: impl Fn(bool) + Copy + 'static,
) -> impl IntoView {
    let trigger = NodeRef::<leptos::html::Button>::new();
    let once = NodeRef::<leptos::html::Button>::new();
    let same = NodeRef::<leptos::html::Button>::new();
    let opened = move || ui.menu.get() == Menu::Approval;
    let close = move || {
        if ui.menu.try_get_untracked() == Some(Menu::Approval) {
            ui.menu.set(Menu::Closed);
        }
    };
    // A timed-out or cancelled request must not leave the next prompt open.
    on_cleanup(close);
    let focus = |button: NodeRef<leptos::html::Button>| {
        if let Some(el) = button.get_untracked() {
            let _ = el.focus();
        }
    };
    let open = move |last: bool| {
        ui.menu.set(Menu::Approval);
        request_animation_frame(move || {
            if ui.menu.try_get_untracked() == Some(Menu::Approval) {
                reveal("approval-options");
                focus(if last { same } else { once });
            }
        });
    };
    let navigate = move |event: web_sys::KeyboardEvent, next: Option<_>| {
        match event.key().as_str() {
            "ArrowDown" | "ArrowUp" => match next {
                Some(button) => focus(button),
                None => open(event.key() == "ArrowUp"),
            },
            "Home" if opened() => focus(once),
            "End" if opened() => focus(same),
            "Escape" | "Tab" if opened() => {
                close();
                focus(trigger);
                if event.key() == "Tab" {
                    return;
                }
            }
            _ => return,
        }
        event.prevent_default();
    };
    view! {
        <button class="menu-trigger allow" node_ref=trigger disabled=move||waiting.get()
            aria-haspopup="menu" aria-controls="approval-options" aria-expanded=move||opened().to_string()
            on:keydown=move|e|navigate(e,None)
            on:click=move|_|if opened(){close()}else{open(false)}>
            {tr(TextKey::Allow)}{icon("down")}
        </button>
        <div class="popup approval-options" id="approval-options" role="menu"
            aria-label=tr(TextKey::Allow) hidden=move||!opened()>
            <button role="menuitem" tabindex="-1" node_ref=once on:keydown=move|e|navigate(e,Some(same))
                on:click=move|_|{close();allow(false)}>{icon("check")}{tr(TextKey::AllowOnce)}</button>
            <button role="menuitem" tabindex="-1" node_ref=same on:keydown=move|e|navigate(e,Some(once))
                on:click=move|_|{close();allow(true)}>{icon("refresh")}{tr(TextKey::AllowSame)}</button>
        </div>
    }
}

fn approval(ui: Ui, request: ToolApproval) -> impl IntoView {
    let waiting = RwSignal::new(false);
    let hint = match request.remember_scope {
        None => TextKey::ApprovalTimeoutHint,
        Some(ApprovalScope::AgentCreation) => TextKey::RememberAgentCreationHint,
        Some(ApprovalScope::FileRoot) => TextKey::RememberRootHint,
        Some(ApprovalScope::FilePath) => TextKey::RememberPathHint,
        Some(ApprovalScope::Tool) => TextKey::RememberApprovalHint,
        Some(ApprovalScope::Script) => TextKey::RememberScriptHint,
    };
    let id = StoredValue::new(request.id);
    let room = StoredValue::new(ui.room.get_untracked());
    let decide = move |allow, remember| {
        if waiting.get_untracked() {
            return;
        }
        waiting.set(true);
        let request = Request::DecideMcp {
            room: room.get_value(),
            id: id.get_value(),
            allow,
            remember,
        };
        spawn_local(async move {
            if let Err(e) = call::<()>(request).await {
                ui.error.set(e);
                waiting.try_set(false);
            }
        });
    };
    let allow = if request.remember_scope.is_some() {
        approval_menu(ui, waiting, move |remember| decide(true, remember)).into_any()
    } else {
        view! {
            <button class="allow" disabled=move||waiting.get() on:click=move|_|decide(true, false)>{tr(TextKey::AllowOnce)}</button>
        }.into_any()
    };
    view! {
        <section class="notice mcp-approval"><b>{tr(FormatKey::AllowTool(&request.name))}</b>
            <pre>{request.arguments}</pre>
            <small>{tr(hint)}</small>
            <div class="mcp-actions">
                <button disabled=move||waiting.get() on:click=move|_|decide(false, false)>{tr(TextKey::Deny)}</button>
                {allow}
            </div>
        </section>
    }
}

fn rate_match(ui: Ui, index: usize, usage: &SkillUse) -> AnyView {
    if usage.confidence.is_none() {
        return ().into_any();
    }
    if let Some(correct) = usage.matched {
        return view!{<small class="trace">{if correct{tr(TextKey::RatedCorrectMatch)}else{tr(TextKey::RatedFalseTrigger)}}</small>}.into_any();
    }
    let room = ui.room.get_untracked();
    let rate = move |matched| {
        ui.apply(Request::RateSkill {
            room: room.clone(),
            index,
            matched,
        })
    };
    let hit = rate.clone();
    view! {
        <div class="match-verdict">
            <span>{tr(FormatKey::RateSkill(&usage.name))}</span>
            <button disabled=move||ui.pending.get() on:click=move|_|hit(true)>{tr(TextKey::CorrectMatch)}</button>
            <button disabled=move||ui.pending.get() on:click=move|_|rate(false)>{tr(TextKey::FalseTrigger)}</button>
        </div>
    }
    .into_any()
}

fn entry(turn: Turn, index: Option<usize>, ui: Ui) -> impl IntoView {
    let active = index.is_none();
    let timeline = trajectory::timeline(ui, &turn, index);
    let rating = index
        .zip(turn.skill_uses.first())
        .map(|(i, u)| rate_match(ui, i, u));
    let feedback = index
        .zip(turn.experience)
        .and_then(|(i, seq)| learning::feedback(ui, i, seq));
    let release = turn
        .evolution
        .as_ref()
        .and_then(|e| e.release.as_ref())
        .map(|v| {
            tr(FormatKey::LocalAdapter(
                &v.chars().take(8).collect::<String>(),
            ))
        });
    let name = ui.current().display_name();
    let tool_log = turn.tools.join("  ·  ");
    let recalled = turn.recalled.join(" · ");
    let has_error = !turn.error.is_empty();
    let retry = turn.question.clone();
    let mode = turn.mode;
    let can_execute = mode == PermissionMode::Plan
        && !has_error
        && !turn.answer.is_empty()
        && index.is_some()
        && ui.current().scene != Scene::Isolated
        && !matches!(
            turn.trace.first(),
            Some(RunEvent::Started {
                scene: Scene::Isolated,
                ..
            })
        )
        && turn.model == ui.current().model
        && ui.state.with(|s| {
            s.data
                .rooms
                .iter()
                .find(|r| r.id == ui.room.get())
                .is_some_and(|r| !s.busy.contains(&r.id) && r.turns.len().checked_sub(1) == index)
        });
    let execution_mode = move || match ui.permission_mode() {
        PermissionMode::Plan => PermissionMode::Manual,
        selected => selected,
    };
    view! {
        <article>
            <div class="question">{turn.question}</div>
            <div class="author"><img src="public/mark.svg" alt=""/>{name}
                {(mode!=PermissionMode::Manual).then(||view!{<small class="turn-mode" title=mode.hint()>{mode.label()}</small>})}
            </div>
            {release.map(|label|view!{<small class="trace">{icon("trend")}{label}</small>})}
            {(!tool_log.is_empty()).then(||view!{<small class="trace">{icon("plug")}{tool_log}</small>})}
            {turn.skill_log.into_iter().map(|line|view!{<small class="trace">{icon("skill")}{line.skill_log()}</small>}).collect_view()}
            {turn.mcp_log.into_iter().map(|line|view!{<small class="trace">{line.mcp_log()}</small>}).collect_view()}
            {active.then_some(turn.approval).flatten().map(|a|approval(ui,a))}
            {(!turn.progress.is_empty()).then(||view!{<small role="status" class="trace">{turn.progress}</small>})}
            {turn.media.into_iter().filter_map(|m|{
                let src=format!("data:{};base64,{}",m.mime,m.data);
                match m.mime.as_str(){
                    "image/png"|"image/jpeg"|"image/gif"|"image/webp"=>Some(view!{<img class="mcp-media" src=src alt=tr(TextKey::ToolImage)/>}.into_any()),
                    "audio/wav"|"audio/mpeg"|"audio/ogg"|"audio/mp4"|"audio/webm"=>Some(view!{<audio controls preload="none" class="mcp-media" src=src></audio>}.into_any()),
                    _=>None,
                }
            }).collect_view()}
            {turn.artifacts.iter().map(|a|artifacts::card(ui,a)).collect_view()}
            {(!recalled.is_empty()).then(||view!{<small class="trace">{icon("book")}{tr(FormatKey::RecalledItems(&recalled))}</small>})}
            {turn.consulted.iter().enumerate().map(|(index, v)| {
                let path = turn.consulted.branch_path(index).unwrap_or_default();
                let stop = (active && v.status == BranchStatus::Running && v.stoppable).then(|| {
                    let key = v.stop_key();
                    view!{<button on:click=move|_|{
                        let room=ui.room.get_untracked();let peer=key.clone();
                        spawn_local(async move{if let Err(e)=call::<()>(Request::StopBranch{room,peer}).await{ui.error.set(e)}})
                    }>{tr(TextKey::StopBranch)}</button>}
                });
                view!{<details class="consult"><summary>{format!("{path} · {}",v.status.label())}</summary>
                    <b>{v.assignment.clone()}</b>{stop}<small>{v.tools.join(" → ")}</small>
                    {v.artifacts.iter().chain(&v.result_ref).map(|a|artifacts::card(ui,a)).collect_view()}
                    {v.output_schema.as_ref().map(|schema|view!{
                        <details class="consult-schema"><summary>{tr(TextKey::OutputSchema)}</summary><pre>{format!("{schema:#}")}</pre></details>
                    })}
                    {match v.result() {
                        Some(value) => view!{<pre>{format!("{value:#}")}</pre>}.into_any(),
                        None => view!{<p>{if v.status == BranchStatus::Failed { i18n::message(&v.reply) } else { v.reply.clone() }}</p>}.into_any()
                    }}
                </details>}
            }).collect_view()}
            {(!active&&!turn.answer.is_empty()).then(||attachments::speak(turn.answer.clone()))}
            <div class="answer">{turn.answer}{active.then(||view!{<i class="cursor"></i>})}</div>
            {has_error.then(||view!{<div class="issue">{i18n::message(&turn.error)}<button on:click=move|_|ui.draft.set(retry.clone())>{tr(TextKey::EditMessage)}</button></div>})}
            {can_execute.then(||view!{
                <button class="execute-plan" disabled=move||ui.pending.get()||!ui.draft.with(String::is_empty)||!ui.image.with(String::is_empty)
                    on:click=move|_|{
                        ui.mode.set(Some(untrack(execution_mode)));
                        ui.draft.set(tr(TextKey::ExecutePlanRequest).into());
                        ui.submit()
                    }>
                    {icon("right")}{tr(TextKey::ExecutePlan)}" · "{move||execution_mode().label()}
                </button>
            })}
            {timeline}
            {rating}
            {feedback}
        </article>
    }
}
impl Ui {
    pub(super) fn switch_impact(self) -> impl IntoView {
        let id = self.agent.get();
        let (plans, channels, grants) = self.state.with(|s| {
            let plans = s
                .data
                .desks
                .iter()
                .filter(|d| d.agent == id)
                .flat_map(|d| &d.schedules)
                .filter(|t| t.enabled)
                .count();
            (
                plans,
                s.channels.iter().filter(|c| c.agent == id).count(),
                s.grants.iter().filter(|g| g.agent == id).count(),
            )
        });
        (plans+channels+grants>0).then(||view!{
            <small>{format!("{} {plans} · {} {channels} · {} {grants} · {}",tr(TextKey::TaskSchedules),tr(TextKey::ChannelsPinned),tr(TextKey::RemoteScope),tr(TextKey::KeepPinned))}</small>
        })
    }
    fn switch_model(self, id: String) {
        self.menu.set(Menu::Closed);
        let mut agent = self.current();
        if agent.model != id {
            agent.model = id;
            self.apply(Request::SaveAgent { agent });
        }
    }
    fn skills(self) -> Vec<SkillCommand> {
        let agent = self.agent.get();
        let draft = self.draft.get();
        let text = draft.strip_prefix('/').unwrap_or_default();
        let (chain, fragment) = if let Some((head, _)) = text.split_once(char::is_whitespace) {
            (head, "")
        } else {
            text.rsplit_once('+').unwrap_or(("", text))
        };
        let chosen = chain
            .split('+')
            .map(|name| name.trim_start_matches('/'))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let prefix = fragment.trim_start_matches('/').to_lowercase();
        self.state.with(|s| {
            let Some(menu) = s.skill_menu.get(&agent) else {
                return vec![];
            };
            let direct = menu
                .iter()
                .any(|i| i.dispatch && chosen.contains(&i.name.as_str()));
            menu.iter()
                .filter(|i| {
                    i.name.to_lowercase().starts_with(&prefix) && !chosen.contains(&i.name.as_str())
                })
                .cloned()
                .map(|mut item| {
                    if chosen.len() >= MAX_SKILL_STEPS {
                        item.issue = tr(TextKey::SkillChainLimit).into();
                    } else if direct || (!chosen.is_empty() && item.dispatch) {
                        item.issue = tr(TextKey::DirectToolOnly).into();
                    }
                    item
                })
                .collect()
        })
    }
}

#[component]
fn ModelMenu(ui: Ui) -> impl IntoView {
    view! {
        <div class="popup popover shown">
            <p>{move||tr(FormatKey::AgentDefaultModel(&ui.current().display_name()))}</p>
            {move||ui.switch_impact()}
            {move||{
                let selected=ui.current().model;
                ui.state.with(|s|s.data.models.iter().map(|model|{
                    let id=model.id.clone();
                    let current=selected==id;
                    view!{<button disabled=move||ui.pending.get() on:click=move|_|ui.switch_model(id.clone())>
                        {icon("layers")}<div><span class="cut">{model.name.clone()}</span><small class="cut">{model.base.clone()}</small></div>
                        {current.then(||icon("check"))}
                    </button>}
                }).collect_view())
            }}
            <button class="more" on:click=move|_|ui.edit(Edit::Model(Model::default()))>{icon("plus")}{tr(TextKey::AddModel)}</button>
        </div>
    }
}

#[component]
pub(super) fn Chat(ui: Ui) -> impl IntoView {
    // Pick up edits made outside the app once when opening the menu, not on each keystroke.
    let skills_open = Memo::new(move |_| ui.menu.get() == Menu::Skills);
    Effect::new(move |_| {
        if skills_open.get() {
            let revision = ui.state.with_untracked(|s| s.revision);
            spawn_local(async move {
                if let Ok(Some(current)) =
                    call::<Option<Snapshot>>(Request::Changes { revision }).await
                    && skills_open.try_get_untracked() == Some(true)
                    && !ui.pending.get_untracked()
                    && ui.state.with_untracked(|s| s.revision == revision)
                {
                    ui.refresh(current);
                }
            });
        }
    });
    let empty = move || ui.room.get().is_empty();
    let placeholder = move || {
        tr(if empty() {
            TextKey::MessagePlaceholder
        } else {
            TextKey::MessageHistoryPlaceholder
        })
    };
    let busy = move || ui.state.with(|s| s.busy.contains(&ui.room.get()));
    let text = NodeRef::<leptos::html::Textarea>::new();
    let fill = move |value: &str| {
        ui.menu.set(Menu::Closed);
        ui.draft.set(value.into());
        if let Some(node) = text.get_untracked() {
            let _ = node.focus();
        }
    };
    let pick_skill = move |name: &str| {
        let draft = ui.draft.get_untracked();
        if draft.starts_with('/') && !draft.contains(char::is_whitespace) {
            let first = draft
                .rsplit_once('+')
                .map(|(head, _)| format!("{head}+"))
                .unwrap_or_else(|| "/".to_owned());
            fill(&format!("{first}{name} "));
        } else if draft.starts_with('/')
            && let Some((head, args)) = draft.split_once(char::is_whitespace)
        {
            fill(&format!("{head}+{name} {args}"));
        } else {
            fill(&format!("/{name} {}", draft.trim_start()));
        }
    };
    view! {
      <section class="chat" class:empty=empty>
        <Show when=empty>
          <div class="intro">
            <xihe-orbit aria-hidden="true"></xihe-orbit>
            <h1>{move||{
                let agent=ui.current();
                if agent.name.is_empty() || agent.is_default_assistant() {
                    tr(TextKey::XiheGreeting).into()
                } else {
                    tr(FormatKey::AgentGreeting(&agent.name))
                }
            }}</h1>
          </div>
        </Show>
        <div id="messages">
          <div class="measure">
            {move||ui.state.with(|s|s.data.rooms.iter().find(|r|r.id==ui.room.get()).map(|r|r.turns.clone()).unwrap_or_default()).into_iter().enumerate().map(|(index,turn)|entry(turn,Some(index),ui)).collect_view()}
            {move||ui.live.get().map(|turn|entry(turn,None,ui))}
          </div>
        </div>
        <div class="dock">
          <div class="compose">
            {attachments::preview(ui)}
            <textarea node_ref=text aria-label=tr(TextKey::Message) placeholder=placeholder prop:value=move||ui.draft.get()
              on:input=move|e|{
                let draft=event_target_value(&e);
                ui.history.set_value(Default::default());
                ui.menu.set(if draft.starts_with('/') && !draft.contains(char::is_whitespace){Menu::Skills}else{Menu::Closed});
                ui.draft.set(draft)
              } on:keydown=move|e|{
                if e.is_composing() || e.key_code()==229 {
                    return;
                }
                match e.key().as_str() {
                    "ArrowUp" => ui.browse_history(&e, Direction::Older),
                    "ArrowDown" => ui.browse_history(&e, Direction::Newer),
                    "Tab" if e.shift_key() && !e.ctrl_key() && !e.meta_key() && !e.alt_key()
                        && !busy() && !ui.pending.get_untracked() => {
                        e.prevent_default();
                        ui.cycle_mode();
                    }
                    "Enter" if !e.shift_key() => {
                        e.prevent_default();
                        if ui.menu.get_untracked()==Menu::Skills && ui.draft.with_untracked(|s|s=="/" || s.ends_with('+')){
                            if let Some(item)=ui.skills().into_iter().find(|i|i.issue.is_empty()){pick_skill(&item.name)}
                        }else if !busy(){ui.submit()}
                    }
                    _ => {}
                }
              }></textarea>
            <div class="tools">
              {attachments::attach_file(ui)}
              <modes::ModePicker ui text/>
              <button class="route menu-trigger" title=tr(TextKey::ChangeAgentModel) aria-expanded=move||(ui.menu.get()==Menu::Models).to_string() on:click=move|_|{
                  if ui.state.with_untracked(|s|s.data.models.is_empty()){ui.edit(Edit::Model(Model::default()))}
                  else{ui.toggle(Menu::Models)}
              }>
                {icon("layers")}<span class="cut">{move||ui.model().map(|m|m.name).unwrap_or_else(||tr(TextKey::ConnectModel).into())}</span>{icon("down")}
              </button>
              <span class="sep"></span>
              <button class="menu-trigger skill-trigger" title=tr(TextKey::Skills) aria-label=tr(TextKey::Skills) aria-expanded=move||(ui.menu.get()==Menu::Skills).to_string() on:click=move|_|ui.toggle(Menu::Skills)>{icon("skill")}<span>{tr(TextKey::Skills)}</span></button>
              {attachments::dictation(ui)}
              <button class="send" aria-label=move||if busy(){tr(TextKey::Stop)}else{tr(TextKey::Send)} disabled=move||ui.pending.get()||(!busy()&&ui.draft.get().trim().is_empty()) on:click=move|_|ui.submit()>
              {move||icon(if busy(){"stop"}else{"up"})}</button>
            </div>
            <Show when=move||ui.menu.get()==Menu::Models><ModelMenu ui/></Show>
            <Show when=move||ui.menu.get()==Menu::Skills>
              <div class="popup popover shown" data-cat="skill">
                <p>{tr(TextKey::SkillChainHint)}</p>
                {move||{
                    let names=ui.skills();
                    if names.is_empty(){return view!{<p>{if ui.draft.get().len()>1{tr(TextKey::NoMatchingSkills)}else{tr(TextKey::NoEnabledSkills)}}</p>}.into_any()}
                    names.into_iter().map(|item|{
                        let label=format!("/{}",item.name);
                        let blocked=!item.issue.is_empty();
                        let help=item.help();
                        view!{<button disabled=blocked title=help.clone() aria-label=label.clone() on:click=move|_|pick_skill(&item.name)>{icon("skill")}<div class="cut"><span>{label.clone()}</span><small class="cut">{help.clone()}</small></div></button>}
                    }).collect_view().into_any()
                }}
                <button class="more" on:click=move|_|ui.goto(Route::Skills)>{icon("store")}{tr(TextKey::ManageSkillsAndPlugins)}</button>
              </div>
            </Show>
          </div>
          <Show when=empty>
            <div class="ideas">
              {[("pen",tr(TextKey::PolishText),tr(TextKey::PolishTextPrompt)),("code",tr(TextKey::ReviewCode),tr(TextKey::ReviewCodePrompt)),("book",tr(TextKey::Summarize),tr(TextKey::SummarizePrompt)),("bulb",tr(TextKey::Brainstorm),tr(TextKey::BrainstormPrompt))].into_iter().map(|(symbol,name,prompt)|view!{
               <button on:click=move|_|fill(prompt)>{icon(symbol)}{name}</button>
              }).collect_view()}
            </div>
          </Show>
        </div>
      </section>
    }
}
