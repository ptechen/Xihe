use super::*;
use crate::runtime::{Advisor, OutputSchema, PeerTools};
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
            output_schema: None,
            inputs: vec![],
        })
    }
    pub(super) fn peer_tools(&self, agent: &Agent) -> PeerTools {
        let mut connections = self
            .saved
            .data
            .desk(&agent.id, &agent.model)
            .map(|d| d.connections.clone())
            .unwrap_or_default();
        connections.desktop = false;
        connections.nodes.clear();
        PeerTools {
            connections,
            packages: self
                .packages(agent)
                .into_iter()
                .filter(|(addon, _)| addon.info.plugin)
                .collect(),
            files: None,
        }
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
        if plan.text.trim().is_empty() || plan.text.len() > 16000 {
            return Err("任务内容不能为空且不得超过 16 KB".into());
        }
        crate::runtime::check_branch_count(plan.peers.len())?;
        if a.scene == Scene::Isolated && !plan.peers.is_empty() {
            return Err("独立问答不允许协作，请切换场景".into());
        }
        if plan.review_last && (plan.peers.len() < 2 || plan.execute_peers) {
            return Err("顺序复核需要至少两位协作者且不能使用子任务工具".into());
        }
        if plan.peers.is_empty() && plan.output_schema.is_some() {
            return Err("设置结果 Schema 需要选择协作者".into());
        }
        let schema = plan
            .output_schema
            .as_ref()
            .map(OutputSchema::compile)
            .transpose()?;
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
            if !plan.review_last || i + 1 < plan.peers.len() {
                peer.output_schema.clone_from(&schema);
            }
            if plan.execute_peers {
                if a.scene != Scene::Standard || peer.agent.scene != Scene::Standard {
                    return Err("只有标准协作场景可以启用协作者工具".into());
                }
                if !matches!(origin, Origin::Manual(_)) {
                    return Err("子任务工具授权仅限手动执行".into());
                }
                peer.execution = Some(self.peer_tools(&peer.agent));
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
                output_schema: turn.consulted.first().and_then(|c| c.output_schema.clone()),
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
            if plan.review_last || plan.output_schema.is_some() {
                let desk = s.saved.data.desk(agent, model).cloned().unwrap_or_default();
                s.saved.check_command(a, &desk, &s.packages(a), plan)?;
            }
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
