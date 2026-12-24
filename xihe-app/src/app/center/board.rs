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
                    self.issue.set(String::new());
                    if self.rows.get_untracked() != board.tasks {
                        self.rows.set(board.tasks)
                    }
                    if creating {
                        self.ui.edit(Edit::Closed)
                    }
                }
                Err(e) => {
                    if updating {
                        self.ui.error.set(e)
                    } else {
                        self.issue.set(e)
                    }
                }
            }
        });
    }
    fn new_task(self, question: String, after: String) {
        self.ui.panel(Panel::Card {
            question,
            after,
            rows: self.rows,
            waiting: self.waiting,
            issue: self.issue,
        });
    }
}

pub(super) fn background(ui: Ui) -> impl IntoView {
    let background = ui.state.with(|s| s.data.background);
    view! {
        <div class="desk-line"><div><h3>{icon("clock")}"后台运行"</h3>
        <p>{if background{"退出桌面后继续调度。凭据和渠道保留在服务内存，直至关闭后台并退出。"}else{"退出后停止服务。开启后，计划任务和看板可在本机登录期间继续执行。"}}</p></div>
        <button class:on=background on:click=move|_|ui.apply(Request::Background{enabled:!background})>{if background{"关闭后台"}else{"开启后台"}}</button></div>
    }
}

pub(super) fn show(ui: Ui) -> impl IntoView {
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
        {background(ui)}
        <div class="desk-line"><div><h3>"任务看板"</h3><p>"同一模型的智能体共用看板。可并行执行，写入与运行命令前需批准。"</p>
        <small>{move||board.issue.get()}</small></div>
        <button class="on" on:click=move|_|board.new_task(String::new(),String::new())>{icon("plus")}"新建作业"</button></div>
        {move||{
            let rows=board.rows.get();
            if rows.is_empty(){return view!{<div class="desk-empty">{icon("layers")}<h3>"还没有作业"</h3><p>"粘贴资料，选择执行者。可以在验收后把结果交给下一位智能体。"</p></div>}.into_any()}
            ["待你处理","排队与执行","已结束"].into_iter().enumerate().map(|(i,title)|{
                let group=rows.iter().filter(|r|stage(&r.state).0==i).cloned().collect::<Vec<_>>();
                (!group.is_empty()).then(||view!{
                    <section class="board-group"><h4>{format!("{title}　{}",group.len())}</h4>
                    {group.into_iter().map(|r|row(board,r)).collect_view()}</section>
                })
            }).collect_view().into_any()
        }}
    }
}
fn stage(state: &str) -> (usize, &'static str) {
    match state {
        "approval" => (0, "待批准"),
        "review" => (0, "待验收"),
        "suspended" => (0, "待恢复"),
        "waiting" => (1, "等待前置任务"),
        "running" => (1, "执行中"),
        "accepted" => (2, "已验收"),
        "rejected" => (2, "已退回"),
        "blocked" => (2, "前置任务受阻"),
        "cancelled" => (2, "已取消"),
        _ => (2, "已中断"),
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
            actions.push(decide("approve", "批准本次操作"));
            actions.push(decide("deny", "拒绝"))
        }
        "review" => {
            if r.detail["clean"] == true {
                actions.push(decide("accept", "通过验收"))
            }
            actions.push(decide("reject", "退回"))
        }
        "suspended" => actions.push(decide("resume", "从检查点继续")),
        _ => {}
    }
    if status.0 < 2 {
        actions.push(decide("cancel", "取消作业"));
    }
    let id = r.id.clone();
    let original = r.question.split_once('】').map_or(&*r.question, |p| p.1);
    let retry = original.split("\n\n").next().unwrap_or_default().to_owned();
    let mut summary = Vec::new();
    if let Some(tool) = r.detail["tool"].as_str() {
        let args = &r.detail["arguments"];
        let body = if tool == "write_file" {
            format!(
                "写入任务副本 {}\n{}",
                args["path"].as_str().unwrap_or_default(),
                args["text"].as_str().unwrap_or_default()
            )
        } else {
            match tool {
                "clock" => "运行 /bin/date -u".to_owned(),
                "system" => "运行 /usr/bin/uname -sm".to_owned(),
                "sort_lines" => "将资料副本交给 /usr/bin/sort -u 排序去重".to_owned(),
                "count_lines" => "将资料副本交给 /usr/bin/wc -l 统计换行".to_owned(),
                _ => format!("{tool}　{args}"),
            }
        };
        summary.push(body);
    }
    for (key, title) in [
        ("answer", "答复"),
        ("artifact", "result.md"),
        ("reason", "原因"),
    ] {
        if let Some(value) = r.detail[key].as_str() {
            summary.push(format!("{title}\n{value}"));
        }
    }
    if let Some(after) = r.detail["after"].as_str() {
        summary.push(format!(
            "等待 #{}",
            after.chars().take(8).collect::<String>()
        ));
    }
    let label = format!(
        "{}　{}　#{}",
        status.1,
        match r.profile.as_str() {
            "system" => "系统查询",
            "clock" => "UTC 时间",
            "count_lines" => "统计换行",
            "sort_lines" => "排序去重",
            _ => "文件副本",
        },
        r.id.chars().take(8).collect::<String>()
    );
    let detail = serde_json::to_string_pretty(&r.detail).unwrap_or_default();
    let has_detail = detail != "{}";
    let title = r.question.lines().next().unwrap_or_default().to_owned();
    view! {
        <article class="desk-entry board-row" class:needs=move||status.0==0>
            <small>{label}</small><h3>{title}</h3>
            {summary.into_iter().map(|text|view!{<p class="board-output">{text}</p>}).collect_view()}
            <details><summary>"任务与角色指令"</summary><p>{r.question}</p></details>
            <div class="desk-buttons">
                {actions}
                {(status.0<2||r.state=="accepted").then(||view!{<button on:click=move|_|board.new_task(String::new(),id.clone())>"添加后续作业"</button>})}
                {(status.0==2&&r.state!="accepted").then(||view!{<button on:click=move|_|board.new_task(retry.clone(),String::new())>"重新填写并重试"</button>})}
            </div>
            {has_detail.then(||view!{<details><summary>"执行记录"</summary><pre>{detail}</pre></details>})}
        </article>
    }
}

