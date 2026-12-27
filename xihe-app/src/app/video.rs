//! Thin adapter. The video workspace does not import the shell or Tauri.
use super::*;

impl xihe_video_ui::Host for Ui {
    async fn video(
        self,
        action: crate::shared::video::Action,
    ) -> Result<crate::shared::video::Reply, String> {
        use crate::shared::video::Action;
        let guard = self.video_guard;
        let opens = matches!(
            action,
            Action::Open { .. } | Action::Create { .. } | Action::Save { .. }
        );
        if matches!(action, Action::List) && guard.editing.get_value() {
            // The editor has already confirmed the return to the library.
            guard.editing.set_value(false);
            guard.dirty.set(false);
        }
        guard.busy.set(true);
        let result = call(Request::Video { action }).await;
        if result.is_ok() && opens {
            guard.editing.set_value(true);
            guard.dirty.set(false);
        }
        guard.busy.set(false);
        result
    }
    fn navigation(self) {
        self.mobile.set(true);
    }
    fn language(self) {
        window().toggle_language();
    }
}

// The workspace owns the editor. Keep the restart guard in the shell so it
// survives navigation, including a partially filled new-project form.
#[derive(Clone, Copy, Default)]
pub(super) struct RestartGuard {
    pub dirty: RwSignal<bool>,
    pub busy: RwSignal<bool>,
    editing: StoredValue<bool>,
}

pub(super) fn workspace(ui: Ui) -> impl IntoView {
    let guard = ui.video_guard;
    view! {
        <div style="display:contents" on:input=move|_|guard.dirty.set(true)
            on:click=move|ev|{
                if ev.target().and_then(|t|t.dyn_into::<web_sys::Element>().ok())
                    .is_some_and(|el|el.closest(".xv-aspects button").ok().flatten().is_some()){
                    guard.dirty.set(true);
                }
            }>
            {xihe_video_ui::workspace(ui,ui.video,Language::current()==Language::English)}
        </div>
    }
}
