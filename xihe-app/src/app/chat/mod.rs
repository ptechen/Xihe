mod approval;
mod message;
use message::entry;
mod transcript;
use super::*;
use i18n::LogText;
use input_history::{BrowseHistory, Direction};
use trajectory::BranchPath;

impl Ui {
    fn submit(self) {
        if self.pending.get_untracked()
            || untrack(|| self.sending())
            || untrack(|| self.interrupted()).is_some()
        {
            return;
        }
        self.menu.set(Menu::Closed);
        let room = self.session.room.get_untracked();
        if untrack(|| self.busy()) {
            spawn_local(async move {
                if let Err(e) = call::<()>(Request::Stop { room }).await {
                    self.error.set(e)
                }
            });
            return;
        }
        let text = self.composer.text.get_untracked();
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
        let image = self.composer.image.get_untracked();
        let agent = self.session.agent.get_untracked();
        let mode = untrack(|| self.permission_mode());
        let key = self.scope();
        let version = self.begin_send(key.clone());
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
                    self.accepted(&key, version, id.clone(), turn);
                    self.track_run(id);
                }
                Err(e) => self.error.set(e),
            }
            self.end_send(&key);
        })
    }
}

impl Ui {
    pub(super) fn switch_impact(self) -> impl IntoView {
        let id = self.session.agent.get();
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
        let agent = self.session.agent.get();
        let draft = self.composer.text.get();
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
                if let Ok(Some(current)) = ui
                    .fetch::<Option<Snapshot>>(Request::Changes { revision })
                    .await
                    && skills_open.try_get_untracked() == Some(true)
                    && !ui.pending.get_untracked()
                    && ui.state.with_untracked(|s| s.revision == revision)
                {
                    ui.refresh(current);
                }
            });
        }
    });
    let empty = move || ui.session.room.get().is_empty();
    let placeholder = move || {
        tr(if empty() {
            TextKey::MessagePlaceholder
        } else {
            TextKey::MessageHistoryPlaceholder
        })
    };
    let busy = move || ui.busy();
    let text = NodeRef::<leptos::html::Textarea>::new();
    ui.restore_selection(text);
    let fill = move |value: &str| {
        ui.edited();
        ui.menu.set(Menu::Closed);
        ui.composer.text.set(value.into());
        if let Some(node) = text.get_untracked() {
            let _ = node.focus();
        }
    };
    let pick_skill = move |name: &str| {
        let draft = ui.composer.text.get_untracked();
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
        <transcript::Transcript ui/>
        <div class="dock">
          <div class="compose">
            {move||ui.interrupted().map(|msg|view!{
                <div class="notice sync-issue" role="alert">{i18n::message(&msg)}
                    <button on:click=move|_|ui.track_run(ui.session.room.get_untracked())>{tr(TextKey::Retry)}</button>
                </div>
            })}
            {attachments::preview(ui)}
            <textarea node_ref=text aria-label=tr(TextKey::Message) placeholder=placeholder prop:value=move||ui.composer.text.get()
              on:blur=move|e|ui.remember_selection(&event_target(&e)) on:input=move|e|{
                ui.edited();
                let draft=event_target_value(&e);
                ui.composer.history.set_value(Default::default());
                ui.menu.set(if draft.starts_with('/') && !draft.contains(char::is_whitespace){Menu::Skills}else{Menu::Closed});
                ui.composer.text.set(draft)
              } on:keydown=move|e|{
                if e.is_composing() || e.key_code()==229 {
                    return;
                }
                match e.key().as_str() {
                    "ArrowUp" => ui.browse_history(&e, Direction::Older),
                    "ArrowDown" => ui.browse_history(&e, Direction::Newer),
                    "Tab" if e.shift_key() && !e.ctrl_key() && !e.meta_key() && !e.alt_key()
                        && !busy() && !ui.sending() && !ui.pending.get_untracked() => {
                        e.prevent_default();
                        ui.cycle_mode();
                    }
                    "Enter" if !e.shift_key() => {
                        e.prevent_default();
                        if ui.menu.get_untracked()==Menu::Skills && ui.composer.text.with_untracked(|s|s=="/" || s.ends_with('+')){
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
              <button class="send" aria-label=move||if busy(){tr(TextKey::Stop)}else{tr(TextKey::Send)} disabled=move||ui.pending.get()||ui.sending()||ui.interrupted().is_some()||(!busy()&&ui.composer.text.with(|v|v.trim().is_empty())) on:click=move|_|ui.submit()>
              {move||icon(if busy(){"stop"}else{"up"})}</button>
            </div>
            <Show when=move||ui.menu.get()==Menu::Models><ModelMenu ui/></Show>
            <Show when=move||ui.menu.get()==Menu::Skills>
              <div class="popup popover shown" data-cat="skill">
                <p>{tr(TextKey::SkillChainHint)}</p>
                {move||{
                    let names=ui.skills();
                    if names.is_empty(){return view!{<p>{if ui.composer.text.get().len()>1{tr(TextKey::NoMatchingSkills)}else{tr(TextKey::NoEnabledSkills)}}</p>}.into_any()}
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
