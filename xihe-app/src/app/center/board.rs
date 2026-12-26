use super::*;

#[derive(Clone, Copy)]
struct Board {
    ui: Ui,
    rows: RwSignal<Vec<BoardRow>>,
    waiting: RwSignal<bool>,
    issue: RwSignal<String>,
}
impl Board {
    fn request(self, action: BoardAction) {
        if self.waiting.try_get_untracked() != Some(false) {
            return;
        }
        let model = self.ui.state.with_untracked(|s| {
            s.data
                .agents
                .iter()
                .find(|a| a.id == self.ui.agent.get_untracked())
                .map(|a| a.model.clone())
                .unwrap_or_default()
        });
        self.waiting.set(true);
        spawn_local(async move {
            let creating = matches!(action, BoardAction::Create { .. });
            let updating = !matches!(action, BoardAction::List);
            let result = call::<BoardSnapshot>(Request::Board { model, action }).await;
            if self.waiting.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(board) => {
                    if !self.issue.with_untracked(String::is_empty) {
                        self.issue.set(String::new());
                    }
                    if self.rows.with_untracked(|rows| *rows != board.tasks) {
                        self.rows.set(board.tasks)
                    }
                    if creating {
                        self.ui.edit(Edit::Closed);
                        if self.ui.page.get_untracked() != Route::Board {
                            self.ui.goto(Route::Board);
                        }
                    }
                }
                Err(e) => {
                    if updating {
                        self.ui.error.set(e)
                    } else if self.issue.get_untracked() != e {
                        self.issue.set(e)
                    }
                }
            }
        });
    }
    fn create(self, plan: bool, question: String, after: String) {
        self.ui.panel(Panel::Card {
            plan,
            question,
            after,
            rows: self.rows,
            waiting: self.waiting,
            issue: self.issue,
        });
    }
}

fn login(ui: Ui) -> impl IntoView {
    let enabled = RwSignal::new(None);
    let set = move |value: Option<bool>| {
        spawn_local(async move {
            let opts = js_sys::Object::new();
            if let Some(v) = value {
                let _ = js_sys::Reflect::set(&opts, &"enabled".into(), &v.into());
            }
            match invoke("login_start", opts.into()).await {
                Ok(v) => {
                    enabled.try_set(v.as_bool());
                }
                Err(e) if value.is_some() => ui.error.set(e.as_string().unwrap_or_default()),
                _ => {}
            }
        })
    };
    set(None);
    move || {
        enabled.get().map(|on|view!{<label class="inline"><input type="checkbox" prop:checked=on on:change=move|e|set(Some(event_target_checked(&e)))/>{tr(TextKey::LoginStart)}</label>})
    }
}
pub(super) fn background(ui: Ui) -> impl IntoView {
    let detached = ui.state.with(|s| s.detached);
    let background = ui.state.with(|s| s.data.background);
    view! {
        <div class="desk-line"><div><h3>{icon("clock")}{tr(TextKey::BackgroundMode)}</h3>
        {login(ui)}<p>{if !detached{tr(TextKey::KeepOpen)}else if background{tr(TextKey::BackgroundEnabledHint)}else{tr(TextKey::BackgroundDisabledHint)}}</p></div>
        <button disabled=!detached class:on=background on:click=move|_|ui.apply(Request::Background{enabled:!background})>{if background{tr(TextKey::DisableBackground)}else{tr(TextKey::EnableBackground)}}</button></div>
    }
}

