use super::*;
mod board;
mod forms;
use forms::*;

#[derive(Clone, PartialEq)]
pub(super) enum Panel {
    Card {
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
    Plan,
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
        Panel::Card{..}=>("新建作业",board::editor(ui,panel)),
        Panel::Evaluate=>("学习对照评测",evaluate(ui).into_any()),
        Panel::Intelligence=>("检索与模型建议",intelligence(ui).into_any()),
        Panel::Write(e)=>(if e.skill{"编辑技能"}else{"编辑长期记忆"},write(ui,e).into_any()),
        Panel::Forget(id)=>("删除条目",view!{<form on:submit=move|ev|{ev.prevent_default();ui.desk(DeskAction::Update{id:id.clone(),action:Change::Forget})}>
            <p>"此条目和它的修订历史会被删除，已保存的对话不变。"</p>
            <button class="primary save">"确认删除"</button></form>}.into_any()),
        Panel::Plan=>("新建任务",plan(ui).into_any()),
        Panel::Connect=>("配置工具",connect(ui).into_any()),
        Panel::Channel=>("连接消息渠道",channel(ui).into_any()),
        Panel::Remove(id)=>("删除计划",view!{<form on:submit=move|ev|{ev.prevent_default();ui.desk(DeskAction::Manage{id:id.clone(),delete:true})}>
            <p>"删除后不再安排新任务，正在执行的任务和已有会话会保留。"</p>
            <button class="primary save">"确认删除"</button></form>}.into_any())
    }
}

#[component]
pub(super) fn Center(ui: Ui) -> impl IntoView {
    let tab = RwSignal::new(0);
    let search = RwSignal::new(String::new());
    spawn_local(async move {
        while tab.try_get_untracked().is_some() {
            TimeoutFuture::new(4000).await;
            let visible = || {
                matches!(tab.try_get_untracked(), Some(1 | 3))
                    && ui.dialog.get_untracked() == Edit::Closed
                    && !ui.pending.get_untracked()
            };
            if visible()
                && let Ok(s) = call::<Snapshot>(Request::Load).await
                && visible()
                && ui.state.with_untracked(|old| *old != s)
            {
                ui.refresh(s);
            }
        }
    });
    view! {
        <section class="scroll center"><div class="content">
        <div class="desk-top"><div><h2>"工作中心"</h2>
            <p class="cut">{move||format!("{}  /  {}",ui.current().name,ui.model().map(|m|m.name).unwrap_or_else(||"未选择模型".into()))}</p></div>
            <button class="refresh" disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Load)>{icon("history")}"刷新"</button>
        </div>
        <div class="tabs">{["记忆与技能","任务与协作","工具连接","消息渠道","任务看板"].into_iter().enumerate().map(|(i,name)|view!{
            <button class:current=move||tab.get()==i on:click=move|_|tab.set(i)>{name}</button>
        }).collect_view()}</div>
        {move||{
            if ui.model().is_none(){
                return view!{ { (tab.get()==4).then(||board::background(ui)) }<div class="blank">{icon("layers")}<h3>"先为当前智能体选择模型"</h3>
                    <button class="import" on:click=move|_|ui.goto("智能体")>"管理智能体"</button></div>}.into_any()
            }
            let d=ui.board();
            match tab.get(){
                0=>knowledge(ui,d,search).into_any(),
                1=>schedules(ui,d).into_any(),
                2=>tools(ui,d.connections).into_any(),
                4=>board::show(ui).into_any(),
                _=>messages(ui).into_any()
            }
        }}
        </div></section>
    }
}

