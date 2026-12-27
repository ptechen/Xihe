//! Per-agent Markdown files. Only unsaved edits survive navigation within this window.
mod editor;
mod markdown;
mod pages;

use super::*;
use pages::{PAGES, Page};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    agent: String,
    file: String,
}

struct Draft {
    original: String,
    text: String,
}

#[derive(Clone, Copy)]
pub(super) struct Files {
    pub(super) saving: RwSignal<bool>,
    selected: RwSignal<String>,
    workspace_file: StoredValue<String>,
    incoming: StoredValue<Option<(Key, String)>>,
    drafts: RwSignal<BTreeMap<Key, Draft>>,
    pub(super) focus: RwSignal<bool>,
}

impl Files {
    pub(super) fn new() -> Self {
        Self {
            saving: RwSignal::new(false),
            selected: RwSignal::new("SOUL.md".into()),
            workspace_file: StoredValue::new("SOUL.md".into()),
            incoming: StoredValue::new(None),
            drafts: RwSignal::new(BTreeMap::new()),
            focus: RwSignal::new(false),
        }
    }

    pub(super) fn prepare(self, page: Route) {
        match page {
            Route::Workspace => self.selected.set(self.workspace_file.get_value()),
            Route::Journal => self.selected.set("today".into()),
            Route::SharedMemory => self.selected.set("MEMORY.md".into()),
            _ => {}
        }
    }

    pub(super) fn has_draft(self, id: &str) -> bool {
        self.drafts.with(|d| d.keys().any(|key| key.agent == id))
    }

    pub(super) fn has_drafts(self) -> bool {
        self.drafts.with(|drafts| !drafts.is_empty())
    }

    pub(super) fn prune(self, agents: &[Agent]) {
        if self.drafts.with_untracked(|d| !d.is_empty()) {
            self.drafts
                .update(|d| d.retain(|k, _| agents.iter().any(|a| a.id == k.agent)));
        }
    }

    fn remember(self, key: &Key, original: &str, text: &str) {
        if original == text && !self.drafts.with_untracked(|d| d.contains_key(key)) {
            return;
        }
        self.drafts.update(|drafts| {
            if original == text {
                drafts.remove(key);
            } else {
                drafts.insert(
                    key.clone(),
                    Draft {
                        original: original.into(),
                        text: text.into(),
                    },
                );
            }
        });
    }
}

