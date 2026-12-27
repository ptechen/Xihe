mod artifacts;
mod attachments;
mod center;
mod chat;
mod devices;
mod documents;
mod evolution;
mod forms;
mod i18n;
mod icons;
mod input_history;
mod learning;
mod market;
mod modes;
mod navigation;
mod services;
mod shell;
mod sidebar;
mod skills;
mod state;
mod trajectory;
mod updater;
mod video;
use crate::shared::*;
use modes::ModeDisplay;
use trajectory::EventDescription;

trait DisplayLabel {
    fn label(self) -> &'static str;
}

use chat::Chat;
use forms::{Editor, Manage};
use gloo_timers::future::TimeoutFuture;
use i18n::{
    AssistantIdentity, CatalogText, CommandHelp, DisplayName, FormatKey, Language,
    LanguagePreference, ProgramName, PublisherName, ScheduleStatus, TextKey, Translate, localized,
    tr,
};
use icons::icon;
use leptos::{prelude::*, task::spawn_local};
use market::Market;
use navigation::{Navigate, Route};
use serde::{Serialize, de::DeserializeOwned};
use services::{Channel, Observe, SyncWorkspace, call, invoke};
use shell::{Appearance, Header};
use sidebar::Sidebar;
use skills::AgentExtensions;
use state::{Compose, SelectSession};
use wasm_bindgen::prelude::*;