pub(super) fn editor(ui: Ui, panel: Panel) -> AnyView {
    let Panel::Card {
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
    view!{
        <form on:submit=move|e|{e.prevent_default();board.request(BoardAction::Create{agent:owner.get_untracked(),question:text.get_untracked(),source:source.get_untracked(),profile:profile.get_untracked(),after:parent.get_untracked()})}>
        <label>"执行者"<select on:change=move|e|owner.set(event_target_value(&e))>
        {actors.into_iter().map(|a|view!{<option selected=a.id==owner.get_untracked() value=a.id.clone()>{a.name}</option>}).collect_view()}</select></label>
        <label>"交付要求"<textarea rows=3 required prop:value=text.get_untracked() on:input=move|e|text.set(event_target_value(&e))></textarea></label>
        <label>"资料副本（可选）"<textarea rows=3 on:input=move|e|source.set(event_target_value(&e))></textarea></label>
        <label>"前置任务"<select on:change=move|e|parent.set(event_target_value(&e))>
            <option value="">"立即排队"</option>
            {rows.get_untracked().into_iter().filter(|r|stage(&r.state).0<2||r.state=="accepted").map(|r|view!{
                <option selected=r.id==parent.get_untracked() value=r.id.clone()>{r.question.chars().take(48).collect::<String>()}</option>
            }).collect_view()}
        </select></label>
        <label>"执行权限"<select on:change=move|e|profile.set(event_target_value(&e))>
            <option value="default">"只处理资料副本"</option>
            <option value="sort_lines">"附加排序去重（sort -u）"</option>
            <option value="count_lines">"附加统计换行（wc -l）"</option>
            <option value="system">"附加系统查询（uname -sm）"</option>
            <option value="clock">"附加 UTC 时间（date -u）"</option>
        </select></label>
        <small>"可读 source.txt，写入 result.md。前置任务通过验收后，其产物或答复会附加到资料中。重试会新建作业，请先核对已有操作。"</small>
        <button class="primary save" disabled=move||waiting.get()>"提交作业"</button>
        </form>
    }.into_any()
}
