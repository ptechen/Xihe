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
        tr(FormatKey::SkillFeedback {
            positive: e.hits,
            corrections: e.misses,
        })
    } else if e.pinned {
        tr(TextKey::FrequentPrivateMemory).into()
    } else {
        tr(TextKey::PrivateMemory).into()
    };
    view! {
        <section class="desk-entry"><small>{meta}{if !e.active && !e.body.is_empty(){tr(TextKey::DisabledSuffix)}else{""}}</small>
        <h3>{if e.skill{format!("/{}",e.title)}else{e.title.clone()}}</h3>
        <p>{e.body.clone()}</p>
        {(!e.allowed.is_empty()).then(||view!{<small>{tr(FormatKey::AllowedTools(&e.allowed.join(tr(TextKey::ListSeparator))))}</small>})}
        {e.history.last().map(|previous|{
            let (title,body,tools)=match previous{
                KnowledgeRevision::Legacy(body)=>(&e.title,body,String::new()),
                KnowledgeRevision::Saved{title,body,allowed}=>(title,body,allowed.join(tr(TextKey::ListSeparator))),
            };
            view!{<details class="consult"><summary>{tr(TextKey::ViewPreviousVersion)}</summary><b>{title.clone()}</b>
                <p>{body.clone()}</p>
                {e.skill.then(||view!{<small>{if tools.is_empty(){tr(TextKey::TextOnly).to_owned()}else{tr(FormatKey::AllowedTools(&tools))}}</small>})}
            </details>}
        })}
        {(!e.pending.is_empty()).then(||view!{
            <div class="proposal"><strong>{tr(TextKey::PendingReview)}</strong><p>{e.pending.clone()}</p>
                <div class="desk-buttons">{change(Change::Publish,tr(TextKey::ApproveDraft))}{change(Change::Discard,tr(TextKey::DiscardDraft))}</div></div>})}
        <div class="desk-buttons">
            <button on:click=move|_|ui.panel(Panel::Write(edit.clone()))>{if e.pending.is_empty(){tr(TextKey::Edit)}else{tr(TextKey::EditDraft)}}</button>
            {(!e.body.is_empty()).then(||change(Change::Toggle,if e.active{tr(TextKey::Disable)}else{tr(TextKey::Enable)}))}
            {(!e.skill && !e.body.is_empty()).then(||view!{
                <button disabled=move||ui.pending.get() on:click=move|_|ui.document(ui.current().id,"MEMORY.md",&copy)>{tr(TextKey::CopyToSharedMemory)}</button>
            })}
            {(e.skill && !e.body.is_empty()).then(||view!{<button on:click=move|_|{
                let agent=ui.current();
                ui.edit(Edit::Export(SkillSource::Desk{agent:agent.id,model:agent.model,id:export.clone()}))
            }>{tr(TextKey::ExportSkill)}</button>
            <button on:click=move|_|ui.edit(Edit::PublishSkill(publish.clone()))>{tr(TextKey::PublishGlobally)}</button>})}
            {(!e.history.is_empty()).then(||change(Change::Rollback,tr(TextKey::RestorePreviousVersion)))}
            <button on:click=move|_|ui.panel(Panel::Forget(forget.clone()))>{tr(TextKey::Delete)}</button>
        </div></section>
    }
}

pub(super) fn memory(ui: Ui, search: RwSignal<String>, connected: bool) -> impl IntoView {
    view! {
        <div class="desk-line">
            <div><h3>{icon("book")}{tr(TextKey::SharedMemory)}</h3>
                <p>{tr(TextKey::SharedMemoryHint)}</p>
            </div>
            <button on:click=move|_|ui.goto(Route::SharedMemory)>{icon("pen")}{tr(TextKey::LongTermMemory)}</button>
        </div>
        <div class="desk-line">
            <div><h3>{icon("brain")}{tr(TextKey::ModelMemory)}</h3><p>{tr(TextKey::ModelMemoryHint)}</p></div>
            <button on:click=move|_|ui.goto(Route::Review)>{tr(TextKey::ReviewDrafts)}{icon("right")}</button>
        </div>
        {if connected{entries(ui,Route::Memory,search).into_any()}else{no_model(ui).into_any()}}
    }
}

pub(super) fn review(ui: Ui, search: RwSignal<String>) -> impl IntoView {
    let d = ui.board();
    let learn = d.learn;
    let paused = ui.state.with(|s| {
        s.learning
            .get(&ui.session.agent.get())
            .is_some_and(|p| p.paused)
    });
    view! {
        <div class="desk-line">
            <div><h3>{icon("brain")}{tr(TextKey::FeedbackReview)}</h3>
                <p>{if paused{tr(TextKey::LearningPausedHint)}else{tr(TextKey::FeedbackReviewHint)}}</p>
                <small>{i18n::message(&d.review_status)}</small>
            </div>
            <button class:on=learn disabled=move||ui.pending.get()||paused on:click=move|_|ui.desk(DeskAction::Learn{enabled:!learn})>
                {if learn{tr(TextKey::DisableFeedbackReview)}else{tr(TextKey::EnableFeedbackReview)}}
            </button>
        </div>
        {entries(ui,Route::Review,search)}
    }
}

pub(super) fn evaluation(ui: Ui) -> impl IntoView {
    let d = ui.board();
    view! {
        <div class="desk-line">
            <div><h3>{icon("book")}{tr(TextKey::RetrievalAndSuggestions)}</h3>
            <p>{format!("{}{}{}",if d.embedding.is_empty(){tr(TextKey::KeywordSearch)}else{tr(TextKey::SemanticSearch)},if d.history_search{tr(TextKey::SearchHistorySuffix)}else{""},if d.tool_lora{tr(TextKey::ToolSuggestionsSuffix)}else{""})}</p></div>
            <div class="recall-actions"><button on:click=move|_|ui.panel(Panel::Intelligence)>{tr(TextKey::ConfigureRetrieval)}</button>
            <button on:click=move|_|ui.panel(Panel::Evaluate)>{tr(TextKey::Comparison)}</button></div>
        </div>
        {stats::panel(ui)}
    }
}

pub(super) fn entries(ui: Ui, page: Route, search: RwSignal<String>) -> impl IntoView {
    let skill = page == Route::Skills;
    let review = page == Route::Review;
    let (placeholder, empty) = match page {
        Route::Skills => (
            tr(TextKey::SearchPrivateSkills),
            tr(TextKey::NoPrivateSkills),
        ),
        Route::Review => (tr(TextKey::SearchDrafts), tr(TextKey::NoPendingDrafts)),
        _ => (tr(TextKey::SearchModelMemory), tr(TextKey::NoModelMemory)),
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
                {icon("plus")}{if skill{tr(TextKey::NewSkill)}else{tr(TextKey::NewMemory)}}
            </button>})}
        </div>
        {move||{
            let q=search.get().trim().to_lowercase();
            let items=list.iter().filter(|e|format!("{} {} {}",e.title,e.body,e.pending).to_lowercase().contains(&q)).collect::<Vec<_>>();
            if items.is_empty(){
                return view!{<p class="list-empty">{if list.is_empty(){empty}else{tr(TextKey::NoMatchingEntries)}}</p>}.into_any()
            }
            items.into_iter().map(|e|entry(ui,e.clone())).collect_view().into_any()
        }}
    }
}
