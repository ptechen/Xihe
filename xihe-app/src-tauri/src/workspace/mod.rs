mod automation;
mod board;
mod channels;
mod devices;
mod documents;
mod evaluation;
mod evolution;
mod history;
mod jobs;
mod knowledge;
mod mail;
pub(crate) mod maintenance;
mod ranking;
mod remote;
mod skills;
mod vault;
use skills::{BoundPackages, SkillMetrics};
#[cfg(test)]
mod validation;
use crate::extensions::skills::InstalledSkills;
use crate::{
    Result,
    evolution::{LocalEvolution, TrainingTarget, Worker},
    extensions::{ExtensionIcons, LocalPackages, Market, Packages, Toolbox},
    learning::{DesktopLearning, Profile},
    runtime::{History, Inference, Session},
    shared::*,
};
use channels::Channel;
use documents::{AgentDocuments, AgentSetup, RoleDocuments};
use jobs::Origin;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub(crate) use skills::{Recall, SkillCatalog, SkillSequence};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};
use uuid::Uuid;

// Keep the original library.json layout. Only this structure is written to disk.
#[derive(Clone, Default, Serialize, Deserialize)]
struct LibraryFile {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    room_refs: Vec<String>,
    #[serde(flatten)]
    data: Library,
    #[serde(default)]
    learning: HashMap<String, Profile>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    previous_addons: HashMap<String, Addon>,
}

impl LibraryFile {
    fn decode(raw: &[u8]) -> serde_json::Result<Self> {
        // Only the old layout needs conversion. Leave its samples and releases
        // in the original directory, outside the current model's LoRA store.
        if let Ok(saved) = serde_json::from_slice(raw) {
            return Ok(saved);
        }
        let mut doc: Value = serde_json::from_slice(raw)?;
        if let Some(configs) = doc.get_mut("evolution").and_then(Value::as_object_mut) {
            configs.retain(|_, config| {
                !(config["teacher"].is_string()
                    && (config["student"].is_string() || config["target"].is_string()))
            });
        }
        serde_json::from_value(doc)
    }
}

#[derive(Default)]
struct State {
    bootstrapping: std::collections::HashSet<String>,
    boards: HashMap<String, xihe_ecs_agent::agent_host::desk::Desk>,
    channels: HashMap<String, Channel>,
    saved: LibraryFile,
    staged: HashMap<String, skills::Staged>,
    keys: HashMap<String, String>,
    config: HashMap<(String, String), Value>,
    running: HashMap<String, Session>,
    workers: HashMap<String, Arc<Worker>>,
}
pub(crate) struct Workspace {
    root: PathBuf,
    state: Mutex<State>,
    db: Mutex<rusqlite::Connection>,
    revision: std::sync::atomic::AtomicU64,
    hook: Mutex<Option<tokio::task::JoinHandle<()>>>,
    devices: Mutex<devices::Hub>,
    market: Market,
    lifecycle: tokio::sync::Mutex<()>,
    // library.json is atomically replaced, so lock a stable sibling for the full lifetime.
    _ownership: fs::File,
}

