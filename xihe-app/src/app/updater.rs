//! The check is user-initiated. Only send the displayed version back to the host.
use super::*;
use TextKey::{
    AppUpToDate, AppUpdateAvailable, AppUpdateBackground, AppUpdateBusy, AppUpdateCheckFailed,
    AppUpdateDrafts, AppUpdateInstallFailed, AppUpdateNotice, AppUpdatePackagedOnly,
    CheckAppUpdate, CheckingAppUpdate, DownloadingAppUpdate, InstallAppUpdate, InstallingAppUpdate,
    Retry,
};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"])]
    type Channel;
    #[wasm_bindgen(constructor, js_namespace = ["window", "__TAURI__", "core"])]
    fn new(callback: &js_sys::Function) -> Channel;
}

#[derive(Serialize)]
struct Install {
    version: String,
    #[serde(with = "serde_wasm_bindgen::preserve")]
    progress: Channel,
}

#[component]
pub(super) fn CheckButton(ui: Ui) -> impl IntoView {
    let version = RwSignal::new(None);
    spawn_local(async move {
        if let Ok(value) = invoke("desktop_version", js_sys::Object::new().into()).await {
            version.try_set(value.as_string());
        }
    });
    move || {
        version.get().map(|current| {
            view! {
                <button class="check-update" title=format!("Xihe {current}") disabled=move || ui.pending.get()
                    on:click=move |_| ui.edit(Edit::AppUpdate(current.clone()))>{tr(CheckAppUpdate)}</button>
            }
        })
    }
}

#[derive(Clone)]
enum Phase {
    Checking,
    Latest,
    Available(AppUpdate),
    Installing,
    Failed(TextKey, String),
}

#[derive(Clone, Copy)]
struct Updates {
    ui: Ui,
    phase: RwSignal<Phase>,
    progress: RwSignal<u8>,
}

trait UpdateActions {
    fn check(self);
    fn blocked_by(self) -> Option<TextKey>;
    fn install(self, version: String);
}

impl UpdateActions for Updates {
    fn check(self) {
        self.phase.set(Phase::Checking);
        spawn_local(async move {
            let result = invoke("check_app_update", js_sys::Object::new().into()).await;
            let next = match result.and_then(|value| Ok(serde_wasm_bindgen::from_value(value)?)) {
                Ok(Some(update)) => Phase::Available(update),
                Ok(None) => Phase::Latest,
                Err(e) => Phase::Failed(AppUpdateCheckFailed, e.as_string().unwrap_or_default()),
            };
            self.phase.try_set(next);
        });
    }

    fn blocked_by(self) -> Option<TextKey> {
        if self.ui.files.has_drafts() || self.ui.draft.with(|draft| !draft.is_empty()) {
            return Some(AppUpdateDrafts);
        }
        self.ui.state.with(|s| {
            if s.data.background {
                Some(AppUpdateBackground)
            } else if !s.busy.is_empty() || s.evolution.values().any(|e| e.running) {
                Some(AppUpdateBusy)
            } else {
                None
            }
        })
    }

    fn install(self, version: String) {
        if self.ui.pending.get_untracked() || untrack(|| self.blocked_by()).is_some() {
            return;
        }
        self.ui.pending.set(true);
        self.progress.set(0);
        self.phase.set(Phase::Installing);
        spawn_local(async move {
            let callback = Closure::<dyn Fn(u8)>::new(move |percent| {
                self.progress.try_set(percent);
            });
            let args = Install {
                version,
                progress: Channel::new(callback.as_ref().unchecked_ref()),
            };
            let result = match serde_wasm_bindgen::to_value(&args) {
                Ok(value) => invoke("install_app_update", value).await,
                Err(error) => Err(error.into()),
            };
            if let Err(e) = result {
                self.ui.pending.set(false);
                self.phase.try_set(Phase::Failed(
                    AppUpdateInstallFailed,
                    e.as_string().unwrap_or_default(),
                ));
            }
        });
    }
}

pub(super) fn panel(ui: Ui, current: String) -> impl IntoView {
    let updates = Updates {
        ui,
        phase: RwSignal::new(Phase::Checking),
        progress: RwSignal::new(0),
    };
    updates.check();
    view! {
        <div class="app-update" aria-live="polite">
            <small>{format!("Xihe {current}")}</small>
            {move || match updates.phase.get() {
                Phase::Checking => view! { <p>{tr(CheckingAppUpdate)}</p> }.into_any(),
                Phase::Latest => view! { <p>{tr(AppUpToDate)}</p> }.into_any(),
                Phase::Available(update) => view! {
                    <b>{tr(AppUpdateAvailable)}" · "{update.version.clone()}</b>
                    {(!update.notes.is_empty()).then(|| view!{<p>{update.notes}</p>})}
                    {if update.installable {
                        view! {
                            <small>{move || tr(updates.blocked_by().unwrap_or(AppUpdateNotice))}</small>
                            <button class="primary save" disabled=move || updates.blocked_by().is_some()
                                on:click=move |_| updates.install(update.version.clone())>{tr(InstallAppUpdate)}</button>
                        }.into_any()
                    } else {
                        view! { <small>{tr(AppUpdatePackagedOnly)}</small> }.into_any()
                    }}
                }.into_any(),
                Phase::Installing => view! {
                    <p>{move || match updates.progress.get() {
                        0 => tr(DownloadingAppUpdate).to_owned(),
                        100 => tr(InstallingAppUpdate).to_owned(),
                        n => format!("{} {n}%", tr(DownloadingAppUpdate)),
                    }}</p>
                    <progress max="100" value=move|| Some(updates.progress.get()).filter(|&n| n>0)></progress>
                }.into_any(),
                Phase::Failed(label, detail) => view! {
                    <p role="alert">{tr(label)}</p>
                    <small>{detail}</small>
                    <button class="primary save" on:click=move |_| updates.check()>{tr(Retry)}</button>
                }.into_any(),
            }}
        </div>
    }
}
