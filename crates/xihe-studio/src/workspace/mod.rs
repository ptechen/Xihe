pub(crate) use file_tools::{FileApproval, FileDecision, FileTools, UseFiles};
use xihe_sqlite::DispatchStore as _;
use xihe_sqlite::library::PendingDeliveries as _;
mod automation;
mod board;
mod channels;
mod conditions;
mod delegation;
pub(crate) use delegation::{Delegation, Recruit};
mod devices;
mod directories;
mod documents;
mod evaluation;
mod evolution;
mod file_tools;
mod history;
mod jobs;
mod knowledge;
mod mail;
pub(crate) mod maintenance;
mod ranking;
mod remote;
mod skills;
mod vault;
use crate::evolution::WeightTarget;
use crate::extensions::{AddonScripts, McpConnections, McpTool, SkillScripts};
use crate::runtime::ModelConnection;
use conditions::{ScheduleCondition, WatchCondition};
use history::{ConversationEdit, LibraryConfig};
use jobs::{CalendarTime, ClaimSchedule};
use knowledge::{DeskEdit, DeskLookup, KnowledgeEdit};
pub(crate) use ranking::DeskSearch;
#[cfg(test)]
use skills::RecallNotes;
use skills::{BoundPackages, SkillConflicts, SkillFolders, SkillMetrics};
pub use vault::Vault;
#[cfg(test)]
mod validation;
use crate::extensions::skills::InstalledSkills;
use crate::{
    Result,
    evolution::{LocalEvolution, TrainingTarget, Worker},
    extensions::{ExtensionIcons, LocalPackages, Market, Packages, Toolbox},
    learning::{DesktopLearning, Profile},
    runtime::{History, Inference, ManualGrants, Session},
    shared::*,
};
use directories::{AgentDirectories, SaveAgent};
use documents::{AgentDocuments, AgentSetup, RoleDocuments};
use file_tools::WorkspaceProfiles;
use jobs::{LegacyBindings, Origin};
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
use xihe_channels::{Channel, ChannelSender};

// The v1 import/export format and in-memory domain model.
#[derive(Clone, Default, Serialize, Deserialize)]
struct LibraryFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extension_grants: Option<HashMap<String, std::collections::BTreeMap<String, AddonBinding>>>,
    #[serde(default)]
    pinned_schedules: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    room_refs: Vec<String>,
    #[serde(flatten)]
    data: Library,
    #[serde(default)]
    learning: HashMap<String, Profile>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    previous_addons: HashMap<String, Addon>,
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
    manual_grants: HashMap<String, ManualGrants>,
    workers: HashMap<String, Arc<Worker>>,
}
// Keep this guard last in Workspace so the database closes before we unlock.
struct WorkspaceLock(fs::File);

impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        // A concurrent tool launch can momentarily inherit a duplicate handle.
        // Closing our copy alone would leave the lock held until exec.
        let _ = self.0.unlock();
    }
}

/// Single writer and scheduler for a studio directory.
pub struct Workspace {
    vault: Box<dyn Vault>,
    root: PathBuf,
    state: Mutex<State>,
    db: Mutex<xihe_sqlite::Store>,
    library: Mutex<xihe_sqlite::library::LibraryStore>,
    revision: std::sync::atomic::AtomicU64,
    hook: Mutex<Option<tokio::task::JoinHandle<()>>>,
    devices: Mutex<devices::Hub>,
    market: Market,
    lifecycle: tokio::sync::Mutex<()>,
    // Hold ownership across conversion, dispatch recovery and all writes.
    _ownership: WorkspaceLock,
}

impl Workspace {
    /// Open a workspace without a persistent system credential store.
    pub fn open(root: PathBuf) -> Result<Self> {
        Self::with_vault(root, vault::Unavailable)
    }

