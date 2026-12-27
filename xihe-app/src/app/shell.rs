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
pub(super) fn Header(ui: Ui) -> impl IntoView {
    let opened = move || ui.menu.get() == Menu::Agents;
    let extensions = Memo::new(move |_| {
        let agent = ui.current();
        ui.state.with(|s| s.extension_count(&agent))
    });
    view! {
      <header>
        <button aria-label=tr(TextKey::OpenNavigation) class="unfold" on:click=move|_|{
            ui.compact.set(false);
            ui.mobile.set(window().inner_width().ok().and_then(|w|w.as_f64()).is_some_and(|w|w<=960.));
        }>{icon("panel")}</button>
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
                  let current=id==ui.session.agent.get();
                  let model=s.data.models.iter().find(|m|m.id==a.model).map(|m|m.name.clone()).unwrap_or(tr(TextKey::NoModelConnected).into());
                  view!{<button class:draft=move||ui.files.has_draft(&draft_id)||ui.composer.saved_for(&draft_id,"") on:click=move|_|ui.choose(id.clone())>{icon("model")}<div><span class="cut">{a.display_name()}</span><small class="cut">{model}</small></div>{current.then(||icon("check"))}</button>}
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
