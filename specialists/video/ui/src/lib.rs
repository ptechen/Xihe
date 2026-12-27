//! Leptos workspace. The shell owns the session, so navigation never drops an edit.
mod editor;
mod home;

use leptos::{prelude::*, task::spawn_local};
use xihe_video_protocol::{Action, Aspect, Draft, Project, Reply, Summary};

/// The application retains its own IPC, global navigation and locale preferences.
pub trait Host: Copy + Send + Sync + 'static {
    fn video(self, action: Action) -> impl Future<Output = Result<Reply, String>>;
    fn navigation(self);
    fn language(self);
}

#[derive(Clone, Copy, Default)]
pub struct Session {
    items: RwSignal<Vec<Summary>>,
    archived: RwSignal<bool>,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    project: RwSignal<Option<Summary>>,
    draft: RwSignal<Draft>,
    dirty: RwSignal<bool>,
}

impl Session {
    pub fn new() -> Self {
        Self {
            draft: RwSignal::new(Self::blank()),
            ..Self::default()
        }
    }

    fn blank() -> Draft {
        Draft {
            seconds: 30,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy)]
struct Studio<H> {
    host: H,
    s: Session,
    english: bool,
}

impl<H: Host> Studio<H> {
    fn t(self, zh: &'static str, en: &'static str) -> &'static str {
        if self.english { en } else { zh }
    }
    fn update(self, change: impl FnOnce(&mut Draft)) {
        self.s.draft.update(change);
        self.s.dirty.set(true);
    }
    fn request(self, action: Action) {
        let s = self.s;
        if s.busy.get_untracked() {
            return;
        }
        let archive = matches!(action, Action::Archive { .. });
        let save = matches!(action, Action::Save { .. });
        s.busy.set(true);
        s.error.set(String::new());
        spawn_local(async move {
            let result = self.host.video(action).await;
            if s.busy.is_disposed() {
                return;
            }
            match result {
                Ok(Reply::Library(items)) => s.items.set(items),
                Ok(Reply::PartialLibrary { items, unreadable }) => {
                    s.items.set(items);
                    let count = unreadable.len();
                    s.error.set(if self.english {
                        format!("Could not load {count} project(s). The files were left unchanged.")
                    } else {
                        format!("有 {count} 个工程无法读取，已保留原文件。")
                    });
                }
                Ok(Reply::Project(Project { summary, draft })) => {
                    s.items.update(|items| {
                        items.retain(|item| item.id != summary.id);
                        items.insert(0, summary.clone())
                    });
                    if !archive {
                        s.draft.set(draft);
                        s.dirty.set(false);
                        if save {
                            s.project.update_untracked(|v| *v = Some(summary));
                        } else {
                            s.project.set(Some(summary));
                        }
                    }
                }
                Err(e) => s.error.set(e),
            }
            s.busy.set(false);
        });
    }

    fn save(self) {
        let s = self.s;
        if let Some(p) = s.project.get_untracked() {
            self.request(Action::Save {
                id: p.id,
                revision: p.revision,
                draft: s.draft.get_untracked(),
            })
        }
    }
    fn discard(self) -> bool {
        !self.s.dirty.get_untracked()
            || window()
                .confirm_with_message(self.t("放弃未保存的更改？", "Discard unsaved changes?"))
                .unwrap_or_default()
    }
}

/// Mount directly in the shell. A model is optional for all local project operations.
pub fn workspace(host: impl Host, s: Session, english: bool) -> impl IntoView {
    let ui = Studio { host, s, english };
    if s.project.get_untracked().is_none() {
        ui.request(Action::List)
    }
    view! {
        <style>{include_str!("../styles.css")}</style>
        <div class="xv">
            <div class="xv-top">
                <button class="xv-menu" aria-label=ui.t("打开导航","Open navigation") on:click=move|_|host.navigation()>"☰"</button>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" aria-hidden="true">
                    <path d="M3 9h18v11H3zM3 9l-1-5 18-3 1 5zM8 3l3 4m3-5 3 4M9 9l-3 4m10-4-3 4M3 13h18"/>
                </svg>
                <b>{ui.t("羲和视频","Xihe Video")}</b>
                <span class="xv-where">{move||if s.project.with(Option::is_some){ui.t("制作台","Editor")}else{ui.t("工程库","Projects")}}</span>
                <button aria-label="Switch language" on:click=move|_|host.language()>{ui.t("EN","中文")}</button>
            </div>
            <Show when=move||s.error.with(|e|!e.is_empty())>
                <div role="alert" class="xv-notice">{move||s.error.get()}
                    <button on:click=move|_|s.error.set(String::new())>{ui.t("关闭","Close")}</button>
                </div>
            </Show>
            <div class="xv-scroll">
              {move||if s.project.with(Option::is_some) {
                  editor::page(ui).into_any()
              }else{
                  home::page(ui).into_any()
              }}
            </div>
        </div>
    }
}

fn brief<H: Host>(ui: Studio<H>) -> impl IntoView {
    let s = ui.s;
    view! {
        <fieldset disabled=move||s.busy.get() class="xv-fields">
            <input required maxlength="100" aria-label=ui.t("工程名称","Project name") placeholder=ui.t("工程名称","Project name")
                prop:value=move||s.draft.with(|p|p.title.clone())
                on:input=move|ev|ui.update(|p|p.title=event_target_value(&ev))/>
            <textarea maxlength="4000" aria-label=ui.t("创意说明","Creative brief")
                placeholder=ui.t("想拍什么？写下故事、人物或一种氛围…","Describe a story, character or mood…")
                prop:value=move||s.draft.with(|p|p.brief.clone())
                on:input=move|ev|ui.update(|p|p.brief=event_target_value(&ev))></textarea>
            <div class="xv-row">
                <div class="xv-aspects" role="group" aria-label=ui.t("画幅","Aspect ratio")>
                {[Aspect::Wide,Aspect::Tall,Aspect::Square].into_iter().map(|a|view!{
                    <button type="button" aria-pressed=move||s.draft.with(|p|p.aspect==a).to_string()
                        on:click=move|_|ui.update(|p|p.aspect=a)><i data-aspect=a.label()></i>{a.label()}</button>
                }).collect_view()}
                </div>
                <label class="xv-time">
                    <input type="number" aria-label=ui.t("目标时长","Target duration") required min="1" max="3600" step="1"
                    prop:value=move||s.draft.with(|p|if p.seconds==0 {String::new()}else{p.seconds.to_string()})
                    on:input=move|e|ui.update(|p|p.seconds=event_target_value(&e).parse().unwrap_or_default())/>
                    {ui.t("秒","s")}
                </label>
            </div>
        </fieldset>
    }
}
