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
mod dispatch;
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
mod session;
mod settings;
mod skills;
mod vault;
use crate::evolution::WeightTarget;
use crate::extensions::{AddonScripts, McpConnections, McpTool, SkillScripts};
use crate::runtime::ModelConnection;
use history::{ConversationEdit, LibraryConfig};
use xihe_scheduler::{CalendarTime, ClaimSchedule, ScheduleCondition, WatchCondition};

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
use session::StartConversation;
use settings::ChangeSettings;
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
    runtime: String,
    metrics: Mutex<Option<(u64, Vec<SkillStats>)>>,
    streams: tokio::sync::OnceCell<crate::artifacts::Streams>,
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
    async fn artifact_url(&self, room: String, id: String) -> Result<String> {
        use crate::artifacts::{ArtifactStorage, Store, Streams};
        if !self.lock()?.saved.data.rooms.iter().any(|r| r.id == room) {
            return Err("会话已移除".into());
        }
        let store = Store::new(&self.root, &room);
        store.open(&id)?;
        let streams = self.streams.get_or_try_init(Streams::start).await?;
        Ok(streams.url(store, id))
    }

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
            runtime: Uuid::new_v4().to_string(),
            metrics: Mutex::default(),
            streams: Default::default(),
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

    #[cfg(test)]
    fn snapshot(&self) -> Result<Value> {
        self.snapshot_for(None)
    }

    fn snapshot_for(&self, focus: Option<&str>) -> Result<Value> {
        let s = self.skill_state()?;
        let revision = self.version();
        let learning: HashMap<_, _> = s
            .saved
            .learning
            .iter()
            .map(|(id, p)| (id.clone(), p.summary()))
            .collect();
        let digests = if focus.is_some() {
            s.saved.data.digests(&learning)
        } else {
            Default::default()
        };
        let (data, archived) = self.visible(&s.saved.data, focus)?;
        let (grants, deliveries) = self.mail_snapshot()?;
        let pending_mail = self.mail()?.pending_events([])?;
        let snapshot = Snapshot {
            runtime: self.runtime.clone(),
            digests,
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
            learning,
        };
        drop(s);
        Ok(json!(snapshot))
    }
}
