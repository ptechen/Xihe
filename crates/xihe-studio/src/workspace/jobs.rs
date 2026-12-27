use super::*;
use crate::runtime::Advisor;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) enum Origin {
    Chat(PermissionMode),
    Vision(String, PermissionMode),
    Manual(String),
    Retry(String, usize),
    Scheduled(String, String),
    Incoming(String, String, String),
}

pub(super) trait LegacyBindings {
    fn migrate_pinned_bindings(&self) -> Result<bool>;
}

impl LegacyBindings for Workspace {
    fn migrate_pinned_bindings(&self) -> Result<bool> {
        let mut s = self.lock()?;
        let saved = &mut s.saved;
        if saved.pinned_schedules {
            return Ok(false);
        }
        // Only preserve work that could run under the old model selection rules.
        let agents = &saved.data.agents;
        let bound = |id: &str, model: &str| {
            !model.is_empty() && agents.iter().any(|a| a.id == id && a.model == model)
        };
        for desk in &mut saved.data.desks {
            let owner_bound = bound(&desk.agent, &desk.model);
            for task in desk.schedules.iter_mut().filter(|t| t.enabled) {
                if !owner_bound
                    || !task.plan.peers.iter().all(|peer| {
                        peer.split_once(':')
                            .is_some_and(|(id, model)| bound(id, model))
                    })
                {
                    task.enabled = false;
                    task.status = "已暂停 · 请确认原模型".into();
                }
            }
        }
        let devices = self
            .mail()?
            .pinned_bindings([], |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<String>(2)?,
                ))
            })?
            .collect::<xihe_sqlite::Result<Vec<_>>>()?;
        // Run before the device network starts. Revocation is idempotent if saving
        // the migration marker fails and the studio is opened again.
        for (route, agent, model) in devices {
            if !bound(&agent, &model) {
                self.revoke_route(&route)?;
            }
        }
        saved.pinned_schedules = true;
        Ok(true)
    }
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(super) trait CalendarTime {
    fn after_in(&self, time: u64, zone: &impl chrono::TimeZone) -> Option<u64>;
    fn after(&self, time: u64) -> Result<u64>;
}

impl CalendarTime for Calendar {
    fn after_in(&self, time: u64, zone: &impl chrono::TimeZone) -> Option<u64> {
        use chrono::{Datelike, Days};
        let day = zone
            .timestamp_opt(time.try_into().ok()?, 0)
            .single()?
            .date_naive();
        for offset in 0..8 {
            let date = day.checked_add_days(Days::new(offset))?;
            if self.weekdays && date.weekday().number_from_monday() > 5 {
                continue;
            }
            let local = date.and_hms_opt(self.hour.into(), self.minute.into(), 0)?;
            // Skip missing wall times and run once on the first occurrence of a repeated hour.
            if let Some(next) = zone.from_local_datetime(&local).earliest()
                && next.timestamp() > time as i64
            {
                return Some(next.timestamp() as u64);
            }
        }
        None
    }

    fn after(&self, time: u64) -> Result<u64> {
        let zone = if self.timezone.trim().is_empty() {
            None
        } else {
            Some(
                self.timezone
                    .trim()
                    .parse::<chrono_tz::Tz>()
                    .map_err(|_| "时区无效，请使用 Asia/Shanghai 等 IANA 名称")?,
            )
        };
        if !self.cron.is_empty() {
            if self.cron.len() > 128 || self.cron.split_whitespace().count() != 5 {
                return Err("请填写五段 Cron 表达式".into());
            }
            let schedule = format!("0 {}", self.cron.trim())
                .parse::<cron::Schedule>()
                .map_err(|_| "Cron 表达式无效")?;
            let utc = chrono::DateTime::from_timestamp(time.try_into().map_err(|_| "时间超限")?, 0)
                .ok_or("时间超限")?;
            return match zone {
                Some(tz) => schedule
                    .after(&utc.with_timezone(&tz))
                    .next()
                    .map(|d| d.timestamp() as u64),
                None => schedule
                    .after(&utc.with_timezone(&chrono::Local))
                    .next()
                    .map(|d| d.timestamp() as u64),
            }
            .filter(|v| *v > time)
            .ok_or_else(|| "未找到下一次运行时间".into());
        }
        match zone {
            Some(tz) => self.after_in(time, &tz),
            None => self.after_in(time, &chrono::Local),
        }
        .ok_or_else(|| "计划时间无效".into())
    }
}

