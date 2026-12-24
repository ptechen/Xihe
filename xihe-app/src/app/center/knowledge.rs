use super::*;

fn entry(ui: Ui, e: Knowledge) -> impl IntoView {
    let change = |action: Change, label: &'static str| {
        let id = e.id.clone();
        view! {<button on:click=move|_|ui.desk(DeskAction::Update{id:id.clone(),action})>{label}</button>}
    };
    let edit = e.clone();
    let forget = e.id.clone();
    let export = e.id.clone();
    let publish = e.id.clone();
    let copy = format!("## {}\n{}", e.title, e.body);
    let meta = if e.skill {
        format!("技能 · {} 次认可 / {} 次纠正", e.hits, e.misses)
    } else if e.pinned {
        "专属记忆 · 常用".into()
    } else {
        "专属记忆".into()
    };
    view! {
        <section class="desk-entry"><small>{meta}{if !e.active && !e.body.is_empty(){" · 已停用"}else{""}}</small>
        <h3>{if e.skill{format!("/{}",e.title)}else{e.title.clone()}}</h3>
        <p>{e.body.clone()}</p>
        {(!e.allowed.is_empty()).then(||view!{<small>{format!("允许的工具　{}",e.allowed.join("、"))}</small>})}
        {e.history.last().map(|previous|{
            let (title,body,tools)=match previous{
                KnowledgeRevision::Legacy(body)=>(&e.title,body,String::new()),
                KnowledgeRevision::Saved{title,body,allowed}=>(title,body,allowed.join("、")),
            };
            view!{<details class="consult"><summary>"查看上一版"</summary><b>{title.clone()}</b>
                <p>{body.clone()}</p>
                {e.skill.then(||view!{<small>{if tools.is_empty(){"仅文本".to_owned()}else{format!("允许的工具　{tools}")}}</small>})}
            </details>}
        })}
        {(!e.pending.is_empty()).then(||view!{
            <div class="proposal"><strong>"待审核"</strong><p>{e.pending.clone()}</p>
                <div class="desk-buttons">{change(Change::Publish,"确认采用")}{change(Change::Discard,"舍弃草稿")}</div></div>})}
        <div class="desk-buttons">
            <button on:click=move|_|ui.panel(Panel::Write(edit.clone()))>{if e.pending.is_empty(){"编辑"}else{"编辑草稿"}}</button>
            {(!e.body.is_empty()).then(||change(Change::Toggle,if e.active{"停用"}else{"启用"}))}
            {(!e.skill && !e.body.is_empty()).then(||view!{
                <button disabled=move||ui.pending.get() on:click=move|_|ui.document(ui.current().id,"MEMORY.md",&copy)>"复制到共享记忆"</button>
            })}
            {(e.skill && !e.body.is_empty()).then(||view!{<button on:click=move|_|{
                let agent=ui.current();
                ui.edit(Edit::Export(SkillSource::Desk{agent:agent.id,model:agent.model,id:export.clone()}))
            }>"导出技能"</button>
            <button on:click=move|_|ui.edit(Edit::PublishSkill(publish.clone()))>"发布到全局库"</button>})}
            {(!e.history.is_empty()).then(||change(Change::Rollback,"恢复上一版"))}
            <button on:click=move|_|ui.panel(Panel::Forget(forget.clone()))>"删除"</button>
        </div></section>
    }
}

pub(super) fn memory(ui: Ui, search: RwSignal<String>, connected: bool) -> impl IntoView {
    view! {
        <div class="desk-line">
            <div><h3>{icon("book")}"共享记忆"</h3>
                <p>"当前智能体切换模型后，仍可使用长期记忆和每日日志。"</p>
            </div>
            <button on:click=move|_|ui.goto(Route::SharedMemory)>{icon("pen")}"长期记忆"</button>
        </div>
        <div class="desk-line">
            <div><h3>{icon("brain")}"模型专属记忆"</h3><p>"仅在当前智能体使用所选模型时引用。可将条目复制到共享记忆。"</p></div>
            <button on:click=move|_|ui.goto(Route::Review)>"审核草稿"{icon("right")}</button>
        </div>
        {if connected{entries(ui,Route::Memory,search).into_any()}else{no_model(ui).into_any()}}
    }
}

pub(super) fn review(ui: Ui, search: RwSignal<String>) -> impl IntoView {
    let d = ui.board();
    let learn = d.learn;
    let paused = ui
        .state
        .with(|s| s.learning.get(&ui.agent.get()).is_some_and(|p| p.paused));
    view! {
        <div class="desk-line">
            <div><h3>{icon("brain")}"反馈复盘"</h3>
                <p>{if paused{"当前智能体已暂停学习，也暂停引用记忆和技能。"}else{"开启后，好评和技能纠错会交给当前模型复盘。新记忆和技能修订经你审核后生效。"}}</p>
                <small>{d.review_status}</small>
            </div>
            <button class:on=learn disabled=move||ui.pending.get()||paused on:click=move|_|ui.desk(DeskAction::Learn{enabled:!learn})>
                {if learn{"关闭复盘"}else{"开启复盘"}}
            </button>
        </div>
        {entries(ui,Route::Review,search)}
    }
}

pub(super) fn evaluation(ui: Ui) -> impl IntoView {
    let d = ui.board();
    view! {
        <div class="desk-line">
            <div><h3>{icon("book")}"检索与模型建议"</h3>
            <p>{format!("{}{}{}",if d.embedding.is_empty(){"关键词与字符匹配"}else{"关键词与本地语义检索"},if d.history_search{"，检索历史问答"}else{""},if d.tool_lora{"，使用工具建议"}else{""})}</p></div>
            <div class="recall-actions"><button on:click=move|_|ui.panel(Panel::Intelligence)>"配置检索"</button>
            <button on:click=move|_|ui.panel(Panel::Evaluate)>"对照评测"</button></div>
        </div>
        {stats::panel(ui)}
    }
}

pub(super) fn entries(ui: Ui, page: Route, search: RwSignal<String>) -> impl IntoView {
    let skill = page == Route::Skills;
    let review = page == Route::Review;
    let (placeholder, empty) = match page {
        Route::Skills => ("搜索专属技能", "还没有专属技能"),
        Route::Review => ("搜索记忆和技能草稿", "暂无待审核的草稿"),
        _ => ("搜索模型专属记忆", "还没有模型专属记忆"),
    };
    let mut list = ui.board().entries;
    list.retain(|e| {
        if review {
            !e.pending.is_empty()
        } else {
            e.skill == skill && !e.body.is_empty()
        }
    });
    list.sort_by_key(|e| (e.pending.is_empty(), !e.pinned));
    view! {
        <div class="desk-actions">
            <input type="search" aria-label=placeholder placeholder=placeholder prop:value=search.get_untracked()
                on:input=move|ev|search.set(event_target_value(&ev))/>
            {(!review).then(||view!{<button on:click=move|_|ui.panel(Panel::Write(Knowledge{skill,..Default::default()}))>
                {icon("plus")}{if skill{"新技能"}else{"新记忆"}}
            </button>})}
        </div>
        {move||{
            let q=search.get().trim().to_lowercase();
            let items=list.iter().filter(|e|format!("{} {} {}",e.title,e.body,e.pending).to_lowercase().contains(&q)).collect::<Vec<_>>();
            if items.is_empty(){
                return view!{<p class="list-empty">{if list.is_empty(){empty}else{"没有匹配的条目"}}</p>}.into_any()
            }
            items.into_iter().map(|e|entry(ui,e.clone())).collect_view().into_any()
        }}
    }
}
