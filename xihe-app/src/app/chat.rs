use super::*;
use i18n::LogText;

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
        self.pending.set(true);
        self.error.set(String::new());
        spawn_local(async move {
            let request = if image.is_empty() {
                Request::Send {
                    agent,
                    room,
                    text: text.clone(),
                }
            } else {
                Request::Vision {
                    agent,
                    room,
                    text: text.clone(),
                    image,
                }
            };
            match call::<String>(request).await {
                Ok(id) => {
                    self.room.set(id.clone());
                    self.draft.set(String::new());
                    self.image.set(String::new());
                    self.live.set(Some(Turn {
                        question: text,
                        ..Default::default()
                    }));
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
fn approval(ui: Ui, request: ToolApproval) -> impl IntoView {
    let waiting = RwSignal::new(false);
    let id = StoredValue::new(request.id);
    let room = StoredValue::new(ui.room.get_untracked());
    let decide = move |allow| {
        if waiting.get_untracked() {
            return;
        }
        waiting.set(true);
        let request = Request::DecideMcp {
            room: room.get_value(),
            id: id.get_value(),
            allow,
        };
        spawn_local(async move {
            if let Err(e) = call::<()>(request).await {
                ui.error.set(e);
                waiting.try_set(false);
            }
        });
    };
    view! {
        <section class="notice mcp-approval"><b>{tr(FormatKey::AllowTool(&request.name))}</b>
            <pre>{request.arguments}</pre>
            <small>{tr(TextKey::ApprovalTimeoutHint)}</small>
            <div class="mcp-actions">
                <button disabled=move||waiting.get() on:click=move|_|decide(false)>{tr(TextKey::Deny)}</button>
                <button disabled=move||waiting.get() on:click=move|_|decide(true)>{tr(TextKey::AllowOnce)}</button>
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
    view! {
        <article>
            <div class="question">{turn.question}</div>
            <div class="author"><img src="public/mark.svg" alt=""/>{name}</div>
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
            {(!recalled.is_empty()).then(||view!{<small class="trace">{icon("book")}{tr(FormatKey::RecalledItems(&recalled))}</small>})}
            {turn.consulted.into_iter().map(|v|view!{<details class="consult"><summary>{format!("{} · {}",v.name,v.status.label())}</summary><b>{v.assignment}</b>
                {(active&&v.status==BranchStatus::Running&&v.tools.is_empty()).then(||view!{
                    <button on:click=move|_|{
                        let room=ui.room.get_untracked();let peer=v.peer.clone();
                        spawn_local(async move{if let Err(e)=call::<()>(Request::StopBranch{room,peer}).await{ui.error.set(e)}})
                    }>{tr(TextKey::StopBranch)}</button>})}
                <small>{v.tools.join(" → ")}</small><p>{v.reply}</p></details>}).collect_view()}
            {(!active&&!turn.answer.is_empty()).then(||attachments::speak(turn.answer.clone()))}
            <div class="answer">{turn.answer}{active.then(||view!{<i class="cursor"></i>})}</div>
            {has_error.then(||view!{<div class="issue">{i18n::message(&turn.error)}<button on:click=move|_|ui.draft.set(retry.clone())>{tr(TextKey::EditMessage)}</button></div>})}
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
            <textarea node_ref=text aria-label=tr(TextKey::Message) placeholder=tr(TextKey::MessagePlaceholder) prop:value=move||ui.draft.get()
              on:input=move|e|{
                let draft=event_target_value(&e);
                ui.menu.set(if draft.starts_with('/') && !draft.contains(char::is_whitespace){Menu::Skills}else{Menu::Closed});
                ui.draft.set(draft)
              } on:keydown=move|e|{
                if e.key()=="Enter"&&!e.shift_key()&&!e.is_composing()&&e.key_code()!=229{
                    e.prevent_default();
                    if ui.menu.get_untracked()==Menu::Skills && (ui.draft.get_untracked()=="/" || ui.draft.get_untracked().ends_with('+')){
                        if let Some(item)=ui.skills().into_iter().find(|i|i.issue.is_empty()){pick_skill(&item.name)}
                    }else if !busy(){ui.submit()}
                }
              }></textarea>
            <div class="tools">
              <button class="route menu-trigger" title=tr(TextKey::ChangeAgentModel) aria-expanded=move||(ui.menu.get()==Menu::Models).to_string() on:click=move|_|{
                  if ui.state.with_untracked(|s|s.data.models.is_empty()){ui.edit(Edit::Model(Model::default()))}
                  else{ui.toggle(Menu::Models)}
              }>
                {icon("layers")}<span class="cut">{move||ui.model().map(|m|m.name).unwrap_or_else(||tr(TextKey::ConnectModel).into())}</span>{icon("down")}
              </button>
              <span class="sep"></span>
              <button class="menu-trigger" aria-expanded=move||(ui.menu.get()==Menu::Skills).to_string() on:click=move|_|ui.toggle(Menu::Skills)>{icon("skill")}{tr(TextKey::Skills)}</button>
              {attachments::controls(ui)}
              <span class="enter">"Enter ↵"</span>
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