#[test]
fn calendar_uses_wall_time_and_skips_weekends() {
    use chrono::{TimeZone, Utc};
    let at = |d, h, m| {
        Utc.with_ymd_and_hms(2025, 1, d, h, m, 0)
            .unwrap()
            .timestamp() as u64
    };
    let mut rule = Calendar {
        hour: 9,
        minute: 30,
        weekdays: true,
        timezone: String::new(),
        cron: String::new(),
    };
    assert_eq!(rule.after_in(at(3, 9, 29), &Utc), Some(at(3, 9, 30)));
    assert_eq!(rule.after_in(at(3, 9, 30), &Utc), Some(at(6, 9, 30)));
    rule.weekdays = false;
    assert_eq!(rule.after_in(at(3, 10, 0), &Utc), Some(at(4, 9, 30)));
    rule.cron = "30 9 * * MON".into();
    rule.timezone = "Asia/Shanghai".into();
    assert_eq!(rule.after(at(3, 9, 30)).unwrap(), at(6, 1, 30));
    assert_eq!(rule.after(at(6, 1, 30)).unwrap(), at(13, 1, 30));
    rule.timezone = "Bad".into();
    assert!(rule.after(0).is_err());
    rule.minute = 60;
    assert_eq!(rule.after_in(at(3, 10, 0), &Utc), None);
}

pub(super) trait ClaimSchedule {
    fn claim(&mut self, room: &str, time: u64) -> Result<()>;
}

impl ClaimSchedule for Schedule {
    fn claim(&mut self, room: &str, time: u64) -> Result<()> {
        self.next = match &self.calendar {
            Some(rule) => rule.after(time)?,
            None => time + 60 * u64::from(self.minutes),
        };
        self.enabled = self.repeats();
        if let Some(w) = &mut self.watch {
            w.ready = false;
        }
        self.last_room = room.into();
        self.status = "执行中".into();
        Ok(())
    }
}