pub(super) fn show(ui: Ui, page: Route) -> impl IntoView {
    let board = Board {
        ui,
        rows: RwSignal::new(vec![]),
        waiting: RwSignal::new(false),
        issue: RwSignal::new(String::new()),
    };
    spawn_local(async move {
        while board.waiting.try_get_untracked().is_some() {
            if ui.dialog.get_untracked() == Edit::Closed {
                board.request(BoardAction::List);
            }
            TimeoutFuture::new(2000).await;
        }
    });
    view! {
        <div class="task-controls">
            <p>{match page{
                Route::Board=>tr(TextKey::SharedBoardHint),
                Route::Runs=>tr(TextKey::RunHistoryHint),
                Route::Plans=>tr(TextKey::TaskSchedulesHint),
                _=>tr(TextKey::TaskOverviewHint),
            }}</p>
            <button class="import" on:click=move|_|board.create(page!=Route::Board,String::new(),String::new())>
                {icon("plus")}{if page==Route::Board{tr(TextKey::NewJob)}else{tr(TextKey::NewTask)}}
            </button>
        </div>
        {move||(!board.issue.get().is_empty()).then(||view!{<p class="board-warning" role="alert">{i18n::message(&board.issue.get())}</p>})}
        {match page{
            Route::Board=>view!{
                {move||background(ui)}
                {move||graph(board.rows.get())}
                {move||{
                    let rows=board.rows.get();
                    if rows.is_empty() && board.issue.get().is_empty(){
                        return view!{<div class="desk-empty">{icon("layers")}<h3>{tr(TextKey::NoJobs)}</h3><p>{tr(TextKey::NewJobHint)}</p></div>}.into_any()
                    }
                    (0..3).map(|i|group(board,&rows,i)).collect_view().into_any()
                }}
            }.into_any(),
            Route::Plans=>(move||tasks::schedules(ui,ui.board())).into_any(),
            _=>(move||activity(board,page)).into_any()
        }}
    }
}

fn graph(rows: Vec<BoardRow>) -> impl IntoView {
    let mut counts = [[0u64; 3]; 2];
    let mut edges = vec![];
    for row in &rows {
        if let Some(parent) = &row.parent {
            let parent = rows
                .iter()
                .find(|r| &r.id == parent)
                .map(|r| r.question.lines().next().unwrap_or(""))
                .unwrap_or(parent);
            let goal = row.question.lines().next().unwrap_or("");
            edges.push(format!("{} → {} · {}", parent, goal, stage(&row.state).1));
        }
        if matches!(row.state.as_str(), "accepted" | "rejected") {
            let group = &mut counts[usize::from(!row.detail["advice"].is_null())];
            group[0] += u64::from(row.state == "accepted");
            group[1] += 1;
            for k in ["input_tokens", "output_tokens"] {
                group[2] += row.detail["spend"][k].as_u64().unwrap_or_default()
            }
        }
    }
    (!rows.is_empty()).then(||view!{
        <details class="desk-entry"><summary>{tr(TextKey::GraphTitle)}</summary>
        {edges.into_iter().map(|edge|view!{<p>{edge}</p>}).collect_view()}
        {counts.into_iter().enumerate().map(|(i,[passed,total,tokens])|{
            let per=tokens.checked_div(passed).map(|v|v.to_string()).unwrap_or_else(||"—".into());
            view!{<p>{tr(if i==0{TextKey::NoAdvice}else{TextKey::HasAdvice})}{format!(" · ✓ {passed}/{total} · {per} tokens/✓")}</p>}
        }).collect_view()}
        <small>{tr(TextKey::ObservedHint)}</small></details>})
}

fn group(board: Board, rows: &[BoardRow], index: usize) -> AnyView {
    let title = [
        tr(TextKey::NeedsAttention),
        tr(TextKey::QueuedAndRunning),
        tr(TextKey::FinishedJobs),
    ][index];
    let items = rows
        .iter()
        .filter(|r| stage(&r.state).0 == index)
        .collect::<Vec<_>>();
    (!items.is_empty())
        .then(|| {
            view! {
                <section class="board-group"><h4>{format!("{title}　{}",items.len())}</h4>
                    {items.into_iter().map(|r|row(board,r.clone())).collect_view()}
                </section>
            }
        })
        .into_any()
}

