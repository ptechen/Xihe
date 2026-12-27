use super::*;

pub(super) fn page<H: Host>(ui: Studio<H>) -> impl IntoView {
    let s = ui.s;
    view! {
        <div class="xv-home">
            <div class="xv-hero">
                <div class="xv-coast" aria-hidden="true" inner_html=include_str!("../coast.svg")></div>
                <form on:submit=move|ev|{
                    ev.prevent_default();
                    ui.request(Action::Create{draft:s.draft.get_untracked()})
                }>
                    <h1>{ui.t("新建视频工程","New video project")}</h1>
                    {brief(ui)}
                    <button class="xv-primary" disabled=move||s.busy.get()||s.draft.with(|p|p.title.trim().is_empty())>
                        {ui.t("进入制作台","Create project")}
                        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M4 12h16m-7-7 7 7-7 7"/></svg>
                    </button>
                </form>
            </div>
            <div class="xv-tabs">
              <button aria-pressed=move||(!s.archived.get()).to_string() on:click=move|_|s.archived.set(false)>{ui.t("最近工程","Recent")}</button>
              <button aria-pressed=move||s.archived.get().to_string() on:click=move|_|s.archived.set(true)>{ui.t("已归档","Archived")}</button>
              <button class="xv-end" disabled=move||s.busy.get() on:click=move|_|ui.request(Action::List)>{ui.t("刷新","Refresh")}</button>
            </div>
            {move||{
                let items=s.items.get().into_iter().filter(|p|p.archived==s.archived.get()).collect::<Vec<_>>();
                if items.is_empty(){
                    return view!{<div class="xv-empty">{
                        if s.busy.get(){ui.t("正在读取工程…","Loading…")}
                        else if s.archived.get(){ui.t("暂无归档工程","No archived projects")}
                        else {ui.t("输入上方的工程名称，创建第一部作品。","Name your first project above to get started.")}
                    }</div>}.into_any()
                }
                items.into_iter().map(|p|{
                    let id=p.id;
                    let open=id.clone();
                    let date=js_sys::Date::new(&js_sys::Number::from(p.updated as f64));
                    let label=String::from(date.to_locale_string(ui.t("zh-CN","en"),&Default::default()));
                    view!{
                        <div class="xv-item">
                            <button class="xv-open" disabled=move||p.archived||s.busy.get()
                                on:click=move|_|if ui.discard(){ui.request(Action::Open{id:open.clone()})}>
                                <i data-aspect=p.aspect.label()></i>
                                <strong>{p.title}</strong>
                                <span>{p.aspect.label()}" · "{p.seconds}"s"</span>
                                <time>{label}</time>
                            </button>
                            <button disabled=move||s.busy.get() on:click=move|_|ui.request(Action::Archive{id:id.clone(),revision:p.revision,archived:!p.archived})>
                                {if p.archived {ui.t("恢复","Restore")}else{ui.t("归档","Archive")}}
                            </button>
                        </div>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}
