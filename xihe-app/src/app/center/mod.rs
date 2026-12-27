use super::*;
mod agents;
mod board;
mod forms;
mod knowledge;
mod mcp;
mod stats;
mod tasks;
use forms::*;

fn primary_channel(s: &Snapshot, agent: &str, model: &str) -> Option<ChannelInfo> {
    s.channels
        .iter()
        .find(|c| c.agent == agent && c.model == model && c.primary)
        .cloned()
}

fn channel_label(c: &ChannelInfo) -> String {
    format!("{} · #{:.8}", c.service, c.id)
}

#[derive(Clone, PartialEq)]
pub(super) enum Panel {
    Card {
        plan: bool,
        question: String,
        after: String,
        rows: RwSignal<Vec<BoardRow>>,
        waiting: RwSignal<bool>,
        issue: RwSignal<String>,
    },
    Intelligence,
    Evaluate,
    Write(Knowledge),
    Forget(String),
    Connect,
    Channel,
    Remove(String, String),
}

impl Ui {
    fn desk(self, action: DeskAction) {
        let a = self.current();
        self.apply(Request::Desk {
            agent: a.id,
            model: a.model,
            action,
        })
    }
    pub(super) fn panel(self, panel: Panel) {
        self.edit(Edit::Center(panel));
    }
    pub(super) fn grant_button(self, route: String) -> impl IntoView {
        let choice = RwSignal::new("default".to_string());
        move || {
            let grant = self
                .state
                .with(|s| s.grants.iter().find(|g| g.route == route).cloned());
            let enabled = grant.is_some();
            let selected = grant
                .map(|g| g.profile)
                .unwrap_or_else(|| choice.get_untracked());
            let id = route.clone();
            view! {
                <select aria-label=tr(TextKey::RemoteScope) disabled=enabled on:change=move|e|choice.set(event_target_value(&e))>
                    {profile_options(self,&selected)}
                </select>
                <button type="button" class:on=enabled disabled=move||self.pending.get() on:click=move|_|{
                    let a=self.current();
                    if enabled || window().confirm_with_message(tr(TextKey::RemoteWarning)).unwrap_or(false) {
                        self.apply(Request::Grant{target:RemoteGrant{route:id.clone(),agent:a.id,model:a.model,profile:choice.get_untracked()},enabled:!enabled})
                    }
                }>{tr(if enabled{TextKey::RemoteRevoke}else{TextKey::RemoteGrant})}</button>
            }
        }
    }
    fn connection(self) -> Option<ChannelInfo> {
        let a = self.current();
        self.state.with(|s| primary_channel(s, &a.id, &a.model))
    }
    pub(super) fn board(self) -> Desk {
        let a = self.current();
        self.state
            .with(|s| s.data.desk(&a.id, &a.model).cloned().unwrap_or_default())
    }
    fn run_plan(self, plan: Plan) {
        if self.pending.get_untracked() {
            return;
        }
        self.pending.set(true);
        self.error.set(String::new());
        let a = self.current();
        let origin = (
            self.scope(),
            self.page.get_untracked(),
            self.dialog.get_untracked(),
        );
        spawn_local(async move {
            match call::<String>(Request::RunTask {
                agent: a.id.clone(),
                model: a.model,
                plan,
            })
            .await
            {
                Err(e) => self.error.set(e),
                Ok(room) => {
                    if origin
                        == (
                            self.scope(),
                            self.page.get_untracked(),
                            self.dialog.get_untracked(),
                        )
                    {
                        self.edit(Edit::Closed);
                        self.open(room.clone(), a.id);
                    }
                    self.track_run(room);
                }
            }
            self.pending.set(false);
        })
    }
}

pub(super) fn editor(ui: Ui, panel: Panel) -> (&'static str, AnyView) {
    match panel{
        Panel::Card{plan,..}=>(if plan {tr(TextKey::NewTask)}else{tr(TextKey::NewJob)},board::editor(ui,panel)),
        Panel::Evaluate=>(tr(TextKey::LearningComparison),evaluate(ui).into_any()),
        Panel::Intelligence=>(tr(TextKey::RetrievalAndSuggestions),intelligence(ui).into_any()),
        Panel::Write(e)=>{
            let title=match (e.skill,e.id.is_empty()){
                (true,true)=>tr(TextKey::NewPrivateSkill),
                (true,false)=>tr(TextKey::EditPrivateSkill),
                (false,true)=>tr(TextKey::NewModelMemory),
                (false,false)=>tr(TextKey::EditModelMemory),
            };
            (title,write(ui,e).into_any())
        },
        Panel::Forget(id)=>(tr(TextKey::DeleteEntry),view!{<form on:submit=move|ev|{ev.prevent_default();ui.desk(DeskAction::Update{id:id.clone(),action:Change::Forget})}>
            <p>{tr(TextKey::DeleteEntryWarning)}</p>
            <button class="primary save">{tr(TextKey::ConfirmDelete)}</button></form>}.into_any()),
        Panel::Connect=>(tr(TextKey::ConfigureTools),connect(ui).into_any()),
        Panel::Channel=>(tr(TextKey::ConnectMessagingChannel),channel(ui).into_any()),
        Panel::Remove(id,model)=>(tr(TextKey::DeleteSchedule),view!{<form on:submit=move|ev|{ev.prevent_default();ui.apply(Request::Desk{agent:ui.session.agent.get_untracked(),model:model.clone(),action:DeskAction::Manage{id:id.clone(),delete:true,run_now:false,confirmed_destination:None}})}>
            <p>{tr(TextKey::DeleteScheduleWarning)}</p>
            <button class="primary save">{tr(TextKey::ConfirmDelete)}</button></form>}.into_any())
    }
}