fn activity(board: Board, page: Route) -> AnyView {
    use tasks::TaskHistory;
    let ui = board.ui;
    let agent = ui.current();
    let runs = ui.state.with(|s| s.runs(&agent));
    let rows = board.rows.get();
    if page == Route::Runs {
        return view! {
            <section class="board-group"><h4>{tr(TextKey::TaskChats)}</h4>
                {runs.is_empty().then(||view!{<p class="list-empty">{tr(TextKey::NoTaskChats)}</p>})}
                {runs.into_iter().map(|r|tasks::session(ui,r)).collect_view()}
            </section>
            {group(board,&rows,0)}
            {group(board,&rows,1)}
            {group(board,&rows,2)}
        }
        .into_any();
    }
    let count = |i| rows.iter().filter(|r| stage(&r.state).0 == i).count();
    let pending = count(0);
    let running = count(1) + runs.iter().filter(|r| r.running()).count();
    let finished = count(2) + runs.iter().filter(|r| !r.running()).count();
    let mut plans = ui.board().schedules;
    let paused = plans
        .iter()
        .filter(|t| !t.enabled && (t.status.starts_with("已暂停 ·") || t.status == "上次运行中断"))
        .map(|t| format!("{} · {}", t.plan.text, t.status))
        .collect::<Vec<_>>();
    let (pending_mail, unsent) = ui.state.with(|s| {
        (
            s.pending_mail,
            s.deliveries
                .iter()
                .filter(|v| matches!(v.status.as_str(), "unknown" | "failed"))
                .count(),
        )
    });
    plans.retain(|t| t.enabled);
    plans.sort_by_key(|t| t.next);
    let empty = pending + running + plans.len() == 0;
    let unavailable = !board.issue.get().is_empty();
    view!{
        {paused.into_iter().map(|message|view!{<button class="board-warning" on:click=move|_|ui.goto(Route::Plans)>{message}</button>}).collect_view()}
        {(pending_mail>0||unsent>0).then(||view!{<button class="board-warning" on:click=move|_|ui.goto(Route::Channels)>{tr(TextKey::MailPending)}" "{pending_mail}" · "{tr(TextKey::DeliveryUnknown)}" "{unsent}</button>})}
        <div class="task-totals">
            {[(Route::Board,tr(TextKey::Pending),pending),(Route::Runs,tr(TextKey::QueuedAndRunning),running),(Route::Plans,tr(TextKey::Scheduled),plans.len()),(Route::Runs,tr(TextKey::Finished),finished)]
                .into_iter().map(|(route,title,n)|view!{
                    <button class:attention=(route==Route::Board&&n>0) on:click=move|_|ui.goto(route)>
                        {title}<strong>{if unavailable&&route!=Route::Plans{"—".into()}else{n.to_string()}}</strong>
                    </button>
                }).collect_view()}
        </div>
        {group(board,&rows,0)}
        {group(board,&rows,1)}
        {runs.into_iter().filter(|r|r.running()).map(|r|tasks::session(ui,r)).collect_view()}
        {(!plans.is_empty()).then(||view!{
            <section class="board-group"><h4>{tr(TextKey::Upcoming)}</h4>
            {plans.into_iter().take(4).map(|p|view!{
                <button class="run-line" on:click=move|_|ui.goto(Route::Plans)>
                    <span><b class="cut">{p.plan.text.clone()}</b><small>{i18n::local_time(p.next)}</small></span>
                    <span>{if p.repeats(){tr(TextKey::Repeating)}else{tr(TextKey::Once)}}{icon("right")}</span>
                </button>
            }).collect_view()}</section>
        })}
        {(empty&&!unavailable).then(||view!{<div class="desk-empty">{icon("bolt")}
            <h3>{tr(TextKey::NoUpcomingTasks)}</h3>
            <p>{tr(TextKey::NewTaskHint)}</p>
        </div>})}
        <div class="desk-line">
            <div><h3>{icon("clock")}{tr(TextKey::BackgroundMode)}</h3><p>{if !ui.state.with(|s|s.detached){tr(TextKey::KeepOpen)}else if ui.state.with(|s|s.data.background){tr(TextKey::BackgroundActive)}else{tr(TextKey::BackgroundInactive)}}</p></div>
            <button on:click=move|_|ui.goto(Route::Board)>{tr(TextKey::ManageBoard)}{icon("right")}</button>
        </div>
    }.into_any()
}

