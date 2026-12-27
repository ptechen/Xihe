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
mod shell;
mod sidebar;
mod skills;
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
use shell::{Appearance, Header};
use sidebar::Sidebar;
use skills::AgentExtensions;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_namespace=["window","__TAURI__","core"])]
    async fn invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
}

async fn call<T: DeserializeOwned>(request: Request) -> Result<T, String> {
    let args = serde_json::json!({"request":request})
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| e.to_string())?;
    let value = invoke("dispatch", args).await.map_err(|e| {
        e.as_string()
            .unwrap_or(tr(TextKey::DesktopAppRequired).into())
    })?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}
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
    menu: RwSignal<Menu>,
    section_links: NodeRef<leptos::html::Div>,
    files: documents::Files,
    compact: RwSignal<bool>,
    searching: RwSignal<bool>,
    state: RwSignal<Snapshot>,
    page: RwSignal<Route>,
    dialog: RwSignal<Edit>,
    agent: RwSignal<String>,
    room: RwSignal<String>,
    mode: RwSignal<Option<PermissionMode>>,
    draft: RwSignal<String>,
    history: StoredValue<input_history::History>,
    image: RwSignal<String>,
    hook_info: RwSignal<String>,
    error: RwSignal<String>,
    mobile: RwSignal<bool>,
    pending: RwSignal<bool>,
    live: RwSignal<Option<Turn>>,
}
impl Ui {
    fn current(self) -> Agent {
        let id = self.agent.get();
        self.state.with(|s| {
            s.data
                .agents
                .iter()
                .find(|a| a.id == id)
                .cloned()
                .unwrap_or_default()
        })
    }
    fn model(self) -> Option<Model> {
        let id = self.current().model;
        self.state
            .with(|s| s.data.models.iter().find(|m| m.id == id).cloned())
    }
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
    fn hydrate(self, id: String) {
        if !self.state.with_untracked(|s| s.archived.contains(&id)) {
            return;
        }
        let revision = self.state.with_untracked(|s| s.revision);
        spawn_local(async move {
            match call::<Vec<Room>>(Request::RoomPage { ids: vec![id] }).await {
                Ok(rooms) => self.state.update(|s| {
                    if s.revision != revision {
                        return;
                    }
                    for room in rooms {
                        if let Some(r) = s.data.rooms.iter_mut().find(|r| r.id == room.id) {
                            s.archived.retain(|id| *id != room.id);
                            *r = room;
                        }
                    }
                }),
                Err(e) => self.error.set(e),
            }
        });
    }
    fn set_room(self, id: String, live: Option<Turn>) {
        self.room.set(id);
        self.live.set(live);
        self.history.set_value(Default::default());
    }
    fn open(self, id: String, agent: String) {
        self.searching.set(false);
        self.hydrate(id.clone());
        self.agent.set(agent);
        if self.state.with_untracked(|s| s.busy.contains(&id)) {
            self.watch(id.clone());
        }
        self.mode.set(None);
        self.set_room(id, None);
        self.draft.set(String::new());
        self.image.set(String::new());
        self.goto(Route::Chat);
        scroll();
    }
    fn refresh(self, s: Snapshot) {
        if !s
            .data
            .agents
            .iter()
            .any(|a| a.id == self.agent.get_untracked())
            && let Some(a) = s.data.agents.first()
        {
            self.agent.set(a.id.clone())
        }
        if !self.room.with_untracked(String::is_empty)
            && !s
                .data
                .rooms
                .iter()
                .any(|r| r.id == self.room.get_untracked())
        {
            self.mode.set(None);
            self.set_room(String::new(), None);
        }
        self.files.prune(&s.data.agents);
        self.state.set(s);
        self.hydrate(self.room.get_untracked());
    }
    fn apply(self, r: Request) {
        if self.pending.get_untracked() {
            return;
        }
        self.pending.set(true);
        self.error.set(String::new());
        spawn_local(async move {
            let scheduling = matches!(
                &r,
                Request::Desk {
                    action: DeskAction::Schedule { .. },
                    ..
                }
            );
            let next = match &r {
                Request::Learning { agent, .. } if self.page.get_untracked() != Route::Learning => {
                    Edit::Learning(agent.clone())
                }
                Request::Evolution {
                    action: EvolutionAction::Capture { .. },
                    ..
                } => Edit::Closed,
                Request::Evolution { model, .. } => Edit::Evolution(model.clone()),
                _ => Edit::Closed,
            };
            match call::<Snapshot>(r).await {
                Ok(data) => {
                    if let Edit::Evolution(id) = &next
                        && data.evolution.get(id).is_some_and(|s| s.running)
                    {
                        self.poll_training(id.clone());
                    }
                    self.refresh(data);
                    self.edit(next);
                    if scheduling && self.page.get_untracked().section() == Route::Overview {
                        self.goto(Route::Plans);
                    }
                }
                Err(e) => self.error.set(e),
            }
            self.pending.set(false);
        });
    }
    fn watch(self, id: String) {
        spawn_local(async move {
            loop {
                TimeoutFuture::new(220).await;
                let result = call::<Option<Turn>>(Request::Status { room: id.clone() }).await;
                match result {
                    Ok(Some(t)) => {
                        if self.room.get_untracked() == id
                            && self.live.get_untracked().as_ref() != Some(&t)
                        {
                            self.live.set(Some(t));
                            scroll();
                        }
                    }
                    Ok(None) => {
                        if let Ok(s) = call::<Snapshot>(Request::Load).await {
                            self.refresh(s)
                        }
                        if self.room.get_untracked() == id {
                            self.live.set(None);
                            scroll();
                        }
                        return;
                    }
                    Err(e) => {
                        self.error.set(e);
                        return;
                    }
                }
            }
        });
    }
    fn choose(self, agent: String) {
        self.menu.set(Menu::Closed);
        if self.agent.get_untracked() == agent {
            return;
        }
        if self.page.get_untracked() == Route::Chat {
            self.open(String::new(), agent)
        } else {
            self.agent.set(agent);
            self.mode.set(None);
            self.set_room(String::new(), None)
        }
    }
}
fn reveal(id: &str) {
    if let Some(element) = document().get_element_by_id(id) {
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_block(web_sys::ScrollLogicalPosition::Nearest);
        element.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

fn scroll() {
    spawn_local(async {
        TimeoutFuture::new(16).await;
        if let Some(el) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|doc| doc.get_element_by_id("messages"))
        {
            el.set_scroll_top(el.scroll_height())
        }
    })
}
impl Ui {
    fn new() -> Self {
        Self {
            video: xihe_video_ui::Session::new(),
            state: RwSignal::new(Snapshot::default()),
            page: RwSignal::new(Route::Chat),
            dialog: RwSignal::new(Edit::Closed),
            menu: RwSignal::new(Menu::Closed),
            section_links: NodeRef::new(),
            files: documents::Files::new(),
            compact: RwSignal::new(false),
            searching: RwSignal::new(false),
            room: RwSignal::new(String::new()),
            agent: RwSignal::new("main".into()),
            image: RwSignal::new(String::new()),
            hook_info: RwSignal::new(String::new()),
            mode: RwSignal::new(None),
            draft: RwSignal::new(String::new()),
            history: StoredValue::new(input_history::History::default()),
            mobile: RwSignal::new(false),
            error: RwSignal::new(String::new()),
            pending: RwSignal::new(false),
            live: RwSignal::new(None),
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
                    ui.open(String::new(), ui.agent.get_untracked());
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
                    Route::Video=>xihe_video_ui::workspace(ui,ui.video,Language::current()==Language::English).into_any(),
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
