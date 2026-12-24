use super::*;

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
        let agent = self.agent.get_untracked();
        self.pending.set(true);
        self.error.set(String::new());
        spawn_local(async move {
            match call::<String>(Request::Send {
                agent,
                room,
                text: text.clone(),
            })
            .await
            {
                Ok(id) => {
                    self.room.set(id.clone());
                    self.draft.set(String::new());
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
fn entry(turn: Turn, index: Option<usize>, ui: Ui) -> impl IntoView {
    let active = index.is_none();
    let feedback = index
        .zip(turn.experience)
        .and_then(|(i, seq)| learning::feedback(ui, i, seq));
    let release = turn
        .evolution
        .as_ref()
        .and_then(|e| e.release.as_ref())
        .map(|v| format!("本地适配器 · {}", v.chars().take(8).collect::<String>()));
    let name = ui.current().name;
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
            {(!recalled.is_empty()).then(||view!{<small class="trace">{icon("book")}{format!("参考了 {recalled}")}</small>})}
            {turn.consulted.into_iter().map(|v|view!{<details class="consult"><summary>{format!("{} · 查看协作意见",v.name)}</summary><b>{v.assignment}</b><small>{v.tools.join(" → ")}</small><p>{v.reply}</p></details>}).collect_view()}
            <div class="answer">{turn.answer}{active.then(||view!{<i class="cursor"></i>})}</div>
            {has_error.then(||view!{<div class="issue">{turn.error}<button on:click=move|_|ui.draft.set(retry.clone())>"重新编辑"</button></div>})}
            {feedback}
        </article>
    }
}
impl Ui {
    fn switch_model(self, id: String) {
        self.menu.set(Menu::Closed);
        let mut agent = self.current();
        if agent.model != id {
            agent.model = id;
            self.apply(Request::SaveAgent { agent });
        }
    }
    fn skills(self) -> Vec<String> {
        let a = self.current();
        let active = a.addons;
        self.state.with(|s| {
            s.data
                .addons
                .iter()
                .filter(|a| active.contains(&a.id))
                .flat_map(|a| a.skills.iter().cloned())
                .chain(
                    s.data
                        .desk(&a.id, &a.model)
                        .into_iter()
                        .filter(|_| !s.learning.get(&a.id).is_some_and(|p| p.paused))
                        .flat_map(|d| {
                            d.entries
                                .iter()
                                .filter(|e| e.skill && e.active)
                                .map(|e| e.title.clone())
                        }),
                )
                .collect()
        })
    }
}

#[component]
fn ModelMenu(ui: Ui) -> impl IntoView {
    view! {
        <div class="popup popover shown">
            <p>{move||format!("{}的默认模型",ui.current().name)}</p>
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
            <button class="more" on:click=move|_|ui.edit(Edit::Model(Model::default()))>{icon("plus")}"添加模型"</button>
        </div>
    }
}

#[component]
pub(super) fn Chat(ui: Ui) -> impl IntoView {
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
        let tail = if draft == "/" { "" } else { draft.trim_start() };
        fill(&format!("/{name} {tail}"));
    };
    view! {
      <section class="chat" class:empty=empty>
        <Show when=empty>
          <div class="intro">
            <xihe-orbit aria-hidden="true"></xihe-orbit>
            <h1>{move||{
                let name=ui.current().name;
                if name.is_empty()||name=="羲和助手"{"你好，我是羲和".into()}else{format!("你好，我是{name}")}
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
            <textarea node_ref=text aria-label="消息" placeholder="输入消息，或按 / 选择技能" prop:value=move||ui.draft.get()
              on:input=move|e|{
                let draft=event_target_value(&e);
                ui.menu.set(if draft=="/"{Menu::Skills}else{Menu::Closed});
                ui.draft.set(draft)
              } on:keydown=move|e|{
                if e.key()=="Enter"&&!e.shift_key()&&!e.is_composing()&&e.key_code()!=229{
                    e.prevent_default();
                    if ui.menu.get_untracked()==Menu::Skills && ui.draft.get_untracked()=="/"{
                        if let Some(name)=ui.skills().first(){pick_skill(name)}
                    }else if !busy(){ui.submit()}
                }
              }></textarea>
            <div class="tools">
              <button class="route menu-trigger" title="切换当前智能体的默认模型" aria-expanded=move||(ui.menu.get()==Menu::Models).to_string() on:click=move|_|{
                  if ui.state.with_untracked(|s|s.data.models.is_empty()){ui.edit(Edit::Model(Model::default()))}
                  else{ui.toggle(Menu::Models)}
              }>
                {icon("layers")}<span class="cut">{move||ui.model().map(|m|m.name).unwrap_or_else(||"连接模型".into())}</span>{icon("down")}
              </button>
              <span class="sep"></span>
              <button class="menu-trigger" aria-expanded=move||(ui.menu.get()==Menu::Skills).to_string() on:click=move|_|ui.toggle(Menu::Skills)>{icon("skill")}"技能"</button>
              <span class="enter">"Enter ↵"</span>
              <button class="send" aria-label=move||if busy(){"停止"}else{"发送"} disabled=move||ui.pending.get()||(!busy()&&ui.draft.get().trim().is_empty()) on:click=move|_|ui.submit()>
              {move||icon(if busy(){"stop"}else{"up"})}</button>
            </div>
            <Show when=move||ui.menu.get()==Menu::Models><ModelMenu ui/></Show>
            <Show when=move||ui.menu.get()==Menu::Skills>
              <div class="popup popover shown" data-cat="skill">
                {move||{
                    let names=ui.skills();
                    if names.is_empty(){return view!{<p>"当前智能体还没有启用技能"</p>}.into_any()}
                    names.into_iter().map(|name|{let label=format!("/{name}");
                        view!{<button on:click=move|_|pick_skill(&name)>{icon("skill")}<span class="cut">{label}</span></button>}
                    }).collect_view().into_any()
                }}
                <button class="more" on:click=move|_|ui.goto("扩展市场")>{icon("store")}"管理技能与插件"</button>
              </div>
            </Show>
          </div>
          <Show when=empty>
            <div class="ideas">
              {[("pen","写作润色","请帮我润色以下内容，保留原意，让表达更简洁。\n"),("code","代码分析","请检查下面的代码，说明潜在问题并给出修复建议。\n"),("book","总结资料","请提炼这份材料的核心结论、关键证据和待确认的问题。\n"),("bulb","头脑风暴","请围绕下面的主题，提出五个不同方向的创意。\n")].into_iter().map(|(symbol,name,prompt)|view!{
               <button on:click=move|_|fill(prompt)>{icon(symbol)}{name}</button>
              }).collect_view()}
            </div>
          </Show>
        </div>
      </section>
    }
}