#[derive(Clone, PartialEq, Default)]
enum Edit {
    #[default]
    Closed,
    AppUpdate(String),
    Agent(Agent),
    Center(center::Panel),
    Feedback(String, usize),
    Learning(String),
    ConfirmLearning(String, LearningAction),
    Model(Model),
    Evolution(String),
    ImportSamples(String),
    ConfirmEvolution(String, EvolutionAction),
    Install(Listing),
    Skills(String),
    Binding(String),
    RemoveBinding(String),
    Uninstall(String),
    Compare(String, Box<UpdatePreview>, bool),
    Export(SkillSource),
    PublishSkill(String),
    Local,
    Config(String),
    Delete(String, String, String),
    Enable(Addon),
}
#[derive(Clone, Copy, PartialEq, Default)]
enum Menu {
    #[default]
    Closed,
    Sidebar,
    Environment,
    ChatActions,
    Agents,
    DeviceAddresses,
    Files,
    FileHelp,
    Models,
    Modes,
    Approval,
    Skills,
}
#[derive(Clone, Copy)]
struct Ui {
    video: xihe_video_ui::Session,
    video_guard: video::RestartGuard,
    composer: state::Composer,
    session: state::Session,
    subscriptions: services::Subscriptions,
    menu: RwSignal<Menu>,
    section_links: NodeRef<leptos::html::Div>,
    files: documents::Files,
    compact: RwSignal<bool>,
    searching: RwSignal<bool>,
    state: RwSignal<Snapshot>,
    previous_runtimes: StoredValue<std::collections::BTreeSet<String>>,
    page: RwSignal<Route>,
    dialog: RwSignal<Edit>,
    hook_info: RwSignal<String>,
    error: RwSignal<String>,
    mobile: RwSignal<bool>,
    pending: RwSignal<bool>,
}
impl Ui {
    fn remember_button(self, id: String) -> impl IntoView + use<> {
        let remembered = self.state.with(|s| s.remembered.contains(&id));
        self.state.with(|s|s.desktop).then(||view!{
            <button type="button" class:on=remembered on:click=move|_|self.apply(Request::Remember{id:id.clone(),enabled:!remembered})>
            {tr(if remembered{TextKey::ForgetSecret}else{TextKey::SaveSecret})}</button>
        })
    }
    fn toggle(self, menu: Menu) {
        self.menu
            .update(|current| *current = if *current == menu { Menu::Closed } else { menu });
    }
    fn edit(self, e: Edit) {
        self.menu.set(Menu::Closed);
        self.error.set(String::new());
        self.dialog.set(e);
    }
}
fn reveal(id: &str) {
    if let Some(element) = document().get_element_by_id(id) {
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_block(web_sys::ScrollLogicalPosition::Nearest);
        element.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

impl Ui {
    fn new() -> Self {
        Self {
            video: xihe_video_ui::Session::new(),
            video_guard: Default::default(),
            composer: Default::default(),
            session: Default::default(),
            subscriptions: Default::default(),
            state: RwSignal::new(Snapshot::default()),
            previous_runtimes: Default::default(),
            page: RwSignal::new(Route::Chat),
            dialog: RwSignal::new(Edit::Closed),
            menu: RwSignal::new(Menu::Closed),
            section_links: NodeRef::new(),
            files: documents::Files::new(),
            compact: RwSignal::new(false),
            searching: RwSignal::new(false),
            hook_info: RwSignal::new(String::new()),
            mobile: RwSignal::new(false),
            error: RwSignal::new(String::new()),
            pending: RwSignal::new(false),
        }
    }
}

#[component]
pub fn App() -> impl IntoView {
    let ui = Ui::new();
    window().restore_language();
    window().restore_theme();
    ui.apply(Request::Load);
    window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.is_composing() {
            return;
        }
        if ev.key() == "Escape" {
            if ui.menu.get_untracked() == Menu::Closed {
                ui.files.focus.set(false);
            }
            ui.menu.set(Menu::Closed);
            if !ui.pending.get_untracked() {
                ui.edit(Edit::Closed);
            }
            ui.mobile.set(false);
            ui.searching.set(false);
        }
        if (ev.meta_key() || ev.ctrl_key()) && ui.dialog.get_untracked() == Edit::Closed {
            match ev.key().as_str() {
                "s" if ui.page.get_untracked() == Route::Video => {
                    ev.prevent_default();
                    if let Some(button) = document()
                        .get_element_by_id("video-save")
                        .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
                    {
                        button.click();
                    }
                }
                "s" if ui.page.get_untracked().is_editor() => {
                    ev.prevent_default();
                    if let Some(button) = document()
                        .get_element_by_id("save")
                        .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
                    {
                        button.click();
                    }
                }
                "n" => {
                    ev.prevent_default();
                    ui.open(String::new(), ui.session.agent.get_untracked());
                }
                "k" => {
                    ev.prevent_default();
                    ui.goto(Route::Market);
                    request_animation_frame(|| {
                        if let Some(input) = document()
                            .get_element_by_id("market-search")
                            .and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok())
                        {
                            let _ = input.focus();
                            input.select();
                        }
                    });
                }
                _ => (),
            }
        }
    });
    window_event_listener(leptos::ev::pointerdown, move |ev| {
        if ui.menu.get_untracked() != Menu::Closed
            && !ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                .is_some_and(|el| el.closest(".popup, .menu-trigger").ok().flatten().is_some())
        {
            ui.menu.set(Menu::Closed)
        }
    });
    view! {
        <div class="desktop" class:video-mode=move||ui.page.get()==Route::Video class:mobile=move||ui.mobile.get() class:folded=move||ui.compact.get() class:immersive=move||ui.files.focus.get()>
          <div class="backdrop" on:click=move|_|ui.mobile.set(false)></div>
          {localized(move||view!{<Sidebar ui/>})}
          <main>
            <Show when=move||ui.page.get()!=Route::Video>{localized(move||view!{<Header ui/>})}</Show>
            {move||{
                let page = ui.page.get();
                // Workspace owns in-flight reads and undo state. Its labels update in place.
                if page.is_editor() {
                    return view!{<documents::Workspace ui/>}.into_any();
                }
                Language::track();
                match page {
                    Route::Chat=>view!{<Chat ui/>}.into_any(),
                    Route::Video=>video::workspace(ui).into_any(),
                    Route::Devices=>view!{<devices::DevicesPage ui/>}.into_any(),
                    Route::Market=>view!{<Market ui/>}.into_any(),
                    Route::Agents|Route::Models=>view!{<Manage ui/>}.into_any(),
                    page=>view!{<center::Center ui page/>}.into_any(),
                }
            }}
          </main>
          {move||{let edit=ui.dialog.get();(edit!=Edit::Closed).then(||view!{<Editor ui edit/>})}}
          <Show when=move||!ui.error.get().is_empty()><button class="toast" role="alert" on:click=move|_|ui.error.set(String::new())>{localized(move||ui.error.with(|error| i18n::message(error)))}{icon("close")}</button></Show>
        </div>
    }
}