impl State {
    // A plan or channel owns a fixed model binding, independent of the chat picker.
    pub(super) fn pinned(&self, id: &str, model: &str) -> Result<Agent> {
        self.model(model)?;
        let mut agent = self
            .saved
            .data
            .agents
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or("找不到智能体")?;
        agent.model = model.to_owned();
        Ok(agent)
    }
    pub(super) fn bound(&self, id: &str, model: &str) -> Result<&Agent> {
        self.saved
            .data
            .agents
            .iter()
            .find(|a| a.id == id && a.model == model && !model.is_empty())
            .ok_or_else(|| "请先选择模型，智能体或模型可能已切换".into())
    }
    pub(super) fn advisor(&self, id: &str, model: &str) -> Result<Advisor> {
        self.bound(id, model)?;
        self.pinned_advisor(id, model)
    }
    fn pinned_advisor(&self, id: &str, model: &str) -> Result<Advisor> {
        let agent = self.pinned(id, model)?;
        let model = self.model(model)?.clone();
        let key = self.keys.get(&model.id).cloned();
        if model.needs_key && key.is_none() {
            return Err("请先补充协作模型凭据".into());
        }
        Ok(Advisor {
            system: String::new(),
            agent,
            model,
            key,
            execution: None,
        })
    }
    pub(super) fn peers(&self, a: &Agent, plan: &Plan, origin: &Origin) -> Result<Vec<Advisor>> {
        match origin {
            Origin::Chat(_) | Origin::Vision(..) => return Ok(vec![]),
            Origin::Manual(model) | Origin::Retry(model, _) => {
                self.bound(&a.id, model)?;
            }
            Origin::Scheduled(model, _) | Origin::Incoming(model, ..) => {
                if a.model != *model {
                    return Err("计划或渠道的模型已变更".into());
                }
            }
        }
        if plan.peers.len() > 4 || plan.text.trim().is_empty() || plan.text.len() > 16000 {
            return Err("任务限 16 KB，最多 4 位协作者".into());
        }
        if a.scene == Scene::Isolated && !plan.peers.is_empty() {
            return Err("独立问答不允许协作，请切换场景".into());
        }
        if plan.review_last && (plan.peers.len() < 2 || plan.execute_peers) {
            return Err("顺序复核需要至少两位协作者且不能使用子任务工具".into());
        }
        let mut peers = vec![];
        for (i, key) in plan.peers.iter().enumerate() {
            let (id, model) = key.split_once(':').ok_or("协作者无效")?;
            if id == a.id || plan.peers[..i].contains(key) {
                return Err("协作者不能重复或包含自己".into());
            }
            let mut peer = if matches!(origin, Origin::Scheduled(..)) {
                self.pinned_advisor(id, model)?
            } else {
                self.advisor(id, model)?
            };
            if peer.agent.scene == Scene::Isolated {
                return Err("协作者处于独立问答场景".into());
            }
            if plan.execute_peers {
                if a.scene != Scene::Standard || peer.agent.scene != Scene::Standard {
                    return Err("只有标准协作场景可以启用协作者工具".into());
                }
                if !matches!(origin, Origin::Manual(_)) {
                    return Err("子任务工具授权仅限手动执行".into());
                }
                let mut connections = self
                    .saved
                    .data
                    .desk(id, model)
                    .map(|d| d.connections.clone())
                    .unwrap_or_default();
                connections.desktop = false;
                connections.nodes.clear();
                let packages = self.packages(&peer.agent);
                peer.execution = Some(crate::runtime::PeerTools {
                    connections,
                    packages,
                    files: None,
                });
            }
            peers.push(peer);
        }
        Ok(peers)
    }
}

impl Workspace {
    pub(super) fn retry_team(self: &Arc<Self>, room: String, index: usize) -> Result<Value> {
        let (agent, model, plan) = {
            let mut s = self.lock()?;
            self.hydrate(&mut s, &room)?;
            let r = s
                .saved
                .data
                .rooms
                .iter()
                .find(|r| r.id == room)
                .ok_or("会话已移除")?;
            let turn = r
                .turns
                .get(index)
                .filter(|t| t.retry_team && !t.error.is_empty())
                .ok_or("本轮没有可重试的分支")?;
            let plan = Plan {
                review_last: turn.review_last,
                text: turn.question.clone(),
                peers: turn.consulted.iter().map(|c| c.peer.clone()).collect(),
                ..Default::default()
            };
            (r.agent.clone(), turn.model.clone(), plan)
        };
        self.start(agent, room, plan, Origin::Retry(model, index))
    }

    // Configuration drafts contain only newly created rooms. Move the
    // existing transcripts across the swap without cloning their bodies.
    pub(super) fn commit_configuration(&self, s: &mut State, data: Library) -> Result<()> {
        let mut old = std::mem::replace(&mut s.saved.data, data);
        let added = s.saved.data.rooms.len();
        if added == 0 {
            std::mem::swap(&mut s.saved.data.rooms, &mut old.rooms);
        } else {
            s.saved.data.rooms.append(&mut old.rooms);
        }
        if let Err(e) = self.store_changes(&old, &s.saved) {
            old.rooms = s.saved.data.rooms.split_off(added);
            s.saved.data = old;
            return Err(e);
        }
        self.forget_removed_credentials(&old, &s.saved.data);
        Ok(())
    }