fn knowledge(ui: Ui, d: Desk, search: RwSignal<String>) -> impl IntoView {
    let learn = d.learn;
    let paused = ui
        .state
        .with(|s| s.learning.get(&ui.agent.get()).is_some_and(|p| p.paused));
    let empty = d.entries.is_empty();
    let list = d.entries;
    view! {
        <div class="desk-line">
            <div><h3>{icon("brain")}"反馈复盘"</h3>
            <p>{if paused{"当前智能体已暂停学习，也暂停引用记忆和技能。"}else{"开启后，好评和技能纠错会把本轮问答交给当前模型再分析一次。新记忆和技能修订需你审核。"}}
            </p><small>{d.review_status}</small></div>
            <button class:on=learn disabled=move||ui.pending.get()||paused on:click=move|_|ui.desk(DeskAction::Learn{enabled:!learn})>
                {if learn{"关闭复盘"}else{"开启复盘"}}</button>
        </div>
        <div class="desk-line"><div><h3>{icon("book")}"检索与模型建议"</h3>
        <p>{format!("{}{}{}",if d.embedding.is_empty(){"关键词与字符匹配"}else{"关键词与本地语义检索"},if d.history_search{"，检索历史问答"}else{""},if d.tool_lora{"，使用工具建议"}else{""})}</p></div>
        <div class="recall-actions"><button on:click=move|_|ui.panel(Panel::Intelligence)>"配置检索"</button>
        <button disabled=paused on:click=move|_|ui.panel(Panel::Evaluate)>"对照评测"</button></div></div>
        <div class="desk-actions">
            <input type="search" aria-label="筛选知识" placeholder="搜索记忆和技能" prop:value=search.get_untracked()
                on:input=move|ev|search.set(event_target_value(&ev))/>
            <button on:click=move|_|ui.panel(Panel::Write(Knowledge::default()))>{icon("plus")}"新记忆"</button>
            <button on:click=move|_|ui.panel(Panel::Write(Knowledge{skill:true,..Default::default()}))>{icon("plus")}"新技能"</button>
        </div>
        {move||{
            let q=search.get().to_lowercase();
            let mut items=list.iter().filter(|e|format!("{} {} {}",e.title,e.body,e.pending).to_lowercase().contains(&q)).cloned().collect::<Vec<_>>();
            items.sort_by_key(|e| (e.pending.is_empty(),!e.pinned));
            if items.is_empty(){
                return view!{<div class="desk-empty">{icon("book")}<h3>{if empty{"这里保存跨会话的记忆和技能"}else{"没有匹配的条目"}}</h3>
                <p>{if empty{"记忆用于保留事实，技能用于复用操作步骤。两者只在当前智能体和模型中生效。"}else{"试试其他关键词。"}}</p></div>}.into_any()
            }
            items.into_iter().map(|e|entry(ui,e)).collect_view().into_any()
        }}
    }
}

fn entry(ui: Ui, e: Knowledge) -> impl IntoView {
    let change = |action: Change, label: &'static str| {
        let id = e.id.clone();
        view! {<button on:click=move|_|ui.desk(DeskAction::Update{id:id.clone(),action})>{label}</button>}
    };
    let edit = e.clone();
    let forget = e.id.clone();
    let meta = if e.skill {
        format!("技能 · {} 次认可 / {} 次纠正", e.hits, e.misses)
    } else if e.pinned {
        "记忆 · 常用".into()
    } else {
        "记忆".into()
    };
    view! {
        <section class="desk-entry"><small>{meta}{if !e.active && !e.body.is_empty(){" · 已停用"}else{""}}</small>
        <h3>{if e.skill{format!("/{}",e.title)}else{e.title.clone()}}</h3>
        <p>{e.body.clone()}</p>
        {(!e.pending.is_empty()).then(||view!{
            <div class="proposal"><strong>"待审核"</strong><p>{e.pending.clone()}</p>
                <div class="desk-buttons">{change(Change::Publish,"确认采用")}{change(Change::Discard,"舍弃草稿")}</div></div>})}
        <div class="desk-buttons">
            <button on:click=move|_|ui.panel(Panel::Write(edit.clone()))>{if e.pending.is_empty(){"编辑"}else{"编辑草稿"}}</button>
            {(!e.body.is_empty()).then(||change(Change::Toggle,if e.active{"停用"}else{"启用"}))}
            {(!e.history.is_empty()).then(||change(Change::Rollback,"恢复上一版"))}
            <button on:click=move|_|ui.panel(Panel::Forget(forget.clone()))>"删除"</button>
        </div></section>
    }
}

