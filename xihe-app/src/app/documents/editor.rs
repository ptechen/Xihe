use super::{markdown::Markdown, *};
use chrono::NaiveDate;
use wasm_bindgen_futures::JsFuture;

#[derive(Clone, Copy)]
struct Buffer {
    desk: Desk,
    key: StoredValue<Key>,
    disk: RwSignal<String>,
    text: RwSignal<String>,
    undo: RwSignal<Option<String>>,
    conflict: RwSignal<bool>,
    limit: usize,
}

trait Editing {
    fn changed(self) -> bool;
    fn blocked(self) -> bool;
    fn change(self, text: String);
    fn reset(self);
    fn save(self);
}

impl Buffer {
    fn open(desk: Desk, doc: &AgentDocument) -> Self {
        let key = Key {
            agent: doc.agent.clone(),
            file: doc.file.clone(),
        };
        let (text, conflict) = desk.ui.files.drafts.with_untracked(|drafts| {
            if let Some(draft) = drafts.get(&key) {
                (
                    draft.text.clone(),
                    draft.original != doc.body && draft.text != doc.body,
                )
            } else {
                (doc.body.clone(), false)
            }
        });
        if text == doc.body {
            desk.ui.files.remember(&key, &doc.body, &text);
        }
        Self {
            desk,
            key: StoredValue::new(key),
            disk: RwSignal::new(doc.body.clone()),
            text: RwSignal::new(text),
            undo: RwSignal::new(None),
            conflict: RwSignal::new(conflict),
            limit: doc.limit,
        }
    }

    fn resolve(self, keep_draft: bool) {
        self.conflict.set(false);
        if keep_draft {
            self.change(self.text.get_untracked());
        } else {
            self.reset();
        }
    }
}

impl Editing for Buffer {
    fn changed(self) -> bool {
        self.text.with(|text| self.disk.with(|disk| text != disk))
    }

    fn blocked(self) -> bool {
        self.desk.ui.files.saving.get()
            || self.conflict.get()
            || !self.changed()
            || self.text.with(|text| text.len() > self.limit)
    }

    fn change(self, text: String) {
        self.undo.set(None);
        self.disk.with_untracked(|disk| {
            self.desk
                .ui
                .files
                .remember(&self.key.get_value(), disk, &text);
        });
        self.text.set(text);
    }

    fn reset(self) {
        if let Some(previous) = self.undo.get_untracked() {
            self.change(previous);
        } else {
            let previous = self.text.get_untracked();
            self.change(self.disk.get_untracked());
            self.undo.set(Some(previous));
        }
    }

    fn save(self) {
        if untrack(|| self.blocked()) {
            return;
        }
        let ui = self.desk.ui;
        let key = self.key.get_value();
        let body = self.text.get_untracked();
        let previous = self.disk.get_untracked();
        let request = Request::SaveAgentFile {
            agent: key.agent.clone(),
            file: key.file.clone(),
            previous: previous.clone(),
            body: body.clone(),
        };
        ui.files.saving.set(true);
        ui.error.set(String::new());
        spawn_local(async move {
            match ui.fetch::<Snapshot>(request).await {
                Ok(snapshot) => {
                    ui.files.drafts.update(|drafts| {
                        if drafts.get(&key).is_some_and(|d| d.text == body) {
                            drafts.remove(&key);
                        }
                    });
                    ui.refresh(snapshot);
                    if self.disk.try_set(body).is_some() && ui.page.get_untracked().is_editor() {
                        // The user could have reopened this file while the write was in flight.
                        ui.files.selected.notify();
                    }
                }
                Err(e) => {
                    ui.error.set(e);
                    let read = Request::ReadAgentFile {
                        agent: key.agent,
                        file: key.file,
                    };
                    if let Ok(doc) = call::<AgentDocument>(read).await
                        && previous != doc.body
                        && self.disk.try_set(doc.body).is_none()
                    {
                        self.conflict.set(true);
                        ui.error.set(String::new());
                    }
                }
            }
            ui.files.saving.set(false);
        });
    }
}