fn stage(state: &str) -> (usize, &'static str) {
    match state {
        "approval" => (0, tr(TextKey::AwaitingApproval)),
        "review" => (0, tr(TextKey::AwaitingAcceptance)),
        "suspended" => (0, tr(TextKey::AwaitingRecovery)),
        "waiting" => (1, tr(TextKey::WaitingForDependency)),
        "running" => (1, tr(TextKey::InProgress)),
        "accepted" => (2, tr(TextKey::Accepted)),
        "rejected" => (2, tr(TextKey::Returned)),
        "blocked" => (2, tr(TextKey::DependencyBlocked)),
        "cancelled" => (2, tr(TextKey::Cancelled)),
        _ => (2, tr(TextKey::Interrupted)),
    }
}

fn row(board: Board, r: BoardRow) -> impl IntoView {
    let decide = |decision: &'static str, label: &'static str| {
        let id = r.id.clone();
        let revision = r.revision;
        view! {<button disabled=move||board.waiting.get() on:click=move|_|board.request(BoardAction::Decide{id:id.clone(),revision,decision:decision.into()})>{label}</button>}
    };
    let status = stage(&r.state);
    let mut actions = Vec::new();
    match r.state.as_str() {
        "approval" => {
            actions.push(decide("approve", tr(TextKey::ApproveOperation)));
            actions.push(decide("deny", tr(TextKey::Deny)))
        }
        "review" => {
            if r.detail["clean"] == true {
                actions.push(decide("accept", tr(TextKey::AcceptJob)))
            }
            actions.push(decide("reject", tr(TextKey::ReturnJob)))
        }
        "suspended" => actions.push(decide("resume", tr(TextKey::ResumeFromCheckpoint))),
        _ => {}
    }
    if status.0 < 2 {
        actions.push(decide("cancel", tr(TextKey::CancelJob)));
    }
    let id = r.id.clone();
    let original = r.question.split_once('】').map_or(&*r.question, |p| p.1);
    let retry = original.split("\n\n").next().unwrap_or_default().to_owned();
    let mut summary = Vec::new();
    if let Some(tool) = r.detail["tool"].as_str() {
        let args = &r.detail["arguments"];
        let body = if tool == "write_file" {
            tr(FormatKey::WriteJobCopy {
                path: args["path"].as_str().unwrap_or_default(),
                text: args["text"].as_str().unwrap_or_default(),
            })
        } else {
            match tool {
                "clock" => tr(TextKey::RunDateCommand).to_owned(),
                "system" => tr(TextKey::RunUnameCommand).to_owned(),
                "sort_lines" => tr(TextKey::RunSortCommand).to_owned(),
                "count_lines" => tr(TextKey::RunLineCountCommand).to_owned(),
                _ => format!("{tool}　{args}"),
            }
        };
        summary.push(body);
    }
    for (key, title) in [
        ("answer", tr(TextKey::Reply)),
        ("artifact", "result.md"),
        ("reason", tr(TextKey::Reason)),
    ] {
        if let Some(value) = r.detail[key].as_str() {
            summary.push(format!("{title}\n{value}"));
        }
    }
    if let Some(after) = r.detail["after"].as_str() {
        summary.push(tr(FormatKey::WaitingForJob(
            &after.chars().take(8).collect::<String>(),
        )));
    }
    let label = format!(
        "{}　{}　#{}",
        status.1,
        match r.profile.as_str() {
            "system" => tr(TextKey::SystemQuery),
            "clock" => tr(TextKey::UtcTime),
            "count_lines" => tr(TextKey::CountNewlines),
            "sort_lines" => tr(TextKey::SortUnique),
            _ => tr(TextKey::FileCopy),
        },
        r.id.chars().take(8).collect::<String>()
    );
    let detail = serde_json::to_string_pretty(&r.detail).unwrap_or_default();
    let has_detail = detail != "{}";
    let title = r.question.lines().next().unwrap_or_default().to_owned();
    view! {
        <article class="desk-entry board-row" class:needs=move||status.0==0>
            <small>{label}{if r.channel.starts_with("remote/"){format!(" · {} #{}",tr(TextKey::RemoteSource),r.channel[7..].chars().take(8).collect::<String>())}else{String::new()}}</small><h3>{title}</h3>
            {summary.into_iter().map(|text|view!{<p class="board-output">{text}</p>}).collect_view()}
            <details><summary>{tr(TextKey::TaskRole)}</summary><p>{r.question}</p></details>
            <div class="desk-buttons">
                {actions}
                {(r.channel=="web"&&(status.0<2||r.state=="accepted")).then(||view!{<button on:click=move|_|board.create(false,String::new(),id.clone())>{tr(TextKey::AddFollowUpJob)}</button>})}
                {(status.0==2&&r.state!="accepted").then(||view!{<button on:click=move|_|board.create(false,retry.clone(),String::new())>{tr(TextKey::RetryWithEdits)}</button>})}
            </div>
            {has_detail.then(||view!{<details><summary>{tr(TextKey::RunHistory)}</summary><pre>{detail}</pre></details>})}
        </article>
    }
}

