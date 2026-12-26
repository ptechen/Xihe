use super::*;

pub(super) trait Appearance {
    fn restore_theme(&self);
    fn toggle_theme(&self);
}

const THEME_KEY: &str = "xihe.theme";

fn apply_theme(light: bool) {
    if let Some(root) = document().document_element() {
        root.set_class_name(if light { "paper" } else { "" });
    }
    // Keep native menus and the macOS title bar in sync with the workspace.
    spawn_local(async move {
        let theme = if light { "light" } else { "dark" };
        let args = serde_json::json!({"theme":theme})
            .serialize(&serde_wasm_bindgen::Serializer::json_compatible());
        if let Ok(args) = args {
            let _ = invoke("plugin:app|set_app_theme", args).await;
        }
    });
}

impl Appearance for web_sys::Window {
    fn restore_theme(&self) {
        let theme = self
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(THEME_KEY).ok().flatten());
        apply_theme(theme.as_deref() == Some("silver"));
    }
    fn toggle_theme(&self) {
        let light = document()
            .document_element()
            .is_some_and(|root| root.class_name() != "paper");
        apply_theme(light);
        if let Ok(Some(storage)) = self.local_storage() {
            let _ = storage.set_item(THEME_KEY, if light { "silver" } else { "ember" });
        }
    }
}

#[component]
pub(super) fn Sidebar(ui: Ui) -> impl IntoView {
    let filter = RwSignal::new(String::new());
    let matches = RwSignal::new(Vec::<String>::new());
    let limit = RwSignal::new(50usize);
    Effect::new(move || {
        let query = filter.get().trim().to_lowercase();
        limit.set(50);
        matches.set(vec![]);
        if !query.is_empty() && ui.state.with(|s| !s.archived.is_empty()) {
            spawn_local(async move {
                TimeoutFuture::new(200).await;
                if filter.get_untracked().trim().to_lowercase() != query {
                    return;
                }
                if let Ok(ids) = call::<Vec<String>>(Request::SearchRooms {
                    query: query.clone(),
                })
                .await
                    && filter.get_untracked().trim().to_lowercase() == query
                {
                    matches.set(ids)
                }
            })
        }
    });
    let field = NodeRef::<leptos::html::Input>::new();
    let search = move |_| {
        ui.searching.update(|active| *active = !*active);
        filter.set(String::new());
        request_animation_frame(move || {
            if let Some(input) = field.get_untracked() {
                let _ = input.focus();
            }
        });
    };
    view! {
      <aside>
        <div class="brand">
          <div class="sign"><img src="public/mark.svg" alt="Xihe"/></div>
          <div class="word" aria-hidden="true" inner_html=include_str!("word.svg")></div>
          <button class="fold" aria-label=tr(TextKey::CollapseSidebar) title=tr(TextKey::CollapseSidebar) on:click=move|_|{ui.compact.set(true);ui.mobile.set(false)}>{icon("panel")}</button>
        </div>
        <button class="create" aria-label=tr(TextKey::NewChat) on:click=move|_|ui.open(String::new(),ui.agent.get_untracked())>{icon("plus")}{tr(TextKey::NewChat)}<kbd>"⌘ N"</kbd></button>
        <nav aria-label=tr(TextKey::MainNavigation)>{Route::SIDEBAR.into_iter().map(|(page,label,glyph)|view!{
            <button class:picked=move||ui.page.get().section()==page
                aria-current=move||(ui.page.get().section()==page).then_some("page")
                on:click=move|_|ui.goto(page)>{icon(glyph)}{tr(label)}</button>
        }).collect_view()}</nav>
        <div class="records">
          <Show when=move||ui.searching.get() fallback=||tr(TextKey::RecentChats)>
            <input class="filter" type="search" aria-label=tr(TextKey::SearchChats) placeholder=tr(TextKey::SearchChats) node_ref=field on:input=move|e|filter.set(event_target_value(&e))/>
          </Show>
          <button aria-label=move||if ui.searching.get(){tr(TextKey::CloseSearch)}else{tr(TextKey::SearchChats)} on:click=search>
            {move||icon(if ui.searching.get(){"close"}else{"search"})}
          </button>
        </div>
        <div class="recent">
        {move||{
            let keyword=if ui.searching.get(){filter.get().trim().to_lowercase()}else{String::new()};
            let rooms=ui.state.with(|s|s.data.rooms.iter()
                .filter(|r|keyword.is_empty() || matches.with(|ids|ids.contains(&r.id)) || r.title.to_lowercase().contains(&keyword) ||
                    r.turns.iter().any(|t|t.question.to_lowercase().contains(&keyword)||t.answer.to_lowercase().contains(&keyword)))
                .map(|r|(r.id.clone(),r.agent.clone(),r.title.clone(),s.busy.contains(&r.id))).collect::<Vec<_>>());
            if rooms.is_empty(){return view!{<p>{if keyword.is_empty(){tr(TextKey::NoChats)}else{tr(TextKey::NoChatsFound)}}</p>}.into_any()}
            let more=rooms.len()>limit.get();
            let list=rooms.into_iter().take(limit.get()).map(|(id,agent,title,busy)|{
                let key=id.clone();let del=id.clone();let name=title.clone();
                view!{<div class="room" class:active=move||ui.room.get()==key&&ui.page.get()==Route::Chat>
                    <button title=title.clone() on:click=move|_|ui.open(id.clone(),agent.clone())>{icon(if busy{"clock"}else{"chat"})}<span class="cut">{title.clone()}</span></button>
                    <button class="remove" aria-label=tr(TextKey::DeleteChat) on:click=move|_|ui.edit(Edit::Delete("room".into(),del.clone(),name.clone()))>{icon("delete")}</button>
                </div>}
            }).collect_view();
            view!{{list}{more.then(||view!{<button on:click=move|_|limit.update(|n|*n+=50)>{tr(TextKey::OlderRooms)}</button>})}}.into_any()
        }}</div>
        <div class="workspace">
          <div class="terminal">{icon("computer")}</div>
          <div>{tr(TextKey::LocalWorkspace)}<updater::CheckButton ui/></div>
          <button title=tr(TextKey::Models) aria-label=tr(TextKey::ConfigureModels) on:click=move|_|ui.goto(Route::Models)>{icon("tune")}</button>
        </div>
      </aside>
    }
}

