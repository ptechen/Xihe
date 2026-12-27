use super::*;

pub(super) fn page<H: Host>(ui: Studio<H>) -> impl IntoView {
    let s = ui.s;
    view! {
        <div class="xv-editor">
            <div class="xv-row xv-controls">
                <button disabled=move||s.busy.get() on:click=move|_|{
                    if ui.discard(){
                        s.dirty.set(false);
                        s.draft.set(Session::blank());
                        s.project.set(None);
                        ui.request(Action::List)
                    }
                }>"‹ "{ui.t("工程库","Projects")}</button>
                <strong>{move||s.draft.with(|d|d.title.clone())}</strong>
                <span role="status">{move||if s.busy.get(){ui.t("处理中…","Working…")}else if s.dirty.get(){ui.t("未保存","Unsaved")}else{ui.t("已保存","Saved")}}</span>
                <button id="video-save" class="xv-primary" disabled=move||s.busy.get()||!s.dirty.get() on:click=move|_|ui.save()>{ui.t("保存","Save")}</button>
            </div>
            <div class="xv-project">
                <h2>{ui.t("工程设置","Project settings")}</h2>
                {brief(ui)}
            </div>
        </div>
    }
}
