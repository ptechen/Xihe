use super::*;

trait ScheduleBindings {
    fn model_label(&self, id: &str) -> String;
    fn peer_label(&self, binding: &str) -> String;
}

impl ScheduleBindings for Library {
    fn model_label(&self, id: &str) -> String {
        self.models
            .iter()
            .find(|m| m.id == id)
            .map(|m| format!("{} · {} · #{:.8}", m.name, m.base, m.id))
            .unwrap_or_else(|| id.to_owned())
    }

    fn peer_label(&self, binding: &str) -> String {
        let Some((agent, model)) = binding.split_once(':') else {
            return binding.to_owned();
        };
        let name = self
            .agents
            .iter()
            .find(|a| a.id == agent)
            .map(Agent::display_name)
            .unwrap_or_else(|| agent.to_owned());
        format!("{name} · {}", self.model_label(model))
    }
}

fn confirm_recipient(ui: Ui, owner: &str, model: &str, name: &str) -> Option<String> {
    let Some(channel) = ui
        .state
        .with_untracked(|s| primary_channel(s, owner, model))
    else {
        ui.error
            .set(format!("{name} · {}", tr(TextKey::ConnectChannelFirst)));
        return None;
    };
    let prompt = format!(
        "{}\n{name}\n{}",
        tr(TextKey::ConfirmRecipient),
        channel_label(&channel)
    );
    window()
        .confirm_with_message(&prompt)
        .unwrap_or(false)
        .then_some(channel.id)
}