fn schedules(ui: Ui, d: Desk) -> impl IntoView {
    view! {
        <div class="desk-line"><div><h3>{icon("clock")}"任务计划"</h3>
            <p>"可立即执行、延时或按间隔重复。可在任务看板开启后台运行，错过的任务只补一次。"</p></div>
            <button class="on" on:click=move|_|ui.panel(Panel::Plan)>{icon("plus")}"新建任务"</button></div>
        {d.schedules.is_empty().then(||view!{<div class="desk-empty">{icon("bolt")}<h3>"暂无计划"</h3>
            <p>"选择协作者后，当前智能体会分配子任务并汇总各自的意见。"</p></div>})}
        {d.schedules.into_iter().map(|t|{
            let id=t.id.clone();
            let del=t.id;
            let room=t.last_room.clone();
            let next=if t.enabled {format!(" · 下次执行 {}",String::from(js_sys::Date::new(&JsValue::from_f64(t.next as f64 * 1000.)).to_locale_string("zh-CN",&JsValue::UNDEFINED)))}else if t.minutes>0 && !t.status.starts_with("已暂停") {" · 已停止调度".into()}else{String::new()};
            let repeat=if t.minutes>0{format!("每 {} 分钟",t.minutes)}else{"单次".into()};
            view!{<section class="desk-entry"><small>{format!("{} · {}{}",repeat,t.status,next)}</small>
                <p>{t.plan.text}</p>
                <small>{format!("{} 位协作者{}",t.plan.peers.len(),if t.plan.deliver{" · 推送结果"}else{""})}</small>
                <div class="desk-buttons">
                    {(!room.is_empty()).then(||view!{<button on:click=move|_|ui.open(room.clone(),ui.agent.get_untracked())>"查看会话"</button>})}
                    <button on:click=move|_|ui.desk(DeskAction::Manage{id:id.clone(),delete:false})>
                        {if t.enabled{"暂停计划"}else if t.plan.deliver{"恢复并推送至当前渠道"}else{"恢复计划"}}</button>
                    <button on:click=move|_|ui.panel(Panel::Remove(del.clone()))>"删除计划"</button></div></section>}
        }).collect_view()}
    }
}

fn tools(ui: Ui, c: Connections) -> impl IntoView {
    view! {
        <div class="desk-line"><div><h3>{icon("plug")}"本机工具"</h3><p>"插件和本机 MCP 服务在只读沙箱内运行。每个智能体和模型单独配置。"</p></div>
        <button class="on" on:click=move|_|ui.panel(Panel::Connect)>"配置工具"</button></div>
        {[
            ("code","MCP 服务",if c.tools.is_empty(){"尚未授权工具".into()}else{c.tools.into_iter().map(|t|t.name).collect::<Vec<_>>().join(" · ")}),
            ("cloud","浏览器",if c.page.is_empty(){"尚未指定可访问的页面".into()}else{c.page}),
            ("computer","设备节点",if c.nodes.is_empty(){"未授权".into()}else{c.nodes.join("、")}),
            ("computer","macOS 桌面",if c.desktop{"已授权打开指定应用与新建草稿"}else{"未授权"}.into())
        ].into_iter().map(|(glyph,name,status)|view!{<div class="desk-line"><div><h3>{icon(glyph)}{name}</h3><p>{status}</p></div></div>}).collect_view()}
    }
}

fn messages(ui: Ui) -> impl IntoView {
    let linked = ui.connection();
    view! {
        <div class="desk-line"><div><h3>{icon("chat")}"消息渠道"</h3><p>"凭据仅在当前服务进程内有效。断开后停止监听和后续推送。"</p></div>
        {if let Some(c)=linked{
            view!{<button on:click=move|_|ui.apply(Request::Channel{agent:c.agent.clone(),model:c.model.clone(),service:"off".into(),secret:String::new(),chat:String::new()})>"断开渠道"</button>}.into_any()
        }else{view!{<button class="on" on:click=move|_|ui.panel(Panel::Channel)>"连接渠道"</button>}.into_any()}}</div>
        { [("telegram","Telegram","监听指定用户的私聊并回复，支持推送任务结果。"),("weixin","微信 iLink","接收指定用户的私聊并回复。"),("feishu_app","飞书自建应用","在指定会话中读取指定用户的消息并回复。"),("feishu","飞书群机器人","只推送已勾选发送结果的任务。")].into_iter().map(|(key,title,note)|{
            let label=ui.connection().filter(|c|c.service==key).map(|c|c.status).unwrap_or_else(||"未连接".into());
            view!{<div class="desk-line"><div><h3>{title}</h3><p>{note}</p></div><small>{label}</small></div>}
        }).collect_view()}
    }
}
