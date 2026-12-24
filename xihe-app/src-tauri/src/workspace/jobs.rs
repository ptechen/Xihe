use super::*;
use crate::runtime::Advisor;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) enum Origin {
    Chat,
    Manual(String),
    Scheduled(String, String),
    Incoming(String, String),
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Schedule {
    pub(super) fn claim(&mut self, room: &str, time: u64) {
        self.enabled = self.minutes != 0;
        self.next = time + 60 * u64::from(self.minutes);
        self.last_room = room.into();
        self.status = "执行中".into();
    }
}

impl State {
    pub(super) fn bound(&self, id: &str, model: &str) -> Result<&Agent> {
        self.saved
            .data
            .agents
            .iter()
            .find(|a| a.id == id && a.model == model && !model.is_empty())
            .ok_or_else(|| "请先选择模型，智能体或模型可能已切换".into())
    }
    pub(super) fn advisor(&self, id: &str, model: &str) -> Result<Advisor> {
        let agent = self.bound(id, model)?.clone();
        let model = self.model(model)?.clone();
        let key = self.keys.get(&model.id).cloned();
        if model.needs_key && key.is_none() {
            return Err("请先补充协作模型凭据".into());
        }
        Ok(Advisor {
            agent,
            model,
            key,
            execution: None,
        })
    }
    pub(super) fn peers(&self, a: &Agent, plan: &Plan, origin: &Origin) -> Result<Vec<Advisor>> {
        match origin {
            Origin::Chat => return Ok(vec![]),
            Origin::Manual(model) | Origin::Scheduled(model, _) | Origin::Incoming(model, _) => {
                self.bound(&a.id, model)?;
            }
        }
        if plan.peers.len() > 4 || plan.text.trim().is_empty() || plan.text.len() > 16000 {
            return Err("任务限 16 KB，最多 4 位协作者".into());
        }
        let mut peers = vec![];
        for (i, key) in plan.peers.iter().enumerate() {
            let (id, model) = key.split_once(':').ok_or("协作者无效")?;
            if id == a.id || plan.peers[..i].contains(key) {
                return Err("协作者不能重复或包含自己".into());
            }
            let mut peer = self.advisor(id, model)?;
            if plan.execute_peers {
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
                let packages = self
                    .saved
                    .data
                    .addons
                    .iter()
                    .filter(|p| peer.agent.addons.contains(&p.id))
                    .map(|p| {
                        (
                            p.clone(),
                            self.config.get(&p.id).cloned().unwrap_or(json!({})),
                        )
                    })
                    .collect();
                peer.execution = Some((connections, packages));
            }
            peers.push(peer);
        }
        Ok(peers)
    }
}

impl Workspace {
    pub(super) fn commit(&self, s: &mut State, data: Library) -> Result<()> {
        let old = std::mem::replace(&mut s.saved.data, data);
        if let Err(e) = self.store(&s.saved) {
            s.saved.data = old;
            return Err(e);
        }
        Ok(())
    }

    pub(super) async fn configure(
        &self,
        agent: &str,
        model: &str,
        action: DeskAction,
    ) -> Result<()> {
        self.lock()?.bound(agent, model)?;
        if let DeskAction::Connect { connections } = &action {
            if connections.steps.len() > 8192
                || connections.entry.len() > 4096
                || json!(connections).to_string().len() > 128000
            {
                return Err("工具配置过大".into());
            }
            Toolbox::default()
                .connect(&self.market, connections, true)
                .await?;
        }
        let mut s = self.lock()?;
        let a = s.bound(agent, model)?;
        if let DeskAction::Schedule { plan, .. } = &action {
            if plan.execute_peers {
                return Err("计划任务不能继承一次性子任务授权".into());
            }
            let origin = Origin::Manual(model.into());
            s.peers(a, plan, &origin)?;
            if plan.deliver {
                s.destination(a, &origin)?;
            }
        }
        let mut data = s.saved.data.clone();
        let desk = data.desk_mut(agent, model);
        let update = match &action {
            DeskAction::Schedule { plan, .. } if plan.deliver => Some(String::new()),
            DeskAction::Manage { id, delete: false } => Some(id.clone()),
            _ => None,
        };
        desk.apply(action)?;
        if let Some(id) = update
            && let Some(t) = desk
                .schedules
                .iter_mut()
                .rev()
                .find(|t| id.is_empty() || t.id == id)
            && t.enabled
            && t.plan.deliver
        {
            t.destination = s.destination(a, &Origin::Manual(model.into()))?.id;
        }
        self.commit(&mut s, data)
    }

    pub(crate) fn background(self: &Arc<Self>) {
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
                .filter(|d| s.bound(&d.agent, &d.model).is_ok())
                .flat_map(|d| {
                    d.schedules
                        .iter()
                        .filter(|t| {
                            t.enabled && t.next <= now() && !s.running.contains_key(&t.last_room)
                        })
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
                let mut data = s.saved.data.clone();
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
                    self.commit(&mut s, data)?;
                }
            }
        }
        Ok(())
    }
}
