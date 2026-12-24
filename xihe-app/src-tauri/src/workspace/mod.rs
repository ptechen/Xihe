mod board;
mod channels;
mod evaluation;
mod evolution;
mod jobs;
mod knowledge;
mod ranking;
#[cfg(test)]
mod validation;
use crate::{
    Result,
    evolution::{LocalEvolution, TrainingTarget, Worker},
    extensions::{ExtensionIcons, LocalPackages, Market, Packages, Toolbox},
    learning::{DesktopLearning, Profile},
    runtime::{Inference, Session},
    shared::*,
};
use channels::Channel;
use jobs::Origin;
pub(crate) use knowledge::Recall;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};
use uuid::Uuid;

// Keep the original library.json layout. Only this structure is written to disk.
#[derive(Default, Serialize, Deserialize)]
struct LibraryFile {
    #[serde(flatten)]
    data: Library,
    #[serde(default)]
    learning: HashMap<String, Profile>,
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
    boards: HashMap<String, xihe_ecs_agent::agent_host::desk::Desk>,
    channels: HashMap<(String, String), Channel>,
    saved: LibraryFile,
    keys: HashMap<String, String>,
    config: HashMap<String, Value>,
    running: HashMap<String, Session>,
    workers: HashMap<String, Arc<Worker>>,
}
pub(crate) struct Workspace {
    root: PathBuf,
    state: Mutex<State>,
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
        let mut saved = match fs::read(root.join("library.json")) {
            Ok(raw) => LibraryFile::decode(&raw).map_err(|_| "工作空间文件损坏，已停止写入")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => LibraryFile {
                data: Library {
                    agents: vec![Agent {
                        id: "main".into(),
                        name: "羲和助手".into(),
                        prompt:
                            "你是羲和，一位可靠、清晰的中文助手。根据用户的目标提供可执行的帮助。"
                                .into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ..Default::default()
            },
            Err(e) => return Err(e.to_string()),
        };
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
        Ok(Self {
            _ownership: ownership,
            lifecycle: tokio::sync::Mutex::new(()),
            market: Market::new(root.clone()),
            root,
            state: Mutex::new(State {
                saved,
                ..Default::default()
            }),
        })
    }
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| "工作空间已停止".into())
    }
    fn store(&self, data: &LibraryFile) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, data).map_err(|e| e.to_string())?;
        file.flush()
            .and_then(|_| file.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        file.persist(self.root.join("library.json"))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn snapshot(&self) -> Result<Value> {
        let s = self.lock()?;
        Ok(json!(Snapshot {
            data: s.saved.data.clone(),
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
            Request::Review {
                room,
                index,
                review,
            } => {
                let room = data
                    .rooms
                    .iter()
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
                profile.review(sequence, review)?;
                let agent = room.agent.clone();
                let turn = room.turns[index].clone();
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
                profile.manage(action)?;
                if action == LearningAction::Clear {
                    for r in data.rooms.iter_mut().filter(|r| r.agent == agent) {
                        for turn in &mut r.turns {
                            turn.experience = None;
                        }
                    }
                }
            }
            Request::SaveAgent { mut agent } => {
                agent.name = agent.name.trim().to_string();
                if agent.name.is_empty()
                    || agent.name.chars().count() > 40
                    || agent.prompt.len() > 32768
                {
                    return Err("请检查智能体名称和指令长度".into());
                }
                if !agent.model.is_empty() && !data.models.iter().any(|m| m.id == agent.model) {
                    return Err("请选择已有模型".into());
                }
                if agent.id.is_empty() {
                    agent.id = Uuid::new_v4().to_string();
                    agent.addons.clear();
                    data.agents.push(agent);
                } else {
                    let slot = data
                        .agents
                        .iter_mut()
                        .find(|a| a.id == agent.id)
                        .ok_or("未找到智能体")?;
                    agent.addons = slot.addons.clone();
                    *slot = agent;
                }
            }
            Request::SaveModel { mut model, key } => {
                model.name = model.name.trim().to_string();
                model.base = model.base.trim().trim_end_matches('/').to_string();
                model.validate()?;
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
                    key_change = Some((model.id, key))
                }
            }
            Request::Toggle { agent, id, enable } => {
                let addon = data
                    .addons
                    .iter()
                    .find(|a| a.id == id)
                    .ok_or("找不到扩展")?;
                if enable && !addon.missing.is_empty() {
                    return Err(format!("缺少运行条件，{}", addon.missing.join("、")));
                }
                let a = data
                    .agents
                    .iter_mut()
                    .find(|a| a.id == agent)
                    .ok_or("找不到智能体")?;
                a.addons.retain(|k| k != &id);
                if enable {
                    a.addons.push(id)
                }
            }
            Request::Configure { id, config } => {
                if !data.addons.iter().any(|a| a.id == id && a.info.plugin) {
                    return Err("找不到插件".into());
                }
                let v: Value = serde_json::from_str(&config).map_err(|_| "请填写 JSON 对象")?;
                if !v.is_object() || config.len() > 65536 {
                    return Err("配置应为 JSON 对象，限 64 KB".into());
                }
                s.config.insert(id, v);
                return Ok(());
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
                    data.evolution.remove(&id);
                    data.desks.retain(|d| d.model != id);
                    data.models.retain(|m| m.id != id);
                    for a in &mut data.agents {
                        if a.model == id {
                            a.model.clear()
                        }
                    }
                    key_change = Some((id, String::new()));
                }
                "addon" if s.running.is_empty() => {
                    let item = data
                        .addons
                        .iter()
                        .find(|a| a.id == id)
                        .ok_or("扩展已移除")?;
                    Uuid::parse_str(&item.id).map_err(|_| "无效的安装目录")?;
                    data.addons.retain(|a| a.id != id);
                    for a in &mut data.agents {
                        a.addons.retain(|e| e != &id)
                    }
                    remove_package = Some(id);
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
        let active: Vec<_> = s
            .saved
            .data
            .agents
            .iter()
            .map(|a| (a.id.clone(), a.model.clone()))
            .collect();
        s.channels.retain(|key, c| {
            let keep = active.contains(key);
            if !keep {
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
        if let Some(id) = remove_package {
            s.config.remove(&id);
            fs::remove_dir_all(self.root.join("packages").join(id))
                .map_err(|_| "已解除绑定，但无法清理安装目录")?;
        }
        Ok(())
    }
    pub async fn dispatch(self: &Arc<Self>, request: Request) -> Result<Value> {
        match request {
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
            Request::ProbeMcp { entry } => return Ok(json!(self.market.discover(&entry).await?)),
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
                ref agent,
                ref id,
                enable: true,
            } => {
                // Resolve the real tool registrations before enabling a package.
                let (addon, config) = {
                    let s = self.lock()?;
                    let addon = s
                        .saved
                        .data
                        .addons
                        .iter()
                        .find(|a| &a.id == id)
                        .cloned()
                        .ok_or("找不到扩展")?;
                    (addon, s.config.get(id).cloned().unwrap_or(json!({})))
                };
                let tools = Toolbox::load(&self.market, &[(addon, config)], agent, "").await?;
                let names = tools
                    .descriptors
                    .into_iter()
                    .map(|t| t.name)
                    .filter(|name| name != "read_skill_file")
                    .collect::<Vec<_>>();
                if !names.is_empty() {
                    let mut s = self.lock()?;
                    if let Some(item) = s.saved.data.addons.iter_mut().find(|a| &a.id == id) {
                        item.tools = names;
                    }
                }
                self.change(request)?;
            }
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
                    .map(|a| a.id.clone());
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
        let peers = s.peers(&a, &plan, &origin)?;
        let delivery = if plan.deliver {
            Some(s.destination(&a, &origin)?)
        } else {
            None
        };
        let incoming = matches!(origin, Origin::Incoming(..));
        let worker = if incoming {
            None
        } else {
            s.worker(&self.root, &m.id)?
        };
        let desk = if incoming {
            Desk::default()
        } else {
            s.saved
                .data
                .desk(&agent, &m.id)
                .cloned()
                .unwrap_or_default()
        };
        let fresh = room.is_empty();
        if fresh {
            room = Uuid::new_v4().to_string();
        }
        let history = if fresh {
            vec![]
        } else {
            s.saved
                .data
                .rooms
                .iter()
                .find(|r| r.id == room && r.agent == agent)
                .ok_or("会话和智能体不匹配")?
                .turns
                .clone()
        };
        let packages = s
            .saved
            .data
            .addons
            .iter()
            .filter(|x| !incoming && a.addons.contains(&x.id))
            .map(|x| (x.clone(), s.config.get(&x.id).cloned().unwrap_or(json!({}))))
            .collect();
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
                entry.claim(&room, jobs::now());
            }
            data.rooms.insert(
                0,
                Room {
                    id: room.clone(),
                    agent: agent.clone(),
                    title: text.chars().take(30).collect(),
                    turns: vec![],
                },
            );
            self.commit(&mut s, data)?;
        }
        let (session, mut job) =
            Session::create(a, m, key, packages, history, text, self.market.clone());
        job.desk = desk;
        if !incoming {
            job.desk.history(&s.saved.data, &room);
        }
        job.peers = peers;
        job.interactive = matches!(origin, Origin::Manual(_) | Origin::Chat);
        job.evolution = worker.map(|w| (w, room.clone()));
        if !incoming {
            job.learning = s.saved.learning.entry(agent.clone()).or_default().begin();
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
                if turn.error.is_empty() {
                    send = delivery.map(|c| (c, turn.answer.clone()));
                }
                let mut previous = None;
                if let Some(task) = job.learning.take()
                    && let Some(profile) = s.saved.learning.get_mut(&agent)
                {
                    previous = Some(profile.clone());
                    profile.finish(task, &mut turn);
                }
                if let Some(r) = s.saved.data.rooms.iter_mut().find(|r| r.id == id) {
                    r.turns.push(turn);
                }
                if let Err(e) = host.store(&s.saved) {
                    send = None;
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
                }
                s.running.remove(&id);
            }
            if let Some((channel, text)) = send {
                host.deliver(channel, &text).await;
            }
        });
        Ok(json!(room))
    }
}
