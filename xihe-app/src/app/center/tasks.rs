use super::*;

pub(super) fn schedules(ui: Ui, d: Desk) -> impl IntoView {
    view! {
        <div class="desk-line"><div><h3>{icon("clock")}"任务计划"</h3>
            <p>"仅显示当前智能体和模型的计划。可在任务看板开启后台运行，错过的任务只补一次。"</p></div>
            </div>
        {d.schedules.is_empty().then(||view!{<div class="desk-empty">{icon("bolt")}<h3>"暂无计划"</h3>
            <p>"选择协作者后，当前智能体会分配子任务并汇总各自的意见。"</p></div>})}
        {d.schedules.into_iter().map(|t|{
            let id=t.id.clone();
            let del=t.id;
            let room=t.last_room.clone();
            let next=if t.enabled {format!(" · 下次执行 {}",time(t.next))}else if t.minutes>0 && !t.status.starts_with("已暂停") {" · 已停止调度".into()}else{String::new()};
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

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run {
    pub room: String,
    pub title: String,
    scheduled: bool,
    started: Option<u64>,
    pub status: &'static str,
    peers: usize,
}

pub(super) trait TaskHistory {
    fn runs(&self, agent: &Agent) -> Vec<Run>;
}

impl TaskHistory for Snapshot {
    fn runs(&self, agent: &Agent) -> Vec<Run> {
        let desk = self.data.desk(&agent.id, &agent.model);
        self.data
            .rooms
            .iter()
            .filter(|room| room.agent == agent.id)
            .filter_map(|room| {
                let (scheduled, started) = match &room.task {
                    Some(run) if run.model == agent.model => (run.scheduled, Some(run.started)),
                    Some(_) => return None,
                    // Old libraries only identify the most recent run of each saved plan.
                    None if desk
                        .is_some_and(|d| d.schedules.iter().any(|p| p.last_room == room.id)) =>
                    {
                        (true, None)
                    }
                    None => return None,
                };
                let attempt = room
                    .turns
                    .iter()
                    .enumerate()
                    .take_while(|(i, t)| *i == 0 || t.resumed_from == i.checked_sub(1))
                    .last();
                let retryable =
                    attempt.is_some_and(|(i, t)| t.retry_team && room.turns.len() == i + 1);
                let attempt = attempt.map(|(_, turn)| turn);
                let status = match attempt {
                    Some(_) if retryable && self.busy.contains(&room.id) => "重试中",
                    Some(_) if retryable => "协作待重试",
                    Some(t) if !t.error.is_empty() => "执行失败",
                    Some(_) => "已完成",
                    None if self.busy.contains(&room.id) => "执行中",
                    None => "已中断",
                };
                Some(Run {
                    room: room.id.clone(),
                    title: room.title.clone(),
                    scheduled,
                    started,
                    status,
                    peers: attempt.map_or(0, |t| t.consulted.len()),
                })
            })
            .collect()
    }
}

pub(super) fn time(seconds: u64) -> String {
    String::from(
        js_sys::Date::new(&JsValue::from_f64(seconds as f64 * 1000.))
            .to_locale_string("zh-CN", &JsValue::UNDEFINED),
    )
}

pub(super) fn session(ui: Ui, run: Run) -> impl IntoView {
    let origin = if run.scheduled {
        "计划任务"
    } else {
        "手动任务"
    };
    let date = run
        .started
        .map(|s| format!(" · {}", time(s)))
        .unwrap_or_default();
    let peers = if run.peers == 0 {
        String::new()
    } else {
        format!(" · {} 位协作者", run.peers)
    };
    view! {
        <button class="run-line" on:click=move|_|ui.open(run.room.clone(),ui.agent.get_untracked())>
            <span><b class="cut">{run.title}</b><small>{format!("{origin}{peers}{date}")}</small></span>
            <span>{run.status}{icon("right")}</span>
        </button>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_sessions_require_a_matching_plan() {
        let agent = Agent {
            id: "main".into(),
            model: "m".into(),
            ..Default::default()
        };
        let mut snapshot = Snapshot::default();
        snapshot.data.rooms.push(Room {
            id: "last".into(),
            agent: agent.id.clone(),
            ..Default::default()
        });
        let plan = Schedule {
            id: "schedule".into(),
            plan: Plan::default(),
            destination: String::new(),
            minutes: 0,
            next: 0,
            enabled: false,
            last_room: "last".into(),
            status: String::new(),
        };
        snapshot.data.desks.push(Desk {
            agent: agent.id.clone(),
            model: agent.model.clone(),
            schedules: vec![plan],
            ..Default::default()
        });
        let sessions = snapshot.runs(&agent);
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].scheduled);
        assert!(sessions[0].started.is_none());
        snapshot.data.desks.clear();
        assert!(snapshot.runs(&agent).is_empty());
    }

    #[test]
    fn only_task_rooms_for_the_selected_agent_and_model_are_included() {
        let a = Agent {
            id: "a".into(),
            model: "m".into(),
            ..Default::default()
        };
        let mut snapshot = Snapshot::default();
        let old: Room =
            serde_json::from_str(r#"{"id":"chat","agent":"a","title":"hello","turns":[]}"#)
                .unwrap();
        let task = Room {
            id: "task".into(),
            task: Some(TaskRun {
                model: a.model.clone(),
                scheduled: false,
                started: 1,
            }),
            ..old.clone()
        };
        snapshot.data.rooms = vec![
            old,
            task.clone(),
            Room {
                agent: "b".into(),
                ..task
            },
        ];
        snapshot.busy.push("task".into());
        let runs = snapshot.runs(&a);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "执行中");
        assert!(
            snapshot
                .runs(&Agent {
                    model: "other".into(),
                    ..a.clone()
                })
                .is_empty()
        );
        snapshot.data.rooms[1].turns = vec![
            Turn::default(),
            Turn {
                error: "later chat".into(),
                ..Default::default()
            },
        ];
        assert_eq!(snapshot.runs(&a)[0].status, "已完成");
    }
}