impl Ui {
    pub(super) fn document(self, agent: String, file: &str, append: &str) {
        self.choose(agent.clone());
        self.files.incoming.set_value((!append.is_empty()).then(|| {
            (
                Key {
                    agent,
                    file: file.into(),
                },
                append.into(),
            )
        }));
        match file {
            "MEMORY.md" => self.goto(Route::SharedMemory),
            "today" => self.goto(Route::Journal),
            _ => {
                // A shortcut to the identity file should not change the last workspace tab.
                self.goto(Route::Workspace);
                self.files.selected.set(file.into());
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Desk {
    ui: Ui,
    preview: RwSignal<bool>,
    loaded: RwSignal<Option<Result<AgentDocument, String>>>,
    revision: StoredValue<u64>,
}

impl Desk {
    fn reveal_tab() {
        request_animation_frame(|| {
            let Some(tab) = document()
                .query_selector("#space .tabs .current")
                .ok()
                .flatten()
            else {
                return;
            };
            if let Some(row) = tab.parent_element()
                && let Some(tab) = tab.dyn_ref::<web_sys::HtmlElement>()
            {
                let offset = tab.offset_left() - row.scroll_left();
                if offset < 0 || offset + tab.offset_width() + 12 > row.client_width() {
                    row.set_scroll_left(
                        tab.offset_left() - (row.client_width() - tab.offset_width()) / 2,
                    );
                }
            }
        });
    }
}

trait Navigation {
    fn read(self, agent: String, file: String);
    fn select(self, file: &str);
    fn changed(self, page: &Page) -> bool;
}

impl Navigation for Desk {
    fn read(self, agent: String, file: String) {
        let rev = self.revision.get_value() + 1;
        self.revision.set_value(rev);
        self.loaded.set(None);
        if agent.is_empty() {
            return;
        }
        let incoming = self
            .ui
            .files
            .incoming
            .try_update_value(Option::take)
            .flatten();
        spawn_local(async move {
            let result = call::<AgentDocument>(Request::ReadAgentFile { agent, file }).await;
            // Do not let a slower response replace a different agent or date.
            if self.revision.try_get_value() != Some(rev) {
                return;
            }
            if let (Ok(doc), Some((key, append))) = (&result, incoming)
                && doc.agent == key.agent
                && doc.file == key.file
            {
                let files = self.ui.files;
                let (original, mut text) = files.drafts.with_untracked(|drafts| {
                    drafts
                        .get(&key)
                        .map(|d| (d.original.clone(), d.text.clone()))
                        .unwrap_or_else(|| (doc.body.clone(), doc.body.clone()))
                });
                if !text.trim().is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&append);
                files.remember(&key, &original, &text);
            }
            self.loaded.set(Some(result));
        });
    }

    fn select(self, file: &str) {
        self.ui.menu.set(Menu::Closed);
        self.ui.error.set(String::new());
        if self.ui.page.get_untracked() == Route::Workspace {
            if matches!(file, "MEMORY.md" | "today") {
                self.ui
                    .document(self.ui.session.agent.get_untracked(), file, "");
                return;
            }
            self.ui.files.workspace_file.set_value(file.into());
        }
        self.ui.files.selected.set(file.into());
    }

    fn changed(self, page: &Page) -> bool {
        let agent = self.ui.session.agent.get();
        let files = self.ui.files;
        let selected = files.selected.get();
        let current = self
            .loaded
            .with(|d| d.as_ref()?.as_ref().ok().map(|doc| doc.file.clone()));
        files.drafts.with(|drafts| {
            drafts.keys().any(|k| {
                k.agent == agent
                    && page.matches(&k.file)
                    && (!page.matches(&selected)
                        || current.as_ref().is_some_and(|name| name != &k.file))
            })
        })
    }
}

#[component]
pub(super) fn Workspace(ui: Ui) -> impl IntoView {
    let desk = Desk {
        ui,
        preview: RwSignal::new(false),
        loaded: RwSignal::new(None),
        revision: StoredValue::new(0),
    };
    let agent = Memo::new(move |_| ui.current().id);
    Effect::new(move |_| {
        desk.read(agent.get(), ui.files.selected.get());
        Desk::reveal_tab();
    });
    let resize = window_event_listener(leptos::ev::resize, |_| Desk::reveal_tab());
    on_cleanup(move || resize.remove());
    let page = ui.page.get_untracked();
    let workspace = page == Route::Workspace;
    let (title, heading, note) = if workspace {
        (
            TextKey::AgentWorkspace,
            TextKey::Workspace,
            TextKey::IdentityAndRules,
        )
    } else {
        (
            TextKey::MemoryAndLearning,
            TextKey::MemoryAndLearning,
            TextKey::SharedAcrossModels,
        )
    };
    let back = match page {
        Route::Workspace => TextKey::AllAgents,
        Route::SharedMemory => TextKey::BackToMemory,
        _ => TextKey::Workspace,
    };
    let expanded = move || ui.menu.get() == Menu::Files;
    let active = move |page: &Page| ui.files.selected.with(|name| page.matches(name));
    view! {
        <section id="space" aria-label=title.reactive()>
          <div class="content">
            <div class="hero">
              <div>
                <button class="crumb" on:click=move|_|ui.goto(match page {
                    Route::Workspace=>Route::Agents,Route::SharedMemory=>Route::Memory,_=>Route::Workspace
                })>
                    {icon("left")}{back.reactive()}
                </button>
                <h2>{heading.reactive()}</h2>
                <p>{localized(move||format!("{} · {}",ui.current().display_name(),tr(note)))}</p>
              </div>
              {if workspace {
                  view!{<div class="stack" aria-hidden="true" inner_html=include_str!("folder.svg")></div>}.into_any()
              } else {
                  page.illustration().into_any()
              }}
            </div>
            {localized(move||{Desk::reveal_tab(); page.navigation(ui)})}
            {workspace.then(||view!{<div class="tabarea">
              <div class="tabs" role="tablist" aria-label=TextKey::WorkspaceFiles.reactive()>
                {PAGES.iter().enumerate().map(|(i,page)|view! {
                    <button role="tab" title=if page.file=="today"{"memory/"}else{page.file} class:current=move||active(page)
                      class:draft=move||desk.changed(page)
                      aria-selected=move||active(page).to_string()
                      tabindex=move||if active(page){"0"}else{"-1"}
                      on:click=move|_|desk.select(page.file)
                      on:keydown=move|e| {
                          let n=PAGES.len();
                          let next=match e.key().as_str(){
                              "ArrowLeft"=>(i+n-1)%n, "ArrowRight"=>(i+1)%n,
                              "Home"=>0,"End"=>n-1,_=>return,
                          };
                          e.prevent_default();
                          desk.select(PAGES[next].file);
                          request_animation_frame(||{
                              if let Some(el)=document().query_selector("#space .tabs .current").ok().flatten()
                                  .and_then(|el|el.dyn_into::<web_sys::HtmlElement>().ok()){
                                  let _=el.focus();
                              }
                          });
                      }>{icon(page.icon)}{page.title.reactive()}</button>
                }).collect_view()}
              </div>
              <button id="listbtn" class="menu-trigger" title=TextKey::AllFiles.reactive() aria-label=TextKey::AllFiles.reactive()
                aria-expanded=move||expanded().to_string() on:click=move|_|ui.toggle(Menu::Files)>{icon("down")}</button>
              <Show when=expanded>
                <div class="filelist popup">
                  {PAGES.iter().map(|page|view!{
                    <button class:current=move||active(page) class:draft=move||desk.changed(page)
                      on:click=move|_|desk.select(page.file)>
                      {icon(page.icon)}{page.title.reactive()}<small>{if page.file=="today"{"memory/"}else{page.file}}</small>
                    </button>
                  }).collect_view()}
                </div>
              </Show>
            </div>})}
            {move||match desk.loaded.get(){
                Some(Ok(doc))=>editor::editor(desk,doc).into_any(),
                Some(Err(e))=>view!{<div class="blank"><p>{localized(move||i18n::message(&e))}</p>
                    <button class="import" on:click=move|_|desk.select(&ui.files.selected.get_untracked())>{TextKey::Reload.reactive()}</button>
                </div>}.into_any(),
                None if agent.get().is_empty()=>view!{<div class="blank">
                    <h3>{TextKey::NoAgents.reactive()}</h3><button class="import" on:click=move|_|ui.goto(Route::Agents)>{TextKey::ManageAgents.reactive()}</button>
                </div>}.into_any(),
                None=>view!{<p class="file-loading" role="status">{TextKey::ReadingFile.reactive()}</p>}.into_any()
            }}
          </div>
        </section>
    }
}