    /// Acquire exclusive ownership and recover storage with the host's credential store.
    pub fn with_vault(root: PathBuf, vault: impl Vault + 'static) -> Result<Self> {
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
        let ownership = WorkspaceLock(ownership);
        fs::create_dir_all(root.join("packages")).map_err(|e| e.to_string())?;
        let (existing, mut saved, fresh) = if let Some((db, saved)) = history::read_existing(&root)?
        {
            (Some(db), saved, false)
        } else {
            let path = root.join("library.json");
            if path.is_symlink() {
                return Err("旧资料库路径无效".into());
            }
            match fs::read(&path) {
                Ok(raw) => {
                    let mut saved =
                        LibraryFile::decode(&raw).map_err(|_| "工作空间文件损坏，已停止写入")?;
                    if !saved.room_refs.is_empty() {
                        let archive = root.join("dispatch.sqlite");
                        if archive.is_symlink() {
                            return Err("会话库路径无效".into());
                        }
                        let reader = xihe_sqlite::Store::read_only(archive)
                            .map_err(|_| "会话库不完整，请恢复配套的 dispatch.sqlite")?;
                        saved.load_rooms(&reader)?;
                    }
                    history::backup_legacy(&root, &saved)?;
                    (None, saved, false)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
                    None,
                    LibraryFile {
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
                    true,
                ),
                Err(e) => return Err(e.to_string()),
            }
        };
        let legacy_profiles = saved
            .data
            .agents
            .iter()
            .filter(|a| a.legacy_prompt.is_some())
            .map(|a| a.id.clone())
            .collect::<Vec<_>>();
        let mut migrated = saved.data.prepare_directories(&root)?;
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
        let library = match existing {
            Some(db) => db,
            None => {
                let db = history::install(&root, &saved)?;
                for room in saved
                    .data
                    .rooms
                    .iter_mut()
                    .skip(50)
                    .filter(|r| r.task.is_none())
                {
                    room.last_sent_at = room.last_sent_at();
                    room.last_mode = room.last_mode();
                    room.turns = Vec::new();
                }
                db
            }
        };
        let db = Self::open_mail(&root)?;
        library
            .transfer_deliveries(&db)
            .map_err(|e| e.to_string())?;
        let workspace = Self {
            vault: Box::new(vault),
            library: Mutex::new(library),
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
        workspace.init_folders()?;
        migrated |= workspace.migrate_pinned_bindings()?;
        if migrated {
            workspace.store(&workspace.lock()?.saved)?
        }
        workspace.refresh_profiles(&legacy_profiles)?;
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

    fn snapshot(&self) -> Result<Value> {
        let s = self.skill_state()?;
        let revision = self.version();
        let (data, archived) = self.visible(&s.saved.data)?;
        let (grants, deliveries) = self.mail_snapshot()?;
        let pending_mail = self.mail()?.pending_events([])?;
        Ok(json!(Snapshot {
            pending_mail,
            grants,
            deliveries,
            revision,
            remembered: self.remembered()?,
            desktop: cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            )),
            detached: cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            )),
            board_commands: board::command_names(),
            identities: s
                .saved
                .data
                .agents
                .iter()
                .filter_map(|agent| {
                    let text = self.files(agent).ok()?.introduction(&agent.name).ok()?;
                    (!text.is_empty()).then(|| (agent.id.clone(), text))
                })
                .collect(),
            skill_folders: data
                .agents
                .iter()
                .map(|a| (a.id.clone(), a.skill_folders.clone()))
                .collect(),
            skill_menu: s.saved.skill_menu(),
            skill_stats: self.skill_stats()?,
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
    /// Handle a trusted local request. Remote payloads must go through their own authorization paths.
    pub async fn dispatch(self: &Arc<Self>, request: Request) -> Result<Value> {
        match request {
            Request::TestPush { peer } => {
                self.test_push(&peer).await?;
                return Ok(Value::Null);
            }
            Request::WechatBind { code, pin } => return Channel::wechat_bind(&code, &pin).await,
            Request::ExtractDocument { name, data } => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                use xihe_documents::{DocumentText, Import};
                if data.len() > 8 * 1024 * 1024 || name.len() > 512 {
                    return Err("文件过大".into());
                }
                let text = tokio::task::spawn_blocking(move || {
                    let bytes = STANDARD
                        .decode(data)
                        .map_err(|_| "无法解析文档，请检查格式、密码或文本内容")?;
                    Import {
                        name: &name,
                        data: &bytes,
                    }
                    .extract()
                    .map(|output| output.text)
                })
                .await
                .map_err(|_| "文档解析失败")??;
                return Ok(json!(text));
            }
            Request::RoomPage { ids } => {
                if ids.len() > 50 {
                    return Err("每次最多读取 50 个会话".into());
                }
                let s = self.lock()?;
                return Ok(json!(self.page(&s.saved.data.rooms, &ids)?));
            }
            Request::SearchRooms { query } => {
                return Ok(json!(
                    self.library()?.search(&query).map_err(|e| e.to_string())?
                ));
            }
            Request::Changes { revision } if revision == self.version() => {
                // A file manager can change skills without notifying the host.
                drop(self.skill_state()?);
                if revision == self.version() {
                    return Ok(Value::Null);
                }
            }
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
            Request::ToggleWorkspaceSkill {
                agent,
                folder,
                enable,
            } => self.toggle_folder(&agent, &folder, enable)?,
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
            Request::Growth { model } => {
                return self
                    .lock()?
                    .task_board(&self.board_root()?, &model, &self.market)?
                    .growth()
                    .map_err(|e| e.to_string());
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
            Request::DecideMcp {
                room,
                id,
                allow,
                remember,
            } => {
                self.lock()?
                    .running
                    .get(&room)
                    .ok_or("请求已结束")?
                    .decide(&id, allow, remember)?;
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
            Request::Load => self.refresh_profiles(&[])?,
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
                mode,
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
                    Origin::Vision(content.image, mode),
                );
            }
            Request::Send {
                agent,
                room,
                text,
                mode,
            } => {
                return self.start(
                    agent,
                    room,
                    Plan {
                        text,
                        ..Default::default()
                    },
                    Origin::Chat(mode),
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
            let memory = !s
                .saved
                .learning
                .get(&agent)
                .is_some_and(|p| p.summary().paused);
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
        let host = self.clone();
        let id = room.clone();
        tokio::spawn(async move {
            let sent_at = jobs::now();
            let mut turn = job.run().await;
            turn.sent_at = Some(sent_at);
            let mut send = None;
            let mut persisted = false;
            if let Ok(mut s) = host.lock() {
                let mut delivery = delivery;
                if turn.review_last
                    && let Some(c) = &delivery
                {
                    // Only a PASS completes the last branch. Reserve under the same
                    // lock as disconnect so a cancelled channel cannot be recreated.
                    if c.is_disconnected()
                        || turn
                            .consulted
                            .last()
                            .is_none_or(|b| b.status != BranchStatus::Completed)
                    {
                        delivery = None;
                    } else if let Err(error) = host.prepare_delivery(c, &id) {
                        turn.error = error;
                        delivery = None;
                    }
                }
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
                let event = if let Origin::Incoming(_, _, event) = &origin {
                    Some(event.as_str())
                } else {
                    None
                };
                let delivery_id = send
                    .as_ref()
                    .map(|(c, _)| event.map_or_else(|| id.clone(), |e| format!("{}:{e}", c.id)));
                let intent = send
                    .as_ref()
                    .zip(delivery_id.as_deref())
                    .filter(|((c, _), _)| !c.is_disconnected())
                    .map(|((c, text), key)| xihe_sqlite::library::Delivery {
                        id: key,
                        route: &c.id,
                        room: &id,
                        service: &c.info.service,
                        event,
                        body: text,
                        created: jobs::now(),
                    });
                if let Err(e) = host.persist(&s.saved, None, None, intent.as_ref()) {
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
                } else {
                    persisted = true;
                    if success && let Some(first) = bootstrap {
                        first.finish();
                    }
                }
                s.running.remove(&id);
            }
            if let Some((channel, text)) = send {
                let event = if let Origin::Incoming(_, _, event) = &origin {
                    Some(event.as_str())
                } else {
                    None
                };
                let queued = if persisted {
                    host.forward_deliveries()
                } else {
                    host.queue_answer(&channel, &id, event, &text)
                };
                if let Err(e) = queued {
                    host.channel_status(&channel, &e);
                }
            }
        });
        Ok(json!(room))
    }
}
