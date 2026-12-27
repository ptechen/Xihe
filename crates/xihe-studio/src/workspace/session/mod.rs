//! Validate a conversation and publish it only after all durable reservations succeed.
mod completion;
use super::*;
use completion::ActiveTurn;

pub(super) trait StartConversation {
    fn start(
        self: &Arc<Self>,
        agent: String,
        room: String,
        plan: Plan,
        origin: Origin,
    ) -> Result<Value>;
}

impl StartConversation for Workspace {
    fn start(
        self: &Arc<Self>,
        agent: String,
        mut room: String,
        plan: Plan,
        origin: Origin,
    ) -> Result<Value> {
        let mode = match &origin {
            Origin::Chat(mode) | Origin::Vision(_, mode) => *mode,
            _ => PermissionMode::Manual,
        };
        let planning = mode == PermissionMode::Plan;
        let text = plan.text.clone();
        if text.trim().is_empty() || text.len() > 64000 {
            return Err("请输入消息，单次限 64 KB".into());
        }
        let mut s = self.skill_state()?;
        if !room.is_empty() {
            self.hydrate(&mut s, &room)?;
        }
        let a = match &origin {
            Origin::Scheduled(model, _) | Origin::Incoming(model, ..) => s.pinned(&agent, model)?,
            _ => s
                .saved
                .data
                .agents
                .iter()
                .find(|a| a.id == agent)
                .ok_or("找不到智能体")?
                .clone(),
        };
        let m = s
            .saved
            .data
            .models
            .iter()
            .find(|m| m.id == a.model)
            .ok_or("请先为当前智能体选择模型")?
            .clone();
        let key = s.keys.get(&m.id).cloned();
        if m.needs_key && key.is_none() {
            return Err("请在模型服务中重新输入凭据".into());
        }
        if s.running.contains_key(&room) {
            return Err("本次会话正在生成".into());
        }
        let reuse = if let Origin::Retry(_, index) = &origin {
            let r = s
                .saved
                .data
                .rooms
                .iter()
                .find(|r| r.id == room && r.agent == agent)
                .ok_or("会话已移除")?;
            let last = r
                .turns
                .last()
                .filter(|t| {
                    r.turns.len().checked_sub(1) == Some(*index)
                        && t.model == m.id
                        && t.retry_team
                        && t.question == plan.text
                        && !t.error.is_empty()
                        && !t.consulted.is_empty()
                        && t.consulted.iter().map(|c| &c.peer).eq(&plan.peers)
                        && t.consulted.iter().all(|c| c.tools.is_empty())
                })
                .ok_or("协作记录已变化，请刷新会话")?;
            Some((*index, last.consulted.clone()))
        } else {
            None
        };
        let mut peers = s.peers(&a, &plan, &origin)?;
        for peer in &mut peers {
            self.prepare_peer(&s, peer, !plan.review_last && a.scene == Scene::Standard)?;
        }
        let delivery = if plan.deliver {
            Some(s.destination(&a, &origin)?)
        } else {
            None
        };
        if matches!(origin, Origin::Vision(..)) && (m.anthropic || m.gateway()) {
            return Err("图片需使用支持视觉的 OpenAI 兼容直连模型".into());
        }
        let incoming = matches!(origin, Origin::Incoming(..) | Origin::Vision(..));
        let isolated = a.scene == Scene::Isolated;
        let worker = if incoming || isolated || planning {
            None
        } else {
            s.worker(&self.root, &m.id)?
        };
        let mut desk = if incoming || isolated {
            Desk::default()
        } else {
            s.saved
                .data
                .desk(&agent, &m.id)
                .cloned()
                .unwrap_or_default()
        };
        let mut system = self.role(&a)?;
        let private = matches!(
            origin,
            Origin::Chat(_) | Origin::Manual(_) | Origin::Retry(..)
        ) && !plan.deliver;
        if private && !isolated {
            let memory = !s.saved.learning.get(&agent).is_some_and(|p| p.paused());
            self.files(&a)?
                .attach_personal(&mut system, &mut desk, memory)?;
        }
        let bootstrap = if !planning
            && !isolated
            && matches!(origin, Origin::Chat(_))
            && !text.trim_start().starts_with('/')
            && !s.bootstrapping.contains(&agent)
        {
            self.files(&a)?.first_turn(&mut system)?
        } else {
            None
        };
        let fresh = room.is_empty();
        if fresh {
            room = Uuid::new_v4().to_string();
        }
        let history = if let Origin::Incoming(_, route, event) = &origin
            && !isolated
        {
            self.channel_history(route, event, &m)?
        } else if fresh {
            History::default()
        } else {
            let saved = s
                .saved
                .data
                .rooms
                .iter()
                .find(|r| r.id == room && r.agent == agent)
                .ok_or("会话和智能体不匹配")?;
            if isolated {
                History::default()
            } else {
                History::select(&m, &saved.turns)
            }
        };
        let mut packages = if incoming || isolated {
            vec![]
        } else {
            s.packages(&a)
        };
        if planning || a.scene == Scene::Knowledge {
            for (addon, _) in &mut packages {
                addon.executable = false;
                addon
                    .index
                    .retain(|info| info.scripts.is_empty() && info.dispatch.is_none());
            }
        }
        if !incoming {
            s.saved.check_command(&a, &desk, &packages, &plan)?;
            if !isolated {
                // A failed lookup must leave the schedule and any delivery unclaimed.
                desk.history(self, &room)?;
            }
        }
        if fresh {
            let mut data = s.saved.data.configuration();
            if let Origin::Scheduled(ref model, ref token) = origin {
                let entry = data
                    .desk_mut(&agent, model)
                    .schedules
                    .iter_mut()
                    .find(|t| t.id == *token && t.plan == plan && t.due(jobs::now()))
                    .ok_or("计划已变更")?;
                entry.claim(&room, jobs::now())?;
            }
            data.rooms.insert(
                0,
                Room {
                    task: match &origin {
                        Origin::Manual(model) | Origin::Scheduled(model, _) => Some(TaskRun {
                            model: model.clone(),
                            scheduled: matches!(origin, Origin::Scheduled(..)),
                            started: jobs::now(),
                        }),
                        Origin::Chat(_)
                        | Origin::Vision(..)
                        | Origin::Incoming(..)
                        | Origin::Retry(..) => None,
                    },
                    id: room.clone(),
                    agent: agent.clone(),
                    title: text.chars().take(30).collect(),
                    last_sent_at: None,
                    last_mode: None,
                    turns: vec![],
                },
            );
            // An interrupted review must not leave a recoverable delivery behind.
            if !incoming
                && !plan.review_last
                && let Some(c) = &delivery
            {
                self.prepare_delivery(c, &room)?;
            }
            if let Err(error) = self.commit_configuration(&mut s, data) {
                let _ = self
                    .mail()
                    .and_then(|db| db.cancel_preparation(xihe_sqlite::params![&room]));
                return Err(error);
            }
            if let Origin::Incoming(_, route, event) = &origin {
                self.mail()?
                    .attach_room(xihe_sqlite::params![room, route, event])?;
            }
        }
        let interactive = matches!(
            origin,
            Origin::Manual(_) | Origin::Retry(..) | Origin::Chat(_)
        );
        let file_tools = FileTools::bind(self, &s.saved.data, &a, interactive);
        let delegation = Delegation::bind(self, &a, &s.saved.data, &origin, &plan);
        let (session, mut job) = Session::create(
            a,
            m.clone(),
            key,
            packages,
            history,
            text,
            self.market.clone(),
        );
        if !planning
            && !incoming
            && !matches!(origin, Origin::Scheduled(..))
            && let Ok(other) = s.model(&m.fallback)
            && (!other.needs_key || s.keys.contains_key(&other.id))
            && !other.gateway()
        {
            job.fallback = Some((other.clone(), s.keys.get(&other.id).cloned()));
        }
        if let Origin::Vision(image, _) = &origin {
            job.image = Some(image.clone())
        }
        job.system = system;
        if !incoming && !isolated {
            job.store = Some(crate::artifacts::Store::new(&self.root, &room));
            job.allow_artifacts = private && !planning && !plan.review_last;
            if job.allow_artifacts
                && !fresh
                && let Some(saved) = s
                    .saved
                    .data
                    .rooms
                    .iter()
                    .find(|r| r.id == room && r.agent == agent)
            {
                for turn in saved.turns.iter().filter(|t| t.model == m.id) {
                    job.inputs.extend(turn.artifacts.iter().cloned());
                    for branch in turn
                        .consulted
                        .iter()
                        .filter(|b| b.parent.is_none() && b.status == BranchStatus::Completed)
                    {
                        job.inputs
                            .extend(branch.artifacts.iter().chain(&branch.result_ref).cloned());
                    }
                }
            }
        }
        job.desk = desk;
        job.can_retry_team = matches!(origin, Origin::Manual(_) | Origin::Retry(..))
            && !plan.execute_peers
            && !plan.deliver
            && !peers.is_empty();
        if let Some((index, branches)) = reuse {
            job.resume_team(index, branches);
        }
        job.set_review(plan.review_last);
        job.peers = peers;
        job.interactive = interactive;
        job.file_tools = file_tools;
        job.set_mode(mode);
        if matches!(origin, Origin::Chat(PermissionMode::Manual)) {
            job.manual = Some(s.manual_grants.entry(room.clone()).or_default().clone());
        } else if mode != PermissionMode::Manual {
            s.manual_grants.remove(&room);
        }
        job.delegation = delegation;
        job.evolution = worker.map(|w| (w, room.clone()));
        if !incoming && !isolated {
            job.learning = s.saved.learning.entry(agent.clone()).or_default().begin();
        }
        if bootstrap.is_some() {
            s.bootstrapping.insert(agent.clone());
        }
        s.running.insert(room.clone(), session);
        self.changed();
        let turn = ActiveTurn {
            host: self.clone(),
            id: room.clone(),
            agent,
            origin,
            bootstrap,
            delivery,
            job,
        };
        tokio::spawn(turn.run());
        Ok(json!(room))
    }
}