fn dates(desk: Desk, date: &str, today: String) -> impl IntoView + use<> {
    let day = date
        .parse::<NaiveDate>()
        .expect("valid workspace journal date");
    let first = day.pred_opt();
    let last = day.succ_opt();
    let end = date >= today.as_str();
    let max = today.clone();
    let other_days = Memo::new(move |_| {
        let agent = desk.ui.session.agent.get();
        desk.ui.files.drafts.with(|drafts| {
            drafts
                .keys()
                .rev()
                .filter(|k| k.agent == agent)
                .filter_map(|k| {
                    k.file
                        .strip_prefix("memory/")?
                        .strip_suffix(".md")?
                        .parse::<NaiveDate>()
                        .ok()
                })
                .filter(|&d| d != day)
                .collect::<Vec<_>>()
        })
    });
    let select = move |day: NaiveDate| desk.select(&format!("memory/{day}.md"));
    view! {
        <div class="datebox">
          <button aria-label=TextKey::PreviousDay.reactive() title=TextKey::PreviousDay.reactive() disabled=first.is_none()
            on:click=move|_|{if let Some(d)=first{select(d)}}>{icon("left")}</button>
          <input type="date" id="day" aria-label=TextKey::JournalDate.reactive() value=date.to_owned() max=max
            on:change=move|e|{
                let value=event_target_value(&e);
                if value<=today && let Ok(d)=value.parse::<NaiveDate>() {
                    select(d);
                } else {
                    let input=event_target::<web_sys::HtmlInputElement>(&e);
                    input.set_value(&day.to_string());
                }
            }/>
          <button aria-label=TextKey::NextDay.reactive() title=TextKey::NextDay.reactive() disabled=end||last.is_none()
            on:click=move|_|{if let Some(d)=last{select(d)}}>{icon("right")}</button>
          <button disabled=end on:click=move|_|desk.select("today")>{TextKey::Today.reactive()}</button>
          <Show when=move||other_days.with(|d|!d.is_empty())>
            <select aria-label=TextKey::OtherDraftDates.reactive() on:change=move|ev|{
                if let Ok(date)=event_target_value(&ev).parse(){select(date)}
            }>
              <option value="" selected disabled>{localized(move||tr(FormatKey::OtherDrafts(other_days.with(Vec::len))))}</option>
              {move||other_days.get().into_iter().map(|d|view!{<option value=d.to_string()>{d.to_string()}</option>}).collect_view()}
            </select>
          </Show>
        </div>
    }
}

fn tools(desk: Desk, doc: &AgentDocument, page: &'static Page) -> impl IntoView + use<> {
    let ui = desk.ui;
    let path = format!("{}/{}", doc.directory, doc.file);
    let copied = RwSignal::new(false);
    let copy = move |_| {
        let content = path.clone();
        let clipboard = window().navigator().clipboard();
        if clipboard.is_undefined() || clipboard.is_null() {
            ui.error.set(tr(FormatKey::FilePath(&content)));
            return;
        }
        let result = clipboard.write_text(&content);
        spawn_local(async move {
            if JsFuture::from(result).await.is_ok() {
                copied.try_set(true);
                TimeoutFuture::new(1700).await;
                copied.try_set(false);
            } else {
                ui.error.set(tr(FormatKey::CopyPathFailed(&content)));
            }
        });
    };
    let help = move || ui.menu.get() == Menu::FileHelp;
    let focus = ui.files.focus;
    let focus_title = move || {
        Language::track();
        if focus.get() {
            tr(TextKey::ExitFocusMode)
        } else {
            tr(TextKey::FocusMode)
        }
    };
    view! {
        <div class="doctop">
          <div class="docinfo">
            <div class="filename">{icon("docmd")}<strong>{doc.file.clone()}</strong>
              <button id="copypath" aria-label=TextKey::CopyFilePath.reactive() title=format!("{}/{}",doc.directory,doc.file)
                  on:click=copy>{move||icon(if copied.get(){"check"}else{"copy"})}</button>
            </div>
            <div class="note"><span>{page.note.reactive()}</span>
              <button id="help" class="menu-trigger" title=TextKey::ViewScope.reactive() aria-label=TextKey::ViewScope.reactive()
                aria-expanded=move||help().to_string() on:click=move|_|ui.toggle(Menu::FileHelp)>{icon("info")}</button>
            </div>
            <Show when=help>
              <div class="helpbox popup"><b>{TextKey::Scope.reactive()}</b><p>{page.scope.reactive()}</p>
                <button class="helpclose" aria-label=TextKey::HideDescription.reactive() on:click=move|_|ui.menu.set(Menu::Closed)>{icon("close")}</button>
              </div>
            </Show>
          </div>
          <div class="viewmodes">
            <div class="modes">
              <button aria-pressed=move||(!desk.preview.get()).to_string()
                on:click=move|_|desk.preview.set(false)>{icon("pen")}{TextKey::Edit.reactive()}</button>
              <button aria-pressed=move||desk.preview.get().to_string()
                on:click=move|_|desk.preview.set(true)>{icon("eye")}{TextKey::Preview.reactive()}</button>
            </div>
            <button id="focus" title=focus_title aria-label=focus_title on:click=move|_|focus.update(|v| *v = !*v)>
              {move||icon(if focus.get(){"shrink"}else{"focus"})}
            </button>
          </div>
        </div>
    }
}