pub(super) fn schedules(ui: Ui) -> impl IntoView {
    let a = ui.current();
    let plans = ui.state.with(|s| {
        s.data
            .desks
            .iter()
            .filter(|d| d.agent == a.id)
            .flat_map(|d| {
                d.schedules.iter().cloned().map(|t| {
                    let name = s.data.model_label(&d.model);
                    let peers = t
                        .plan
                        .peers
                        .iter()
                        .enumerate()
                        .map(|(i, binding)| {
                            let role = if t.plan.review_last && i + 1 == t.plan.peers.len() {
                                TextKey::Reviewer
                            } else {
                                TextKey::Collaborator
                            };
                            format!("{} · {}", tr(role), s.data.peer_label(binding))
                        })
                        .collect::<Vec<_>>();
                    (d.model.clone(), name, peers, t)
                })
            })
            .collect::<Vec<_>>()
    });
    view! {
        <div class="desk-line"><div><h3>{icon("clock")}{tr(TextKey::TaskSchedules)}</h3>
            <p>{tr(TextKey::ScheduleScopeHint)}</p></div>
            </div>
        {plans.is_empty().then(||view!{<div class="desk-empty">{icon("bolt")}<h3>{tr(TextKey::NoSchedules)}</h3>
            <p>{tr(TextKey::CollaboratorHint)}</p></div>})}
        {plans.into_iter().map(|(model,name,peers,t)|{
            let owner=a.id.clone(); let remove_model=model.clone();
            let id=t.id.clone();
            let room=t.last_room.clone();
            let next=if t.enabled {tr(FormatKey::NextRunSuffix(&i18n::local_time(t.next)))}else if t.repeats() && !t.is_paused() {tr(TextKey::SchedulingStoppedSuffix).into()}else{String::new()};
            let catch_up=t.can_run_now();
            let confirm=!t.enabled && t.plan.deliver;
            let label=std::iter::once(&name).chain(&peers).map(String::as_str).collect::<Vec<_>>().join("\n");
            let manage=move|run_now|{
                let confirmed_destination=if confirm {
                    let Some(target)=confirm_recipient(ui,&owner,&model,&label) else {return};
                    Some(target)
                } else {None};
                ui.apply(Request::Desk{agent:owner.clone(),model:model.clone(),action:DeskAction::Manage{id:id.clone(),delete:false,run_now,confirmed_destination}})
            };
            let resume_now=manage.clone();
            let del=t.id;
            let repeat=if let Some(rule)=t.calendar{if rule.cron.is_empty(){format!("{} {:02}:{:02} {}",tr(if rule.weekdays{TextKey::CalendarWeekdays}else{TextKey::CalendarDaily}),rule.hour,rule.minute,rule.timezone)}else{format!("Cron · {} {}",rule.cron,rule.timezone)}}else if t.minutes>0{tr(FormatKey::EveryMinutes(t.minutes))}else{tr(TextKey::Once).into()};
            view!{<section class="desk-entry"><small>{format!("{} · {} · {}{}",name,repeat,i18n::message(&t.status),next)}</small>
                <p>{t.plan.text}</p>
                {t.watch.map(|w|view!{<small>{format!("{} · {} {}",tr(TextKey::WatchSource),w.source,w.contains)}</small>})}
                {t.plan.review_last.then(||view!{<small>{tr(TextKey::ReviewLast)}</small>})}
                {t.plan.output_schema.map(|schema|view!{<details class="consult-schema"><summary>{tr(TextKey::OutputSchema)}</summary><pre>{format!("{schema:#}")}</pre></details>})}
                <small>{tr(FormatKey::Collaborators { count: t.plan.peers.len(), delivery: if t.plan.deliver{tr(TextKey::DeliverResultsSuffix)}else{""} })}</small>
                {peers.into_iter().map(|peer|view!{<small>{peer}</small>}).collect_view()}
                <div class="desk-buttons">
                    {(!room.is_empty()).then(||view!{<button on:click=move|_|ui.open(room.clone(),ui.agent.get_untracked())>{tr(TextKey::ViewChat)}</button>})}
                    <button on:click=move|_|manage(false)>
                        {if t.enabled{tr(TextKey::PauseSchedule)}else if t.plan.deliver{tr(TextKey::ResumeWithDelivery)}else{tr(TextKey::ResumeSchedule)}}</button>
                    {catch_up.then(||view!{<button on:click=move|_|resume_now(true)>{tr(TextKey::RunOnResume)}</button>})}
                    <button on:click=move|_|ui.panel(Panel::Remove(del.clone(),remove_model.clone()))>{tr(TextKey::DeleteSchedule)}</button></div></section>}
        }).collect_view()}
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run {
    pub room: String,
    pub title: String,
    scheduled: bool,
    started: Option<u64>,
    status: RunStatus,
    peers: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunStatus {
    Retrying,
    Retryable,
    Failed,
    Completed,
    Running,
    Interrupted,
}

impl Run {
    pub(super) fn running(&self) -> bool {
        self.status == RunStatus::Running
    }
}

impl RunStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Retrying => tr(TextKey::Retrying),
            Self::Retryable => tr(TextKey::CollaborationRetryPending),
            Self::Failed => tr(TextKey::RunFailed),
            Self::Completed => tr(TextKey::Completed),
            Self::Running => tr(TextKey::InProgress),
            Self::Interrupted => tr(TextKey::Interrupted),
        }
    }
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
                    Some(_) if retryable && self.busy.contains(&room.id) => RunStatus::Retrying,
                    Some(_) if retryable => RunStatus::Retryable,
                    Some(t) if !t.error.is_empty() => RunStatus::Failed,
                    Some(_) => RunStatus::Completed,
                    None if self.busy.contains(&room.id) => RunStatus::Running,
                    None => RunStatus::Interrupted,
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

pub(super) fn session(ui: Ui, run: Run) -> impl IntoView {
    let origin = if run.scheduled {
        tr(TextKey::ScheduledTask)
    } else {
        tr(TextKey::ManualTask)
    };
    let date = run
        .started
        .map(|s| format!(" · {}", i18n::local_time(s)))
        .unwrap_or_default();
    let peers = if run.peers == 0 {
        String::new()
    } else {
        tr(FormatKey::CollaboratorCountSuffix(run.peers))
    };
    view! {
        <button class="run-line" on:click=move|_|ui.open(run.room.clone(),ui.agent.get_untracked())>
            <span><b class="cut">{run.title}</b><small>{format!("{origin}{peers}{date}")}</small></span>
            <span>{run.status.label()}{icon("right")}</span>
        </button>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule_uses_the_saved_peer_connection_after_a_switch() {
        let data = Library {
            agents: vec![Agent {
                id: "peer".into(),
                name: "核对员".into(),
                model: "new".into(),
                ..Default::default()
            }],
            models: ["new", "old"]
                .map(|id| Model {
                    id: id.into(),
                    name: "demo".into(),
                    base: format!("https://{id}.example/v1"),
                    ..Default::default()
                })
                .to_vec(),
            ..Default::default()
        };
        assert_eq!(
            data.peer_label("peer:old"),
            "核对员 · demo · https://old.example/v1 · #old"
        );
    }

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
            watch: None,
            id: "schedule".into(),
            plan: Plan::default(),
            destination: String::new(),
            calendar: None,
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
        assert_eq!(runs[0].status, RunStatus::Running);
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
        assert_eq!(snapshot.runs(&a)[0].status, RunStatus::Completed);
    }
}
