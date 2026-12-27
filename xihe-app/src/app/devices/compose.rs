use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

impl KindLabel for Kind {
    fn label(&self) -> &'static str {
        tr(match self {
            Self::Board => MeshJob,
            Self::Notice => MeshJobNotice,
            Self::Ask => MeshAsk,
            Self::Review => MeshReview,
            Self::Draft => MeshDraft,
            Self::Web => MeshWeb,
            Self::Chat => MeshChat,
            Self::Skill => MeshSkill,
            Self::Memory => MeshMemory,
            Self::Experience => MeshExperience,
        })
    }
}

impl Link {
    // Only project plain text. Do not serialize a Room, Desk, tool call or agent profile.
    fn sources(self, kind: &Kind) -> Vec<(String, String)> {
        let a = self.ui.current();
        self.ui.state.with(|s| match kind {
            Kind::Chat => s
                .data
                .rooms
                .iter()
                .filter(|r| {
                    r.agent == a.id
                        && (s
                            .digests
                            .get(&r.id)
                            .is_some_and(|d| d.shareable.contains(&a.model))
                            || r.turns
                                .iter()
                                .any(|t| t.error.is_empty() && t.model == a.model))
                })
                .map(|r| (r.title.clone(), r.id.clone()))
                .collect(),
            Kind::Memory | Kind::Skill => s
                .data
                .desk(&a.id, &a.model)
                .into_iter()
                .flat_map(|d| &d.entries)
                .filter(|k| k.active && k.skill == (*kind == Kind::Skill))
                .map(|k| (k.title.clone(), k.body.clone()))
                .collect(),
            Kind::Experience => s
                .learning
                .get(&a.id)
                .filter(|p| !p.paused && !p.active.is_empty())
                .map(|p| vec![(a.name, p.active.join(" → "))])
                .unwrap_or_default(),
            _ => Vec::new(),
        })
    }

    fn load_chat(
        self,
        id: String,
        reading: RwSignal<bool>,
        title: RwSignal<String>,
        text: RwSignal<String>,
    ) {
        let agent = self.ui.current();
        let version = self
            .ui
            .state
            .with_untracked(|s| (s.runtime.clone(), s.revision));
        let original = (title.get_untracked(), text.get_untracked());
        reading.set(true);
        spawn_local(async move {
            let page = call::<Vec<Room>>(Request::RoomPage {
                ids: vec![id.clone()],
            })
            .await;
            if reading.try_set(false).is_some()
                || self.ui.current() != agent
                || self
                    .ui
                    .state
                    .with_untracked(|s| s.runtime != version.0 || s.revision != version.1)
                || original != (title.get_untracked(), text.get_untracked())
            {
                return;
            }
            match page {
                Ok(rooms) => {
                    if let Some(room) = rooms
                        .into_iter()
                        .find(|r| r.id == id && r.agent == agent.id)
                    {
                        let body = room
                            .turns
                            .iter()
                            .filter(|t| t.error.is_empty() && t.model == agent.model)
                            .map(|t| format!("{}\n{}", t.question, t.answer))
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        title.set(room.title);
                        text.set(body);
                    }
                }
                Err(e) => self.ui.error.set(e),
            }
        });
    }

