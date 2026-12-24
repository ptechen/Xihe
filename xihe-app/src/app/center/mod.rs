use super::*;
mod agents;
mod board;
mod forms;
mod knowledge;
mod mcp;
mod stats;
mod tasks;
use forms::*;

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
    Remove(String),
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
    fn panel(self, panel: Panel) {
        self.edit(Edit::Center(panel));
    }
    fn connection(self) -> Option<ChannelInfo> {
        let a = self.current();
        self.state.with(|s| {
            s.channels
                .iter()
                .find(|c| c.agent == a.id && c.model == a.model)
                .cloned()
        })
    }
    fn board(self) -> Desk {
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
                    self.edit(Edit::Closed);
                    self.open(room.clone(), a.id);
                    if let Ok(s) = call::<Snapshot>(Request::Load).await {
                        self.refresh(s)
                    }
                    self.watch(room);
                }
            }
            self.pending.set(false);
        })
    }
}

pub(super) fn editor(ui: Ui, panel: Panel) -> (&'static str, AnyView) {
    match panel{
        Panel::Card{plan,..}=>(if plan {"新建任务"}else{"新建作业"},board::editor(ui,panel)),
        Panel::Evaluate=>("学习对照评测",evaluate(ui).into_any()),
        Panel::Intelligence=>("检索与模型建议",intelligence(ui).into_any()),
        Panel::Write(e)=>{
            let title=match (e.skill,e.id.is_empty()){
                (true,true)=>"新建专属技能",
                (true,false)=>"编辑专属技能",
                (false,true)=>"新建模型专属记忆",
                (false,false)=>"编辑模型专属记忆",
            };
            (title,write(ui,e).into_any())
        },
        Panel::Forget(id)=>("删除条目",view!{<form on:submit=move|ev|{ev.prevent_default();ui.desk(DeskAction::Update{id:id.clone(),action:Change::Forget})}>
            <p>"此条目和它的修订历史会被删除，已保存的对话不变。"</p>
            <button class="primary save">"确认删除"</button></form>}.into_any()),
        Panel::Connect=>("配置工具",connect(ui).into_any()),
        Panel::Channel=>("连接消息渠道",channel(ui).into_any()),
        Panel::Remove(id)=>("删除计划",view!{<form on:submit=move|ev|{ev.prevent_default();ui.desk(DeskAction::Manage{id:id.clone(),delete:true})}>
            <p>"删除后不再安排新任务，正在执行的任务和已有会话会保留。"</p>
            <button class="primary save">"确认删除"</button></form>}.into_any())
    }
}

fn no_model(ui: Ui) -> impl IntoView {
    view! {
        <div class="desk-empty">{icon("layers")}<h3>"先为当前智能体选择模型"</h3>
            <p>"连接模型后即可使用此功能。"</p>
            <button class="import" on:click=move|_|{
                if ui.model_list_empty(){
                    ui.goto(Route::Models);
                    ui.edit(Edit::Model(Model::default()));
                }else{
                    ui.goto(Route::Profile);
                    ui.edit(Edit::Agent(ui.current()));
                }
            }>
                {if ui.model_list_empty(){"添加模型"}else{"选择模型"}}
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
                    && let Ok(s) = call::<Snapshot>(Request::Load).await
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
    if section == Route::Overview || page == Route::Channels {
        ui.monitor(page);
    }
    let scope = Memo::new(move |_| (ui.current().id, ui.model().map(|m| m.id)));
    let search = RwSignal::new(String::new());
    let refresh = |glyph| {
        view! {
            <button class="refresh" aria-label="刷新" title="刷新"
                disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Load)>
                {icon(glyph)}<span>"刷新"</span>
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
                        <button class="crumb" on:click=move|_|ui.goto(Route::Agents)>{icon("left")}"智能体列表"</button>
                    })}
                    <h2 class="cut">{move||match section {
                        Route::Overview=>"任务中心".to_owned(),
                        Route::Agents=>ui.current().name,
                        _=>"记忆与学习".to_owned(),
                    }}</h2>
                    <p class="cut">{move||{
                        let model=ui.model().map(|m|m.name).unwrap_or_else(||"未选择模型".into());
                        if section==Route::Agents{format!("默认模型 · {model}")}else{format!("{}  /  {model}",ui.current().name)}
                    }}</p>
                </div>
                {corner}
            </div>
            {navigation}
            {move||{
                let (agent,model)=scope.get();
                if agent.is_empty() {
                    return view!{<div class="desk-empty"><h3>"还没有智能体"</h3><button class="import" on:click=move|_|ui.goto(Route::Agents)>"管理智能体"</button></div>}.into_any();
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