#[component]
pub(super) fn Header(ui: Ui) -> impl IntoView {
    let opened = move || ui.menu.get() == Menu::Agents;
    let extensions = Memo::new(move |_| {
        let agent = ui.current();
        ui.state.with(|s| s.extension_count(&agent))
    });
    view! {
      <header>
        <button aria-label=tr(TextKey::OpenNavigation) class="unfold" on:click=move|_|{ui.compact.set(false);ui.mobile.set(true)}>{icon("panel")}</button>
        <div class="agent-picker">
          <button class="who menu-trigger" aria-label=tr(TextKey::CurrentAgent) aria-expanded=move||opened().to_string() on:click=move|_|ui.toggle(Menu::Agents)>
            <div class="cube">{icon("model")}</div>
            <span class="cut">{move||ui.current().display_name()}</span>{icon("down")}
          </button>
          <Show when=opened>
            <div class="agentsMenu popup">
              {move||ui.state.with(|s|s.data.agents.iter().map(|a|{
                  let id=a.id.clone();
                  let draft_id=id.clone();
                  let current=id==ui.agent.get();
                  let model=s.data.models.iter().find(|m|m.id==a.model).map(|m|m.name.clone()).unwrap_or(tr(TextKey::NoModelConnected).into());
                  view!{<button class:draft=move||ui.files.has_draft(&draft_id) on:click=move|_|ui.choose(id.clone())>{icon("model")}<div><span class="cut">{a.display_name()}</span><small class="cut">{model}</small></div>{current.then(||icon("check"))}</button>}
              }).collect_view())}
              <button class="more" on:click=move|_|ui.goto(Route::Agents)>{icon("tune")}{tr(TextKey::ManageAgents)}</button>
            </div>
          </Show>
        </div>
        <div class="state" class:waiting=move||ui.state.with(|s|s.data.agents.is_empty())>
          <b></b>{move||ui.state.with(|s|if s.data.agents.is_empty(){tr(TextKey::NotReady)}else if s.busy.is_empty(){tr(TextKey::EngineReady)}else{tr(TextKey::Running)})}
        </div>
        <span class="sep"></span>
        <button class="ext" aria-label=tr(TextKey::Extensions) title=tr(TextKey::ManageCurrentAgentExtensions) on:click=move|_|ui.goto(Route::Skills)>
            {icon("pack")}<span>{tr(TextKey::Extensions)}</span><small>{move||extensions.get().enabled}</small>
        </button>
        <button class="language" disabled=move||ui.dialog.get()!=Edit::Closed title=tr(TextKey::SwitchLanguage) aria-label=tr(TextKey::SwitchLanguage)
          on:click=move|_|{ui.menu.set(Menu::Closed);window().toggle_language()}>
          {{
              let next = Language::current().next();
              view!{<span lang=next.tag()>{TextKey::LanguageName.translate(next)}</span>}
          }}
        </button>
        <button class="lamp" title=tr(TextKey::SwitchTheme) aria-label=tr(TextKey::SwitchTheme) on:click=move|_|window().toggle_theme()>{icon("sun")}{icon("moon")}</button>
      </header>
    }
}