    pub(super) async fn configure(
        &self,
        agent: &str,
        model: &str,
        mut action: DeskAction,
    ) -> Result<()> {
        let manage = matches!(action, DeskAction::Manage { .. });
        if !manage {
            self.lock()?.bound(agent, model)?;
        }
        if let DeskAction::Connect { connections } = &mut action {
            file_tools::validate_grants(&self.root, &mut connections.file_roots)?;
            if connections.steps.len() > 8192
                || connections.entry.len() > 4096
                || json!(connections).to_string().len() > 512000
            {
                return Err("工具配置过大".into());
            }
            if !connections.search.is_empty() {
                self.market.research_entry("search", connections)?;
            }
            connections.validate_mcp()?;
            Toolbox::default().connect_other(&self.market, connections, true)?;
        }
        let mut s = self.skill_state()?;
        let pinned;
        let a = if manage {
            pinned = s.pinned(agent, model)?;
            &pinned
        } else {
            s.bound(agent, model)?
        };
        if let DeskAction::Schedule { plan, .. } = &action {
            if plan.execute_peers {
                return Err("计划任务不能继承一次性子任务授权".into());
            }
            let origin = Origin::Manual(model.into());
            s.peers(a, plan, &origin)?;
        }
        let mut data = s.saved.data.configuration();
        let desk = data.desk_mut(agent, model);
        let update = match &action {
            DeskAction::Schedule { plan, .. } if plan.deliver => Some((None, None)),
            DeskAction::Manage {
                id,
                delete: false,
                confirmed_destination,
                ..
            } => Some((Some(id.clone()), confirmed_destination.clone())),
            _ => None,
        };
        let needs_check = matches!(
            &action,
            DeskAction::Write { skill: true, .. }
                | DeskAction::Update {
                    action: Change::Publish | Change::Rollback,
                    ..
                }
        ) || matches!(&action,DeskAction::Update{id,action:Change::Toggle} if desk.entries.iter().any(|e|e.id==*id && e.skill && !e.active));
        desk.apply(action)?;
        if let Some((id, confirmed)) = update
            && let Some(t) = desk
                .schedules
                .iter_mut()
                .rev()
                .find(|t| id.as_ref().is_none_or(|id| t.id == *id))
            && t.enabled
            && t.plan.deliver
        {
            let target = s.destination(a, &Origin::Manual(model.into()))?.id;
            if id.is_some() && confirmed.as_deref() != Some(target.as_str()) {
                return Err("渠道已变化，请核对接收方再恢复计划".into());
            }
            t.destination = target;
        }
        if needs_check {
            data.check_conflicts(agent)?
        }
        self.commit_configuration(&mut s, data)
    }

    /// Start background work once after opening the studio in a Tokio runtime.
    pub fn background(self: &Arc<Self>) {
        self.restore_credentials();
        self.resume_devices();
        self.start_mail();
        self.start_watches();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(10));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let Some(host) = weak.upgrade() else { break };
                if let Err(e) = host.tick() {
                    eprintln!("计划检查失败 {e}");
                }
            }
        });
    }

    pub(super) fn tick(self: &Arc<Self>) -> Result<()> {
        if let Err(e) = self.advance_boards() {
            eprintln!("无法调度任务看板，{e}");
        }
        let jobs = {
            let s = self.lock()?;
            s.saved
                .data
                .desks
                .iter()
                .flat_map(|d| {
                    d.schedules
                        .iter()
                        .filter(|t| t.due(now()) && !s.running.contains_key(&t.last_room))
                        .map(move |t| (d.agent.clone(), d.model.clone(), t.clone()))
                })
                .take(4usize.saturating_sub(s.running.len()))
                .collect::<Vec<_>>()
        };
        for (agent, model, task) in jobs {
            if let Err(e) = self.start(
                agent.clone(),
                String::new(),
                task.plan,
                Origin::Scheduled(model.clone(), task.id.clone()),
            ) {
                let mut s = self.lock()?;
                let mut data = s.saved.data.configuration();
                if let Some(item) = data
                    .desks
                    .iter_mut()
                    .find(|d| d.agent == agent && d.model == model)
                    .and_then(|d| {
                        d.schedules
                            .iter_mut()
                            .find(|t| t.id == task.id && t.next == task.next && t.enabled)
                    })
                {
                    item.enabled = false;
                    item.status = format!("已暂停 · {e}");
                    self.commit_configuration(&mut s, data)?;
                }
            }
        }
        Ok(())
    }
}
