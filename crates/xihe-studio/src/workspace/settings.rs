//! Persist settings and transcript edits. Restore the in-memory draft when storage fails.
use super::*;

pub(super) trait ChangeSettings {
    fn change(&self, request: Request) -> Result<()>;
    fn change_locked(&self, s: &mut State, request: Request) -> Result<()>;
}

impl ChangeSettings for Workspace {
    fn change(&self, request: Request) -> Result<()> {
        let mut state = if matches!(&request, Request::Delete{kind,..} if kind=="addon") {
            self.skill_state()?
        } else {
            self.lock()?
        };
        self.change_locked(&mut state, request)
    }

    fn change_locked(&self, s: &mut State, request: Request) -> Result<()> {
        if let Request::SaveAgent { agent } = request {
            return self.save_agent(s, agent).map(|_| ());
        }
        match &request {
            Request::RateSkill { room, .. } | Request::Review { room, .. } => {
                self.hydrate(s, room)?
            }
            Request::Learning {
                agent,
                action: LearningAction::Clear | LearningAction::Rollback,
            } => self.hydrate_agent(s, agent)?,
            _ => {}
        }
        let mut data = s.saved.data.draft(&request);
        let mut key_change = None;
        let mut remove_package = None;
        let mut previous = None;
        let mut archive = None;
        let mut removed_room = None;
        match request {
            Request::Background { enabled } => data.background = enabled,
            Request::RateSkill {
                room,
                index,
                matched,
            } => {
                let r = data
                    .rooms
                    .iter_mut()
                    .find(|r| r.id == room)
                    .ok_or("会话已移除")?;
                let [usage] = r
                    .turns
                    .get_mut(index)
                    .ok_or("找不到本轮技能")?
                    .skill_uses
                    .as_mut_slice()
                else {
                    return Err("只可标记单次自动匹配".into());
                };
                if usage.confidence.is_none() || usage.matched.is_some() {
                    return Err("仅可评价尚未标记的自动匹配".into());
                }
                usage.matched = Some(matched);
            }
            Request::Review {
                room,
                index,
                review,
            } => {
                let room = data
                    .rooms
                    .iter_mut()
                    .find(|r| r.id == room)
                    .ok_or("会话已移除")?;
                let sequence = room
                    .turns
                    .get(index)
                    .filter(|t| t.error.is_empty())
                    .and_then(|t| t.experience)
                    .ok_or("该回答没有可用的学习记录")?;
                let profile = s
                    .saved
                    .learning
                    .get_mut(&room.agent)
                    .ok_or("未找到学习记录")?;
                previous = Some((room.agent.clone(), profile.clone()));
                let before = profile.strategy();
                profile.review(sequence, review)?;
                room.turns[index]
                    .trace
                    .push(RunEvent::Review { value: review });
                room.turns[index]
                    .trace
                    .extend(profile.transition(before, false));
                let agent = room.agent.clone();
                let turn = room.turns[index].clone();
                if !turn.skill_uses.is_empty() {
                    room.turns[index].skill_review = Some(review);
                }
                if let Some(d) = data
                    .desks
                    .iter_mut()
                    .find(|d| d.agent == agent && d.model == turn.model)
                {
                    d.record(&turn, review);
                }
            }
            Request::Learning { agent, action } => {
                if !data.agents.iter().any(|a| a.id == agent) {
                    return Err("找不到智能体".into());
                }
                let profile = s.saved.learning.entry(agent.clone()).or_default();
                previous = Some((agent.clone(), profile.clone()));
                let before = profile.strategy();
                profile.manage(action)?;
                if action == LearningAction::Rollback
                    && let Some(turn) = data
                        .rooms
                        .iter_mut()
                        .filter(|r| r.agent == agent)
                        .flat_map(|r| r.turns.iter_mut())
                        .filter(|t| t.experience.is_some())
                        .max_by_key(|t| t.experience)
                {
                    turn.trace.extend(profile.transition(before, true));
                }
                if action == LearningAction::Clear {
                    for r in data.rooms.iter_mut().filter(|r| r.agent == agent) {
                        for turn in &mut r.turns {
                            turn.experience = None;
                            turn.trace.retain(|event| {
                                !matches!(
                                    event,
                                    RunEvent::Guidance { .. }
                                        | RunEvent::Strategy { .. }
                                        | RunEvent::Review { .. }
                                )
                            });
                            turn.skill_uses.clear();
                            turn.skill_review = None;
                        }
                    }
                }
            }
            Request::SaveModel { mut model, key } => {
                model.name = model.name.trim().to_string();
                model.base = model.base.trim().trim_end_matches('/').to_string();
                model.validate()?;
                if !model.fallback.is_empty()
                    && (model.fallback == model.id
                        || s.model(&model.fallback)?.gateway()
                        || model.gateway())
                {
                    return Err("请选择其他直接模型连接作为备用".into());
                }
                let key = key.trim().to_owned();
                if key.len() > 4096 || key.chars().any(char::is_control) {
                    return Err("请检查凭据格式".into());
                }
                if model.id.is_empty() {
                    model.id = Uuid::new_v4().to_string();
                    model.needs_key = !key.is_empty();
                    if data.models.is_empty() {
                        for a in &mut data.agents {
                            a.model = model.id.clone()
                        }
                    }
                    data.models.push(model.clone());
                } else {
                    let old = data
                        .models
                        .iter_mut()
                        .find(|m| m.id == model.id)
                        .ok_or("未找到模型")?;
                    if model.base != old.base
                        || model.name != old.name
                        || model.anthropic != old.anthropic
                        || model.bearer != old.bearer
                    {
                        return Err("地址、协议和模型 ID 变更时请新建模型，以隔离历史和凭据".into());
                    }
                    model.needs_key = old.needs_key || !key.is_empty();
                    *old = model.clone();
                }
                if !key.is_empty() {
                    if s.keys.get(&model.id) != Some(&key) {
                        self.forget(&model.id)?;
                    }
                    key_change = Some((model.id, key))
                }
            }
            Request::Delete { kind, id } => match kind.as_str() {
                "room" if !s.running.contains_key(&id) => {
                    if data.rooms.iter().any(|r| r.id == id) {
                        removed_room = Some(crate::artifacts::Store::new(&self.root, &id));
                    }
                    // The reply can be durable before the completion task forwards it.
                    // Hold the state lock so no new turn can start during deletion.
                    self.library()?
                        .transfer_room_deliveries(&*self.mail()?, &id)
                        .map_err(|e| format!("回复尚未加入投递队列，会话已保留。{e}"))?;
                    data.rooms.retain(|r| r.id != id);
                    s.manual_grants.remove(&id);
                    for task in data.desks.iter_mut().flat_map(|d| &mut d.schedules) {
                        if task.last_room == id {
                            task.last_room.clear();
                        }
                    }
                }
                "agent" if data.agents.len() > 1 && !data.rooms.iter().any(|r| r.agent == id) => {
                    let agent = data
                        .agents
                        .iter()
                        .find(|a| a.id == id)
                        .ok_or("未找到智能体")?;
                    archive = Some(directories::Archive::stage(&self.root, agent)?);
                    data.agents.retain(|a| a.id != id);
                    data.desks.retain(|d| d.agent != id);
                    previous = s.saved.learning.remove(&id).map(|p| (id, p));
                }
                "model" if s.running.is_empty() => {
                    if let Ok(uuid) = Uuid::parse_str(&id) {
                        let path = self.root.join("boards").join(format!("{uuid}.sqlite"));
                        if xihe_ecs_agent::agent_host::desk::Desk::has_pending(
                            s.boards.get(&id),
                            &path,
                        )
                        .map_err(|e| format!("无法核对任务看板，{e}"))?
                        {
                            return Err("此模型还有未结束的看板作业，请先完成或取消。".into());
                        }
                    }
                    self.forget(&id)?;
                    data.evolution.remove(&id);
                    data.desks.retain(|d| d.model != id);
                    data.models.retain(|m| m.id != id);
                    for m in &mut data.models {
                        if m.fallback == id {
                            m.fallback.clear()
                        }
                    }
                    for a in &mut data.agents {
                        if a.model == id {
                            a.model.clear()
                        }
                    }
                    key_change = Some((id, String::new()));
                }
                "addon" if !s.running.is_empty() => {
                    return Err("有任务正在运行，请等待完成或停止后再全局卸载".into());
                }
                "addon" => {
                    let paths: Vec<_> = data
                        .versions_of(&id)
                        .map(|a| a.version_id().to_owned())
                        .collect();
                    if paths.is_empty() {
                        return Err("扩展已移除".into());
                    }
                    for path in &paths {
                        Uuid::parse_str(path).map_err(|_| "无效的安装目录")?;
                    }
                    data.addons.retain(|a| a.id != id);
                    data.versions.remove(&id);
                    for a in &mut data.agents {
                        a.addons.retain(|e| e != &id);
                        a.bindings.remove(&id);
                    }
                    remove_package = Some((id, paths));
                }
                _ => {
                    return Err(
                        "请先结束对话。删除智能体需要先移除其会话，并至少保留一个智能体。".into(),
                    );
                }
            },
            _ => return Err("无效操作".into()),
        }
        let mut old = std::mem::replace(&mut s.saved.data, data);
        if let Err(e) = self.store_changes(&old, &s.saved) {
            s.saved.data = old;
            if let Some((id, profile)) = previous {
                s.saved.learning.insert(id, profile);
            }
            if let Some(moved) = archive {
                moved.rollback()?;
            }
            return Err(e);
        }
        s.saved.data.reuse_transcripts(&mut old);
        if let Some(store) = removed_room {
            store
                .remove_room()
                .map_err(|e| format!("会话已删除，但产物清理失败，{e}"))?;
        }
        self.forget_removed_credentials(&old, &s.saved.data);
        let active = |agent: &str, model: &str| {
            s.saved.data.agents.iter().any(|a| a.id == agent)
                && s.saved.data.models.iter().any(|m| m.id == model)
        };
        let mut removed: std::collections::BTreeSet<String> = self
            .mail()?
            .vault_bindings([], |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<String>(2)?,
                ))
            })?
            .filter_map(|r| match r {
                Ok((_, a, m)) if active(&a, &m) => None,
                other => Some(other.map(|t| t.0)),
            })
            .collect::<xihe_sqlite::Result<_>>()?;
        removed.extend(
            s.channels
                .values()
                .filter(|c| !active(&c.info.agent, &c.info.model))
                .map(|c| c.id.clone()),
        );
        for id in removed {
            self.disconnect_locked(s, &id)?;
        }
        if let Some((id, key)) = key_change {
            if key.is_empty() {
                s.boards.remove(&id);
                s.keys.remove(&id);
            } else {
                if let Some(board) = s.boards.get(&id) {
                    board.unlock(Some(key.clone())).map_err(|e| e.to_string())?;
                }
                s.keys.insert(id, key);
            }
        }
        let agents = s
            .saved
            .data
            .agents
            .iter()
            .map(|a| a.id.clone())
            .collect::<Vec<_>>();
        s.config.retain(|(agent, _), _| agents.contains(agent));
        if let Some((id, paths)) = remove_package {
            s.staged.remove(&id);
            s.config.retain(|(_, addon), _| addon != &id);
            for path in paths {
                self.remove_version(&path)?;
            }
        }
        Ok(())
    }
}