    pub(super) fn composer(self) -> impl IntoView {
        let kinds = [
            Kind::Ask,
            Kind::Review,
            Kind::Web,
            Kind::Draft,
            Kind::Chat,
            Kind::Memory,
            Kind::Skill,
            Kind::Experience,
            Kind::Board,
        ];
        let mode = RwSignal::new(Kind::Ask);
        let title = RwSignal::new(String::new());
        let text = RwSignal::new(String::new());
        let image = RwSignal::new(String::new());
        let reading = RwSignal::new(false);
        let delay = RwSignal::new(0u32);
        let checked = RwSignal::new(Vec::<String>::new());
        let peers = Memo::new(move |_| {
            self.state.with(|s| {
                s.peers
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect::<Vec<_>>()
            })
        });
        let sources = Memo::new(move |_| self.sources(&mode.get()));
        let choices = kinds.clone();
        let upload = move |ev| {
            let input = event_target::<web_sys::HtmlInputElement>(&ev);
            let Some(file) = input.files().and_then(|v| v.get(0)) else {
                return;
            };
            input.set_value("");
            if !matches!(file.type_().as_str(), "image/jpeg" | "image/png")
                || file.size() > 384. * 1024.
            {
                self.ui.error.set(tr(MeshImageError).into());
                return;
            }
            reading.set(true);
            spawn_local(async move {
                match JsFuture::from(file.array_buffer()).await {
                    Ok(buffer) => {
                        image.try_set(format!(
                            "data:{};base64,{}",
                            file.type_(),
                            STANDARD.encode(js_sys::Uint8Array::new(&buffer).to_vec())
                        ));
                    }
                    Err(_) => self.ui.error.set(tr(MeshImageError).into()),
                }
                reading.try_set(false);
            })
        };
        view! {
            <details class="mesh-panel mesh-send">
              <summary>{icon("up")}{tr(MeshSend)}{icon("down")}</summary>
              <small>{move||self.agent_label()}</small>
              <form on:submit=move|e|{
                  e.prevent_default();
                  let a=self.ui.current();
                  let content=Content{kind:mode.get_untracked(),text:text.get_untracked(),title:title.get_untracked(),
                    image:if mode.get_untracked()==Kind::Ask {image.get_untracked()}else{String::new()}};
                  self.update(Action::Send{peers:checked.get_untracked(),content,agent:a.id,model:a.model,delay:delay.get_untracked()},move||{
                      text.try_set(String::new());title.try_set(String::new());image.try_set(String::new());delay.try_set(0);
                  });
              }>
                <div class="mesh-fields">
                    <label>{tr(MeshWork)}
                      <select disabled=move||reading.get() on:change=move|e|{
                          let idx:usize=event_target_value(&e).parse().unwrap_or_default();
                          mode.set(choices[idx].clone());
                          title.set(String::new());text.set(String::new());image.set(String::new());
                          checked.update(|p|p.truncate(1));
                      }>{kinds.into_iter().enumerate().map(|(i,k)|view!{<option value=i.to_string()>{k.label()}</option>}).collect_view()}</select>
                    </label>
                    <label>{tr(MeshDelay)}<input type="number" min="0" max="525600" prop:value=move||delay.get().to_string()
                        on:input=move|e|delay.set(event_target_value(&e).parse().unwrap_or_default())/></label>
                </div>
                <div class="mesh-choices" role="group" aria-label=tr(MeshSelect)>
                    {move||peers.get().into_iter().map(|(id,name)|{
                        let key=id.clone();
                        view!{<label class="inline"><input type="checkbox" prop:checked=move||checked.with(|v|v.contains(&key))
                            on:change=move|e|checked.update(|v|{
                                if event_target_checked(&e){if mode.get_untracked()!=Kind::Ask{v.clear()}v.push(id.clone())}
                                else{v.retain(|s|s!=&id)}
                            })/>{name}</label>}
                    }).collect_view()}
                </div>
                <Show when=move||mode.get()==Kind::Board><small>{tr(MeshJobHint)}</small>
                    <button type="button" disabled=move||!text.get().is_empty() on:click=move|_|text.set("/jobs".into())>{tr(MyJobs)}</button>
                    <small>"/status ID · /result ID 1"</small>
                </Show>
                <small>{move||tr(if mode.get()==Kind::Review{MeshRemote}else{MeshHint})}</small>
                <Show when=move||!sources.with(Vec::is_empty)>
                  <select disabled=move||reading.get() aria-label=tr(MeshPick) on:change=move|e|{
                      let input=event_target::<web_sys::HtmlSelectElement>(&e);
                      if let Ok(idx)=input.value().parse::<usize>() && let Some((label,body))=sources.get_untracked().get(idx){
                          if mode.get_untracked()==Kind::Chat {
                              self.load_chat(body.clone(),reading,title,text);
                          }else{
                              title.set(label.clone());text.set(body.clone());
                          }
                      }
                      input.set_value("");
                  }>
                    <option value="">{tr(MeshPick)}</option>
                    {move||sources.get().into_iter().enumerate().map(|(i,(title,_))|view!{<option value=i.to_string()>{title}</option>}).collect_view()}
                  </select>
                </Show>
                <label>{tr(MeshLabel)}<input maxlength=128 prop:value=move||title.get() on:input=move|e|title.set(event_target_value(&e))/></label>
                <label>{tr(TaskContent)}<textarea required rows=4 prop:value=move||text.get() on:input=move|e|text.set(event_target_value(&e))></textarea></label>
                <Show when=move||mode.get()==Kind::Ask>
                    <label>{tr(MeshImage)}<input type="file" accept="image/png,image/jpeg" disabled=move||reading.get() on:change=upload/></label>
                    <Show when=move||!image.with(String::is_empty)>
                        <img alt=tr(MeshPhoto) src=move||image.get()/>
                        <button type="button" on:click=move|_|image.set(String::new())>{tr(MeshDrop)}</button>
                    </Show>
                </Show>
                <button class="on" disabled=move||self.pending.get()||reading.get()||checked.with(Vec::is_empty)||text.with(|v|v.trim().is_empty())>{tr(Send)}</button>
              </form>
            </details>
        }
    }
}