fn no_model(ui: Ui) -> impl IntoView {
    view! {
        <div class="desk-empty">{icon("layers")}<h3>{tr(TextKey::ChooseAgentModelFirst)}</h3>
            <p>{tr(TextKey::ConnectModelFirst)}</p>
            <button class="import" on:click=move|_|{
                if ui.model_list_empty(){
                    ui.goto(Route::Models);
                    ui.edit(Edit::Model(Model::default()));
                }else{
                    ui.goto(Route::Profile);
                    ui.edit(Edit::Agent(ui.current()));
                }
            }>
                {if ui.model_list_empty(){tr(TextKey::AddModel)}else{tr(TextKey::ChooseModel)}}
            </button>
        </div>
    }
}

impl Ui {
    fn model_list_empty(self) -> bool {
        self.state.with(|s| s.data.models.is_empty())
    }

    fn monitor(self, page: Route) {
        let mounted = StoredValue::new(());
        spawn_local(async move {
            let visible =
                || mounted.try_get_value().is_some() && self.page.try_get_untracked() == Some(page);
            let idle = || {
                visible()
                    && self.dialog.get_untracked() == Edit::Closed
                    && !self.pending.get_untracked()
            };
            while visible() {
                TimeoutFuture::new(4000).await;
                if idle()
                    && let Ok(Some(s)) = self
                        .fetch::<Option<Snapshot>>(Request::Changes {
                            revision: self.state.with_untracked(|s| s.revision),
                        })
                        .await
                    && idle()
                    && self.state.with_untracked(|old| *old != s)
                {
                    self.refresh(s);
                }
            }
        });
    }
}

#[component]
pub(super) fn Center(ui: Ui, page: Route) -> impl IntoView {
    let section = page.section();
    if section == Route::Overview || matches!(page, Route::Channels | Route::Skills) {
        ui.monitor(page);
    }
    let scope = Memo::new(move |_| (ui.current().id, ui.model().map(|m| m.id)));
    let search = RwSignal::new(String::new());
    let refresh = |glyph| {
        view! {
            <button class="refresh" aria-label=tr(TextKey::Refresh) title=tr(TextKey::Refresh)
                disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Load)>
                {icon(glyph)}<span>{tr(TextKey::Refresh)}</span>
            </button>
        }
    };
    let tabs = page.navigation(ui);
    let (corner, navigation) = match page.illustration() {
        Some(art) => (
            art.into_any(),
            view! {<div class="desk-nav">{tabs}{refresh("refresh")}</div>}.into_any(),
        ),
        None => (refresh("history").into_any(), tabs.into_any()),
    };
    view! {
        <section class="scroll center"><div class="content">
            <div class="desk-top">
                <div>
                    {(section==Route::Agents).then(||view!{
                        <button class="crumb" on:click=move|_|ui.goto(Route::Agents)>{icon("left")}{tr(TextKey::AllAgents)}</button>
                    })}
                    <h2 class="cut">{move||match section {
                        Route::Overview=>tr(TextKey::TaskCenter).to_owned(),
                        Route::Agents=>ui.current().display_name(),
                        _=>tr(TextKey::MemoryAndLearning).to_owned(),
                    }}</h2>
                    <p class="cut">{move||{
                        let model=ui.model().map(|m|m.name).unwrap_or_else(||tr(TextKey::NoModelSelected).into());
                        if section==Route::Agents{tr(FormatKey::DefaultModel(&model))}else{format!("{}  /  {model}",ui.current().display_name())}
                    }}</p>
                </div>
                {corner}
            </div>
            {navigation}
            {move||{
                let (agent,model)=scope.get();
                if agent.is_empty() {
                    return view!{<div class="desk-empty"><h3>{tr(TextKey::NoAgents)}</h3><button class="import" on:click=move|_|ui.goto(Route::Agents)>{tr(TextKey::ManageAgents)}</button></div>}.into_any();
                }
                if section==Route::Overview {
                    if model.is_none(){
                        return view!{{move||board::background(ui)}{no_model(ui)}}.into_any()
                    }
                    return board::show(ui,page).into_any();
                }
                let connected=model.is_some();
                (move||match page {
                    Route::Profile=>agents::profile(ui).into_any(),
                    Route::Learning=>learning::panel(ui,ui.current().id).into_any(),
                    Route::Memory=>knowledge::memory(ui,search,connected).into_any(),
                    Route::Skills=>agents::skills(ui,search,connected).into_any(),
                    _ if !connected=>no_model(ui).into_any(),
                    Route::Tools=>agents::tools(ui,ui.board().connections).into_any(),
                    Route::Channels=>agents::messages(ui).into_any(),
                    Route::Review=>knowledge::review(ui,search).into_any(),
                    Route::Evaluation=>knowledge::evaluation(ui).into_any(),
                    _=>unreachable!("dedicated page"),
                }).into_any()
            }}
        </div></section>
    }
}

fn profile_options(ui: Ui, selected: &str) -> impl IntoView + use<> {
    let commands = ui.state.with_untracked(|s| s.board_commands.clone());
    [
        ("default", TextKey::SourceCopyOnly),
        ("clock", TextKey::AllowUtcTime),
        ("count_lines", TextKey::AllowLineCount),
        ("sort_lines", TextKey::AllowSort),
        ("system", TextKey::AllowSystemQuery),
        ("search", TextKey::SearchTask),
        ("browser", TextKey::BrowseTask),
    ]
    .into_iter()
    .filter_map(|(id,key)|{
        let supported=matches!(id,"default"|"search"|"browser")||commands.iter().any(|cmd|cmd==id);
        // Keep a revoked platform capability visible only for an existing grant.
        (supported||selected==id).then(||view!{<option value=id disabled=!supported selected=selected==id>{tr(key)}</option>})
    })
    .collect_view()
}