pub(super) fn editor(ui: Ui, panel: Panel) -> AnyView {
    let Panel::Card {
        plan: start_with_plan,
        question,
        after,
        rows,
        waiting,
        issue,
    } = panel
    else {
        unreachable!()
    };
    let board = Board {
        ui,
        rows,
        waiting,
        issue,
    };
    let current = ui.current();
    let owner = RwSignal::new(current.id.clone());
    let actors = ui.state.with_untracked(|s| {
        s.data
            .agents
            .iter()
            .filter(|a| a.model == current.model)
            .cloned()
            .collect::<Vec<_>>()
    });
    let profile = RwSignal::new("default".to_string());
    let parent = RwSignal::new(after);
    let text = RwSignal::new(question);
    let source = RwSignal::new(String::new());
    let plan_mode = RwSignal::new(start_with_plan);
    view!{
        {start_with_plan.then(||view!{
            <div class="task-mode">
                <button aria-pressed=move||plan_mode.get().to_string() on:click=move|_|plan_mode.set(true)>{tr(TextKey::ChatTask)}</button>
                <button aria-pressed=move||(!plan_mode.get()).to_string() on:click=move|_|plan_mode.set(false)>{tr(TextKey::BoardJob)}</button>
            </div>
            <div hidden=move||!plan_mode.get()>{plan(ui)}</div>
        })}
        <div hidden=move||plan_mode.get()>
        <form on:submit=move|e|{e.prevent_default();board.request(BoardAction::Create{agent:owner.get_untracked(),question:text.get_untracked(),source:source.get_untracked(),profile:profile.get_untracked(),after:parent.get_untracked()})}>
        <label>{tr(TextKey::Assignee)}<select on:change=move|e|owner.set(event_target_value(&e))>
        {actors.into_iter().map(|a|view!{<option selected=a.id==owner.get_untracked() value=a.id.clone()>{a.display_name()}</option>}).collect_view()}</select></label>
        <label>{tr(TextKey::Deliverables)}<textarea rows=3 required prop:value=text.get_untracked() on:input=move|e|text.set(event_target_value(&e))></textarea></label>
        <label>{tr(TextKey::OptionalSourceCopy)}<textarea rows=3 on:input=move|e|source.set(event_target_value(&e))></textarea></label>
        <label>{tr(TextKey::Prerequisite)}<select on:change=move|e|parent.set(event_target_value(&e))>
            <option value="">{tr(TextKey::QueueNow)}</option>
            {rows.get_untracked().into_iter().filter(|r|stage(&r.state).0<2||r.state=="accepted").map(|r|view!{
                <option selected=r.id==parent.get_untracked() value=r.id.clone()>{r.question.chars().take(48).collect::<String>()}</option>
            }).collect_view()}
        </select></label>
        <label>{tr(TextKey::ExecutionPermissions)}<select on:change=move|e|profile.set(event_target_value(&e))>
            <option value="default">{tr(TextKey::SourceCopyOnly)}</option>
            <option value="sort_lines">{tr(TextKey::AllowSort)}</option>
            <option value="count_lines">{tr(TextKey::AllowLineCount)}</option>
            <option value="system">{tr(TextKey::AllowSystemQuery)}</option>
            <option value="clock">{tr(TextKey::AllowUtcTime)}</option>
        </select></label>
        <small>{tr(TextKey::JobExecutionHint)}</small>
        <button class="primary save" disabled=move||waiting.get()>{tr(TextKey::SubmitJob)}</button>
        </form>
        </div>
    }.into_any()
}