impl Workspace {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let ownership = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".workspace.lock"))
            .map_err(|e| format!("无法打开工作空间锁，{e}"))?;
        ownership.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => {
                "工作空间已被其他 Xihe 实例占用，请先退出该实例".to_owned()
            }
            std::fs::TryLockError::Error(e) => format!("无法锁定工作空间，{e}"),
        })?;
        fs::create_dir_all(root.join("packages")).map_err(|e| e.to_string())?;
        let library = fs::read(root.join("library.json"));
        let fresh = matches!(&library, Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        let mut saved = match library {
            Ok(raw) => LibraryFile::decode(&raw).map_err(|_| "工作空间文件损坏，已停止写入")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => LibraryFile {
                data: Library {
                    agents: vec![Agent {
                        id: "main".into(),
                        name: "羲和助手".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
            Err(e) => return Err(e.to_string()),
        };
        let db = Self::open_mail(&root)?;
        saved.load_rooms(&db)?;
        let mut migrated = false;
        for agent in &mut saved.data.agents {
            migrated |= agent.initialize_workspace(&root, fresh)?;
        }
        // A claimed occurrence has already been persisted. Never replay its side effects.
        for task in saved.data.desks.iter_mut().flat_map(|d| &mut d.schedules) {
            if task.status == "执行中" {
                task.status = "上次运行中断".into();
            }
        }
        // Do not serve an adapter if the local directory changed between runs.
        for model in &saved.data.models {
            if let Some(config) = saved.data.evolution.get_mut(&model.id)
                && config.enabled
                && model.match_target(config.target.as_ref()).is_err()
            {
                config.enabled = false;
            }
        }
        let market = Market::new(root.clone());
        migrated |= saved.data.migrate_bindings();
        for (id, mut prior) in std::mem::take(&mut saved.previous_addons) {
            prior.package = std::mem::replace(&mut prior.id, id.clone());
            saved.data.versions.entry(id).or_default().push(prior);
            migrated = true;
        }
        for addon in saved
            .data
            .addons
            .iter_mut()
            .chain(saved.data.versions.values_mut().flatten())
        {
            if addon.digest.is_empty() {
                migrated = true
            }
            if let Err(e) = market.refresh_index(addon) {
                addon.missing = vec![e];
            }
        }
        let workspace = Self {
            db: Mutex::new(db),
            revision: std::sync::atomic::AtomicU64::new(1),
            hook: Mutex::default(),
            devices: Mutex::default(),
            _ownership: ownership,
            lifecycle: tokio::sync::Mutex::new(()),
            market,
            root,
            state: Mutex::new(State {
                saved,
                ..Default::default()
            }),
        };
        if migrated {
            workspace.store(&workspace.lock()?.saved)?
        }
        Ok(workspace)
    }
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| "工作空间已停止".into())
    }
    fn forget_removed_credentials(&self, old: &Library, saved: &Library) {
        let active: std::collections::HashSet<_> = saved
            .desks
            .iter()
            .flat_map(|d| &d.connections.servers)
            .map(|s| s.credential.as_str())
            .collect();
        for server in old.desks.iter().flat_map(|d| &d.connections.servers) {
            if !server.credential.is_empty() && !active.contains(server.credential.as_str()) {
                let _ = self.market.forget_mcp(&server.credential);
            }
        }
    }

    fn store(&self, data: &LibraryFile) -> Result<()> {
        let manifest = self.stage_rooms(data)?;
        let data = manifest.as_ref().unwrap_or(data);
        let mut file = tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
        {
            let mut writer = std::io::BufWriter::new(&mut file);
            serde_json::to_writer(&mut writer, data).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
        file.flush()
            .and_then(|_| file.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        file.persist(self.root.join("library.json"))
            .map_err(|e| e.to_string())?;
        self.prune_rooms(&data.room_refs);
        self.changed();
        Ok(())
    }
    fn snapshot(&self) -> Result<Value> {
        let s = self.lock()?;
        let revision = self.version();
        let mut data = s.saved.data.clone();
        let mut archived = vec![];
        for room in data.rooms.iter_mut().skip(50) {
            if room.task.is_none() && !room.turns.is_empty() {
                archived.push(room.id.clone());
                room.turns.clear();
            }
        }
        let (grants, deliveries) = self.mail_snapshot()?;
        Ok(json!(Snapshot {
            pending_mail: self.query(|db| db.query_row(
                "SELECT count(*) FROM inbound WHERE state IN ('new','interrupted')",
                [],
                |r| r.get(0)
            ))?,
            grants,
            deliveries,
            revision,
            remembered: self.remembered()?,
            desktop: cfg!(desktop),
            detached: cfg!(all(desktop, unix)),
            identities: s
                .saved
                .data
                .agents
                .iter()
                .filter_map(|agent| {
                    let text = self.files(&agent.id).ok()?.introduction(&agent.name).ok()?;
                    (!text.is_empty()).then(|| (agent.id.clone(), text))
                })
                .collect(),
            skill_menu: s.saved.skill_menu(),
            skill_stats: s.saved.data.skill_stats(),
            data,
            archived,
            channels: s.channels.values().map(|c| c.info.clone()).collect(),
            unlocked: s.keys.keys().cloned().collect(),
            cli: self.market.cli.is_some(),
            node: self.market.node.is_some(),
            busy: s.running.keys().cloned().collect(),
            evolution: s
                .workers
                .iter()
                .map(|(id, w)| (id.clone(), w.status()))
                .collect(),
            learning: s
                .saved
                .learning
                .iter()
                .map(|(id, p)| (id.clone(), p.summary()))
                .collect(),
        }))
    }
    fn change(&self, request: Request) -> Result<()> {
        let mut s = self.lock()?;
        let mut data = s.saved.data.clone();
        let mut key_change = None;
        let mut remove_package = None;
        let mut previous = None;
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
            Request::SaveAgent { mut agent } => {
                agent.name = agent.name.trim().to_string();
                if agent.name.is_empty() || agent.name.chars().count() > 40 {
                    return Err("智能体名称不能为空，最多 40 字".into());
                }
                if agent.legacy_prompt.is_some() {
                    return Err("请在智能体工作空间的 AGENTS.md 中编辑工作规则".into());
                }
                if !agent.model.is_empty() && !data.models.iter().any(|m| m.id == agent.model) {
                    return Err("请选择已有模型".into());
                }
                if agent.id.is_empty() {
                    agent.id = Uuid::new_v4().to_string();
                    agent.addons.clear();
                    agent.bindings.clear();
                    agent.initialize_workspace(&self.root, true)?;
                    data.agents.push(agent);
                } else {
                    let slot = data
                        .agents
                        .iter_mut()
                        .find(|a| a.id == agent.id)
                        .ok_or("未找到智能体")?;
                    agent.addons = slot.addons.clone();
                    agent.bindings = slot.bindings.clone();
                    *slot = agent;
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
                    data.rooms.retain(|r| r.id != id);
                    for task in data.desks.iter_mut().flat_map(|d| &mut d.schedules) {
                        if task.last_room == id {
                            task.last_room.clear();
                        }
                    }
                }
                "agent" if data.agents.len() > 1 && !data.rooms.iter().any(|r| r.agent == id) => {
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
        let old = std::mem::replace(&mut s.saved.data, data);
        if let Err(e) = self.store(&s.saved) {
            s.saved.data = old;
            if let Some((id, profile)) = previous {
                s.saved.learning.insert(id, profile);
            }
            return Err(e);
        }
        self.forget_removed_credentials(&old, &s.saved.data);
        let active: Vec<_> = s
            .saved
            .data
            .agents
            .iter()
            .map(|a| (a.id.clone(), a.model.clone()))
            .collect();
        let removed: Vec<String> = self.query(|db| {
            db.prepare("SELECT id,agent,model FROM vault WHERE agent!=''")?
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .filter_map(|r| match r {
                    Ok((_, a, m)) if active.contains(&(a.clone(), m.clone())) => None,
                    other => Some(other.map(|t| t.0)),
                })
                .collect()
        })?;
        for id in removed {
            self.forget(&id)?;
            self.clear_channel(&id)?
        }
        s.channels.retain(|_, c| {
            let keep = active.contains(&c.key());
            if !keep {
                let _ = self.clear_channel(&c.id);
                c.cancel.send_replace(true);
            }
            keep
        });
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
        s.config
            .retain(|(agent, _), _| active.iter().any(|(a, _)| a == agent));
        if let Some((id, paths)) = remove_package {
            s.staged.remove(&id);
            s.config.retain(|(_, addon), _| addon != &id);
            for path in paths {
                self.remove_version(&path)?;
            }
        }
        Ok(())
    }
    pub async fn dispatch(self: &Arc<Self>, request: Request) -> Result<Value> {
        match request {
            Request::RoomPage { ids } => {
                if ids.len() > 50 {
                    return Err("每次最多读取 50 个会话".into());
                }
                let s = self.lock()?;
                return Ok(json!(
                    s.saved
                        .data
                        .rooms
                        .iter()
                        .filter(|r| ids.contains(&r.id))
                        .collect::<Vec<_>>()
                ));
            }
            Request::SearchRooms { query } => {
                let text = query.to_lowercase();
                let s = self.lock()?;
                return Ok(json!(
                    s.saved
                        .data
                        .rooms
                        .iter()
                        .filter(|r| r.title.to_lowercase().contains(&text)
                            || r.turns
                                .iter()
                                .any(|t| t.question.to_lowercase().contains(&text)
                                    || t.answer.to_lowercase().contains(&text)))
                        .map(|r| &r.id)
                        .collect::<Vec<_>>()
                ));
            }
            Request::Changes { revision } if revision == self.version() => return Ok(Value::Null),
            Request::Changes { .. } => (),
            Request::Hook {
                agent,
                model,
                enabled,
            } => return self.hook(agent, model, enabled).await,
            Request::Diagnose => return self.diagnose(),
            Request::PreviewSchedule { calendar } => {
                let mut time = jobs::now();
                let mut preview = vec![];
                for _ in 0..3 {
                    time = calendar.after(time)?;
                    preview.push(time)
                }
                return Ok(json!(preview));
            }
            Request::Grant { target, enabled } => self.allow_route(target, enabled, false)?,
            Request::RetryDelivery { id } => self.retry_delivery(&id)?,
            Request::CheckModel { id } => {
                let (model, key) = {
                    let s = self.lock()?;
                    (s.model(&id)?.clone(), s.keys.get(&id).cloned())
                };
                return model.probe(key).await;
            }
            Request::Remember { id, enabled } => self.remember(&id, enabled)?,
            Request::PrimaryChannel { id } => self.primary(&id)?,
            Request::DisconnectChannel { id } => self.disconnect(&id)?,
            Request::Devices { action } => return self.devices(action),
            Request::ReadAgentFile { agent, file } => {
                return self.read_document(&agent, &file).map(|doc| json!(doc));
            }
            Request::SaveAgentFile {
                agent,
                file,
                previous,
                body,
            } => {
                self.save_document(&agent, &file, &previous, &body)?;
            }
            Request::Evaluate {
                agent,
                model,
                items,
            } => {
                return tokio::time::timeout(
                    std::time::Duration::from_secs(450),
                    self.evaluate(agent, model, items),
                )
                .await
                .map_err(|_| "评测超时")?;
            }
            Request::Board { model, action } => return self.board(&model, action),
            Request::Desk {
                agent,
                model,
                action,
            } => self.configure(&agent, &model, action).await?,
            Request::ImportMcp { config } => return Ok(json!(self.market.import_mcp(&config)?)),
            Request::InspectMcp { server } => {
                return Ok(json!(self.market.inspect_mcp(&server).await?));
            }
            Request::AuthorizeMcp { server } => {
                return Ok(json!(self.market.authorize_mcp(server).await?));
            }
            Request::ForgetMcp { credential } => {
                self.market.forget_mcp(&credential)?;
                return Ok(Value::Null);
            }
            Request::DecideMcp { room, id, allow } => {
                self.lock()?
                    .running
                    .get(&room)
                    .ok_or("请求已结束")?
                    .decide(&id, allow)?;
                return Ok(Value::Null);
            }
            Request::ProbeMcp { entry } => return Ok(json!(self.market.discover(&entry).await?)),
            Request::RetryTeam { room, index } => return self.retry_team(room, index),
            Request::RunTask { agent, model, plan } => {
                return self.start(agent, String::new(), plan, Origin::Manual(model));
            }
            Request::Channel {
                agent,
                model,
                service,
                secret,
                chat,
            } => self.channel(agent, model, service, secret, chat)?,
            Request::InspectEvolution { model } => {
                let model = self.lock()?.model(&model)?.clone();
                return Ok(json!(model.inspect_weights()?));
            }
            Request::Evolution { model, action } => self.evolve(&model, action).await?,
            Request::Review {
                ref room,
                index,
                review,
            } => {
                let target = self.verdict(room, index, review)?;
                let source = room.clone();
                self.change(request)?;
                if let Some((worker, cmd)) = target {
                    worker
                        .request(cmd)
                        .await
                        .map_err(|e| format!("已保存智能体反馈，模型评审未送达。{e}"))?;
                }
                self.reflect(&source, index, review).await?;
            }
            Request::Delete { ref kind, ref id } if kind == "model" => {
                let _guard = self.lifecycle.lock().await;
                let id = id.clone();
                let path = {
                    let s = self.lock()?;
                    s.saved
                        .data
                        .models
                        .iter()
                        .find(|m| m.id == id && s.saved.data.evolution.contains_key(&id))
                        .map(|m| m.evolution_path(&self.root))
                        .transpose()?
                };
                self.change(request)?;
                self.stop_worker(&id).await?;
                if let Some(path) = path {
                    Self::remove_evolution(path)?;
                }
            }
            Request::Toggle {
                agent,
                id,
                enable: true,
            } => self.enable(agent, id, None).await?,
            Request::EnableVersion { agent, id, version } => {
                self.enable(agent, id, Some(version)).await?
            }
            Request::Toggle {
                agent,
                id,
                enable: false,
            } => self.detach(agent, id, false)?,
            Request::Unbind { agent, id } => self.detach(agent, id, true)?,
            Request::SetBinding {
                agent,
                id,
                version,
                settings,
            } => self.set_binding(agent, id, version, settings)?,
            Request::Configure {
                agent,
                id,
                version,
                config,
            } => self.configure_plugin(agent, id, version, config)?,
            Request::CheckUpdate { id, rollback } => return self.check_update(id, rollback).await,
            Request::ApplyUpdate { id, token } => self.apply_update(&id, &token)?,
            Request::RefreshAddon { id } => self.refresh_addon(&id).await?,
            Request::PublishSkill {
                agent,
                model,
                id,
                revision,
            } => self.publish_skill(&agent, &model, &id, revision).await?,
            Request::ExportSkill {
                source,
                destination,
            } => self.export_skill(source, &destination)?,
            Request::Load => (),
            Request::Search {
                plugin,
                query,
                cursor,
            } => {
                return Ok(json!(
                    self.market
                        .search(plugin, &query, cursor.as_deref())
                        .await?
                ));
            }
            Request::Local => {
                let market = self.market.clone();
                return tokio::task::spawn_blocking(move || json!(market.local()))
                    .await
                    .map_err(|_| "读取本机扩展失败".into());
            }
            Request::ExtensionIcon { source, plugin } => {
                let id = self
                    .lock()?
                    .saved
                    .data
                    .addons
                    .iter()
                    .find(|a| a.info.plugin == plugin && a.info.source == source)
                    .map(|a| a.version_id().to_owned());
                let market = self.market.clone();
                return tokio::task::spawn_blocking(move || {
                    json!(market.extension_icon(&source, id.as_deref()))
                })
                .await
                .map_err(|_| "读取扩展图标失败".into());
            }
            Request::Install {
                source,
                plugin,
                trusted,
                icon,
            } => {
                let mut installed = self.market.install(&source, plugin, trusted).await?;
                if !source.starts_with("xihe:") && !std::path::Path::new(&source).is_absolute() {
                    installed.addon.info.icon = icon.as_deref().and_then(Market::icon_reference);
                }
                let mut s = self.lock()?;
                if s.saved
                    .data
                    .addons
                    .iter()
                    .any(|a| a.info.source == source && a.info.plugin == plugin)
                {
                    return Err("已安装此扩展".into());
                }
                s.saved.data.addons.push(installed.addon.clone());
                if let Err(e) = self.store(&s.saved) {
                    s.saved.data.addons.pop();
                    return Err(e);
                }
                installed.keep();
            }
            Request::Vision {
                agent,
                room,
                text,
                image,
            } => {
                use xihe_p2p::ledger::Validate;
                let content = device::Content {
                    kind: device::Kind::Ask,
                    title: String::new(),
                    text,
                    image,
                };
                content.check().map_err(|e| e.to_string())?;
                if content.image.is_empty() {
                    return Err("缺少图片".into());
                }
                return self.start(
                    agent,
                    room,
                    Plan {
                        text: content.text,
                        ..Default::default()
                    },
                    Origin::Vision(content.image),
                );
            }
            Request::Send { agent, room, text } => {
                return self.start(
                    agent,
                    room,
                    Plan {
                        text,
                        ..Default::default()
                    },
                    Origin::Chat,
                );
            }
            Request::Status { room } => {
                let s = self.lock()?;
                return Ok(if let Some(run) = s.running.get(&room) {
                    json!(run.progress())
                } else {
                    Value::Null
                });
            }
            Request::StopBranch { room, peer } => {
                self.lock()?
                    .running
                    .get(&room)
                    .ok_or("任务已结束")?
                    .stop_branch(&peer)?;
                return Ok(Value::Null);
            }
            Request::Stop { room } => {
                if let Some(run) = self.lock()?.running.get_mut(&room) {
                    run.stop();
                }
                return Ok(Value::Null);
            }
            change => self.change(change)?,
        }
        self.snapshot()
    }
    fn start(
        self: &Arc<Self>,
        agent: String,
        mut room: String,
        plan: Plan,
        origin: Origin,
    ) -> Result<Value> {
        let text = plan.text.clone();
        if text.trim().is_empty() || text.len() > 64000 {
            return Err("请输入消息，单次限 64 KB".into());
        }
        let mut s = self.lock()?;
        let a = s
            .saved
            .data
            .agents
            .iter()
            .find(|a| a.id == agent)
            .ok_or("找不到智能体")?
            .clone();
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
            peer.system = self.role(&peer.agent)?;
        }
        let delivery = if plan.deliver {
            Some(s.destination(&a, &origin)?)
        } else {
            None
        };
        if matches!(origin, Origin::Vision(_)) && (m.anthropic || m.gateway()) {
            return Err("图片需使用支持视觉的 OpenAI 兼容直连模型".into());
        }
        let incoming = matches!(origin, Origin::Incoming(..) | Origin::Vision(_));
        let isolated = a.scene == Scene::Isolated;
        let worker = if incoming || isolated {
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
        let private =
            matches!(origin, Origin::Chat | Origin::Manual(_) | Origin::Retry(..)) && !plan.deliver;
        if private && !isolated {
            let memory = !s
                .saved
                .learning
                .get(&agent)
                .is_some_and(|p| p.summary().paused);
            self.files(&agent)?
                .attach_personal(&mut system, &mut desk, memory)?;
        }
        let bootstrap = if !isolated
            && matches!(origin, Origin::Chat)
            && !text.trim_start().starts_with('/')
            && !s.bootstrapping.contains(&agent)
        {
            self.files(&agent)?.first_turn(&mut system)?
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
            self.channel_history(route, event, &m, &s.saved.data)?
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
        if a.scene == Scene::Knowledge {
            for (addon, _) in &mut packages {
                addon.executable = false;
                addon
                    .index
                    .retain(|info| info.scripts.is_empty() && info.dispatch.is_none());
            }
        }
        if !incoming {
            s.saved.check_command(&a, &desk, &packages, &text)?
        }
        if fresh {
            let mut data = s.saved.data.clone();
            if let Origin::Scheduled(ref model, ref token) = origin {
                let entry = data
                    .desk_mut(&agent, model)
                    .schedules
                    .iter_mut()
                    .find(|t| {
                        t.id == *token && t.enabled && t.plan == plan && t.next <= jobs::now()
                    })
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
                        Origin::Chat
                        | Origin::Vision(_)
                        | Origin::Incoming(..)
                        | Origin::Retry(..) => None,
                    },
                    id: room.clone(),
                    agent: agent.clone(),
                    title: text.chars().take(30).collect(),
                    turns: vec![],
                },
            );
            if !incoming && let Some(c) = &delivery {
                self.prepare_delivery(c, &room)?;
            }
            if let Err(error) = self.commit(&mut s, data) {
                let _ = self.query(|db| {
                    db.execute(
                        "DELETE FROM outbox WHERE id=? AND status='preparing'",
                        [&room],
                    )
                });
                return Err(error);
            }
            if let Origin::Incoming(_, route, event) = &origin {
                self.query(|db| {
                    db.execute(
                        "UPDATE inbound SET room=? WHERE route=? AND event=? AND state='started'",
                        rusqlite::params![room, route, event],
                    )
                })?;
            }
        }
        let (session, mut job) = Session::create(
            a,
            m.clone(),
            key,
            packages,
            history,
            text,
            self.market.clone(),
        );
        if !incoming
            && let Ok(other) = s.model(&m.fallback)
            && (!other.needs_key || s.keys.contains_key(&other.id))
            && !other.gateway()
        {
            job.fallback = Some((other.clone(), s.keys.get(&other.id).cloned()));
        }
        if let Origin::Vision(image) = &origin {
            job.image = Some(image.clone())
        }
        job.system = system;
        job.desk = desk;
        if !incoming && !isolated {
            job.desk.history(&s.saved.data, &room);
        }
        job.can_retry_team = matches!(origin, Origin::Manual(_) | Origin::Retry(..))
            && !plan.execute_peers
            && !plan.deliver
            && !peers.is_empty();
        if let Some((index, branches)) = reuse {
            job.resume_team(index, branches);
        }
        job.peers = peers;
        job.interactive = matches!(origin, Origin::Manual(_) | Origin::Retry(..) | Origin::Chat);
        job.evolution = worker.map(|w| (w, room.clone()));
        if !incoming && !isolated {
            job.learning = s.saved.learning.entry(agent.clone()).or_default().begin();
        }
        if bootstrap.is_some() {
            s.bootstrapping.insert(agent.clone());
        }
        s.running.insert(room.clone(), session);
        let host = self.clone();
        let id = room.clone();
        tokio::spawn(async move {
            let mut turn = job.run().await;
            let mut send = None;
            if let Ok(mut s) = host.lock() {
                if let Origin::Scheduled(ref model, ref token) = origin
                    && let Some(t) = s
                        .saved
                        .data
                        .desk_mut(&agent, model)
                        .schedules
                        .iter_mut()
                        .find(|t| t.id == *token && t.last_room == id)
                {
                    t.status = if turn.error.is_empty() {
                        "已完成"
                    } else {
                        "执行失败"
                    }
                    .into();
                }
                if let Some(c) = delivery {
                    let text = if turn.error.is_empty() {
                        turn.answer.clone()
                    } else {
                        "Xihe · 任务执行失败，请在任务中心查看。".into()
                    };
                    send = Some((c, text));
                }
                let mut previous = None;
                // A replay or a pre-dispatch disconnect must never validate a partial tool sequence.
                let disconnected = turn.trace.iter().any(|e| {
                    matches!(
                        e,
                        RunEvent::Tool {
                            state: ToolState::Disconnected,
                            ..
                        }
                    )
                });
                if !disconnected
                    && turn.resumed_from.is_none()
                    && let Some(task) = job.learning.take()
                    && let Some(profile) = s.saved.learning.get_mut(&agent)
                {
                    previous = Some(profile.clone());
                    profile.finish(task, &mut turn);
                }
                // A pause or reset invalidates pending learning records too.
                if turn.experience.is_none() {
                    turn.skill_uses.clear();
                    turn.trace
                        .retain(|e| !matches!(e, RunEvent::Guidance { .. }));
                }
                let success = turn.error.is_empty();
                if bootstrap.is_some() {
                    s.bootstrapping.remove(&agent);
                }
                if let Some(r) = s.saved.data.rooms.iter_mut().find(|r| r.id == id) {
                    r.turns.push(turn);
                }
                if let Err(e) = host.store(&s.saved) {
                    if let Some((_, text)) = &mut send {
                        *text = "回复未能保存，请在电脑检查磁盘。".into()
                    }
                    if let Some(profile) = previous {
                        s.saved.learning.insert(agent, profile);
                    }
                    if let Some(t) = s
                        .saved
                        .data
                        .rooms
                        .iter_mut()
                        .find(|r| r.id == id)
                        .and_then(|r| r.turns.last_mut())
                    {
                        t.experience = None;
                        t.error = format!("本次回复未写入磁盘，{e}");
                    }
                } else if success && let Some(first) = bootstrap {
                    first.finish();
                }
                s.running.remove(&id);
            }
            if let Some((channel, text)) = send {
                let event = if let Origin::Incoming(_, _, event) = &origin {
                    Some(event.as_str())
                } else {
                    None
                };
                if let Err(e) = host.queue_answer(&channel, &id, event, &text) {
                    host.channel_status(&channel, &e);
                }
            }
        });
        Ok(json!(room))
    }
}