fn footer(buffer: Buffer) -> impl IntoView {
    let count = move || buffer.text.with(|s| s.len());
    let can_restore = move || buffer.undo.with(Option::is_some);
    view! {
        <div class="padfoot">
          <div class="meter">
            <span id="status" role="status" class:changed=move||buffer.changed()>
              {move||if buffer.changed(){
                (if count()>buffer.limit{tr(TextKey::OverLimit)}else{tr(TextKey::Unsaved)}).into_any()
              }else if count()==0 {
                tr(TextKey::EmptyFile).into_any()
              }else{
                view!{{icon("check")}{tr(TextKey::Saved)}}.into_any()
              }}
            </span>
            <span class="divider"></span>
            <span id="amount" class:over=move||{count()>buffer.limit}>
              {move||format!("{} B / {} KiB",count(),buffer.limit/1024)}
            </span>
          </div>
          <button id="undo" disabled=move||buffer.desk.ui.files.saving.get() || buffer.conflict.get() || !(buffer.changed()||can_restore())
            on:click=move|_|buffer.reset()>
            {move||if can_restore(){(icon("history"),tr(TextKey::RedoChanges))}else{(icon("reset"),tr(TextKey::UndoChanges))}}
          </button>
          <button id="save" class="primary" aria-label=tr(TextKey::SaveFile) title=tr(TextKey::SaveFileShortcut)
            disabled=move||buffer.blocked() on:click=move|_|buffer.save()>{tr(TextKey::Save)}<kbd>"⌘ S"</kbd></button>
        </div>
    }
}

pub(super) fn editor(desk: Desk, doc: AgentDocument) -> impl IntoView {
    let buffer = Buffer::open(desk, &doc);
    let page = Page::for_file(&doc.file);
    let day = doc
        .file
        .strip_prefix("memory/")
        .and_then(|name| name.strip_suffix(".md"));
    let mirror = NodeRef::<leptos::html::Div>::new();
    let area = NodeRef::<leptos::html::Textarea>::new();
    let sync = move || {
        if let (Some(Some(area)), Some(Some(mirror))) =
            (area.try_get_untracked(), mirror.try_get_untracked())
        {
            mirror.set_scroll_top(area.scroll_top());
            mirror.set_scroll_left(area.scroll_left());
        }
    };
    Effect::new(move |_| {
        if !desk.preview.get() {
            request_animation_frame(sync);
        }
    });
    view! {
        <div class="deskfile" role="tabpanel" aria-label=page.title.reactive() class:daily=day.is_some()>
          {tools(desk,&doc,page)}
          {day.map(|d|dates(desk,d,doc.today))}
          <Show when=move||buffer.conflict.get()>
            <div class="file-conflict" role="alert">
              <span>{TextKey::FileChangedWarning.reactive()}</span>
              <details><summary>{TextKey::ViewDiskContent.reactive()}</summary><pre>{move||buffer.disk.get()}</pre></details>
              <button on:click=move|_|buffer.resolve(false)>{TextKey::LoadDiskVersion.reactive()}</button>
              <button on:click=move|_|buffer.resolve(true)>{TextKey::KeepEditingDraft.reactive()}</button>
            </div>
          </Show>
          <div class="pad">
            <div id="plain" hidden=move||desk.preview.get()>
              <div id="mirror" node_ref=mirror aria-hidden="true">
                <div id="lines" inner_html=move||buffer.text.with(|s|s.highlighted())></div>
              </div>
              <textarea node_ref=area aria-label=TextKey::FileContent.reactive() spellcheck="false" autocomplete="off"
                prop:autocorrect="off" prop:autocapitalize="off" placeholder=page.example.reactive()
                readonly=move||desk.ui.files.saving.get()||buffer.conflict.get()
                prop:value=move||buffer.text.get() on:scroll=move|_|sync()
                on:input=move|e|{buffer.change(event_target_value(&e));request_animation_frame(sync)}></textarea>
            </div>
            <Show when=move||desk.preview.get()>
              <div id="reader" aria-label=TextKey::MarkdownPreview.reactive() tabindex="0" inner_html=localized(move||buffer.text.with(|s|s.preview()))></div>
            </Show>
            {localized(move||footer(buffer))}
          </div>
        </div>
    }
}
