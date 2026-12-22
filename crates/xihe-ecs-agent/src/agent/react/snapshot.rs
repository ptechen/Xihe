//! 帧边界与有副作用的工具执行前保存任务状态。数据库含对话、工具结果及记忆，应与原始数据同等保护。
use super::*;
use crate::World;
use crate::agent::replay::JournalData;
use crate::agent_learning::{EvolutionManifest, MetaRouter};
use crate::agent_memory::{Embedder, HashingEmbedder, InMemoryStore, MemoryRecord, SearchOptions};
use crate::ecs_schedule::SystemError;
use crate::effects::{EffectBarrier, EffectSink};
use crate::sql_worker::DatabaseWorker;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{any::Any, collections::HashSet, path::Path, time::SystemTime};
use tokio::sync::{Mutex, OwnedRwLockWriteGuard, RwLock};

// 恢复时还不知道将接管工作的 ReAct 系统名。
pub(super) const RESTORED_OWNER: &str =
    concat!(env!("CARGO_CRATE_NAME"), "::checkpoint::restored_agents");

fn error(message: impl Display) -> SystemError {
    SystemError::new("checkpoint", message.to_string())
}

#[derive(Serialize, Deserialize)]
struct SavedAgent {
    entity: Entity,
    private_service: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    learning: Option<Learning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<crate::WorkerProfile>,
    // 弱引用不能跨进程，但已知不存在的调用不能因为重启而获得执行资格。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unavailable_tools: Vec<String>,
    #[serde(with = "ReactAgent")]
    agent: ReactAgent,
}

#[derive(Serialize, Deserialize)]
struct SavedMemory {
    records: Vec<MemoryRecord>,
    name: String,
    dimensions: usize,
    options: SearchOptions,
    next_id: u64,
    embedder: Option<String>,
    hashing: Option<HashingEmbedder>,
}

impl SavedMemory {
    async fn capture(service: MemoryService) -> Self {
        let store = service.store().as_ref();
        let records = store.snapshot().await;
        let memory = (store as &dyn Any).downcast_ref::<InMemoryStore>();
        let embedder = store.embedder();
        Self {
            name: service.id(),
            dimensions: memory
                .map(InMemoryStore::dimensions)
                .or_else(|| embedder.map(Embedder::dimensions))
                .or_else(|| records.first().map(|r| r.embedding.dimensions()))
                .unwrap_or_default(),
            options: memory.map(InMemoryStore::options).unwrap_or_default(),
            next_id: memory.map(InMemoryStore::next_id).unwrap_or(1),
            embedder: embedder.map(|e| e.id().to_owned()),
            hashing: embedder
                .and_then(|e| (e as &dyn Any).downcast_ref::<HashingEmbedder>())
                .cloned(),
            records,
        }
    }

    // serde_json 会把非有限浮点数写成 null。必须在替换有效槽位之前拒绝这些值。
    fn validate(&mut self) -> SysResult {
        if !self.options.mmf_lambda.is_finite()
            || !self.options.unowned_penalty.is_finite()
            || self
                .hashing
                .as_ref()
                .is_some_and(|h| !h.has_finite_weights())
        {
            return Err(error("non-finite memory configuration"));
        }
        let mut ids = HashSet::new();
        for record in &self.records {
            if !record.salience.is_finite() || record.embedding.0.iter().any(|v| !v.is_finite()) {
                return Err(error(format!(
                    "non-finite value in memory record {}",
                    record.id
                )));
            }
            if record.id == 0
                || !ids.insert(record.id)
                || (self.dimensions != 0 && record.embedding.dimensions() != self.dimensions)
            {
                return Err(error("invalid memory ID or dimensions"));
            }
            self.next_id = self.next_id.max(record.id.saturating_add(1));
        }
        if self.next_id == 0 || self.next_id == u64::MAX {
            return Err(error("invalid next memory ID"));
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        supplied: Option<Arc<dyn Embedder>>,
    ) -> SysResult<Option<Arc<dyn Embedder>>> {
        self.validate()?;
        let Some(id) = &self.embedder else {
            return Ok(None);
        };
        let encoder = self
            .hashing
            .take()
            .map(|h| Arc::new(h) as Arc<dyn Embedder>)
            .or(supplied)
            .ok_or_else(|| error(format!("bind embedder {id} before restoring")))?;
        if encoder.id() != id || encoder.dimensions() != self.dimensions {
            return Err(error("incompatible memory embedder"));
        }
        Ok(Some(encoder))
    }
}

#[derive(Serialize, Deserialize)]
struct State {
    saved_at: SystemTime,
    agents: Vec<SavedAgent>,
    graph: Option<TaskGraph>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agenda: Option<crate::Agenda>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exchange: Option<crate::TeamExchange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    router: Option<MetaRouter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    releases: Option<EvolutionManifest>,
    #[serde(default)]
    graph_runs: Option<u64>,
    journal: Option<JournalData>,
    memory: Option<SavedMemory>,
}

impl State {
    // 在替换可用快照之前执行与恢复时相同的检查。
    fn validate_agents(&self) -> SysResult<HashMap<String, (Entity, u64)>> {
        let mut entities = HashSet::new();
        let mut workers = HashMap::new();
        for saved in &self.agents {
            let agent = &saved.agent;
            if workers
                .insert(agent.name.clone(), (saved.entity, agent.task_id))
                .is_some()
            {
                return Err(error("duplicate agent name"));
            }
            if !entities.insert(saved.entity)
                || (agent.status == AgentStatus::AwaitingApproval) != agent.awaiting.is_some()
                || agent
                    .awaiting()
                    .is_some_and(|req| req.agent != saved.entity)
                || (agent.awaiting.is_none()
                    && (!agent.deferred_input.is_empty() || agent.decision.is_some()))
            {
                return Err(error("invalid agent or approval identity"));
            }
        }
        Ok(workers)
    }
}

// 仅借用检查点需要的列，释放视图后再执行异步存储读取与 SQLite 写入。
static CHECKPOINT_READS: LazyLock<Access> = LazyLock::new(|| {
    Access::read_component::<ReactAgent>()
        .and_read_component::<Learning>()
        .and_read_component::<crate::WorkerProfile>()
        .and_read_resource::<TaskGraph>()
        .and_read_resource::<crate::Agenda>()
        .and_read_resource::<crate::TeamExchange>()
        .and_read_resource::<MetaRouter>()
        .and_read_resource::<EvolutionManifest>()
        .and_read_resource::<Work>()
        .and_read_resource::<MemoryService>()
        .and_read_resource::<Journal>()
});

struct Capture {
    state: State,
    memory: Option<MemoryService>,
}

impl Capture {
    fn new(world: &World) -> Self {
        let agents = world
            .query::<(Entity, &ReactAgent)>()
            .map(|(entity, current)| {
                let mut agent = current.clone();
                agent.previous_elapsed = current.elapsed();
                SavedAgent {
                    entity,
                    private_service: agent.service.take().is_some(),
                    learning: world.get::<Learning>(entity).cloned(),
                    profile: world.get::<crate::WorkerProfile>(entity).cloned(),
                    unavailable_tools: agent
                        .awaiting
                        .iter()
                        .flat_map(|pending| {
                            pending
                                .request
                                .remaining
                                .iter()
                                .filter(|call| matches!(pending.tools.get(&call.name), Some(None)))
                                .map(|call| call.name.clone())
                        })
                        .collect(),
                    agent,
                }
            })
            .collect();
        Self {
            state: State {
                saved_at: SystemTime::now(),
                agents,
                graph: world.resource::<TaskGraph>().cloned(),
                agenda: world.resource::<crate::Agenda>().cloned(),
                exchange: world.resource::<crate::TeamExchange>().cloned(),
                router: world.resource::<MetaRouter>().map(MetaRouter::saved_scores),
                releases: world.resource::<EvolutionManifest>().cloned(),
                graph_runs: world.resource::<Work>().map(|work| work.next_run),
                // 在同一个组件读视图中冻结日志，避免异步读取记忆期间其他任务先完成写回。
                journal: world.resource::<Journal>().map(|journal| {
                    journal.checkpoint_data(|entity, task_id| {
                        world.get::<ReactAgent>(entity).is_some_and(|agent| {
                            agent.task_id == task_id
                                && agent.status == AgentStatus::Working
                                && !agent.effect_pending
                        })
                    })
                }),
                memory: None,
            },
            memory: MemoryService::from_world(world),
        }
    }
}

// 索引只对应最近一次成功提交或恢复的快照，不跨进程复用运行时任务 ID。
type Assignments = HashMap<TaskKey, String>;
enum Storage {
    Local(DatabaseWorker),
    #[cfg(feature = "postgres")]
    Shared(crate::agent_cluster::RemoteSlot),
}
mod protection;
use protection::Protection;

struct Slot {
    protection: Protection,
    // 只有需要从共享 World 采集的操作排队。避免多个等待者互相让出数据库许可。
    capture_gate: Mutex<()>,
    assignments: Arc<RwLock<Assignments>>,
    storage: Storage,
    name: String,
}

#[async_trait::async_trait]
impl EffectSink for Slot {
    #[cfg(feature = "cluster")]
    async fn prepare_dispatch(&self, world: &crate::WorldHandle) -> SysResult {
        let (db, view) = self.lock_for_capture(world).await;
        let capture = Capture::new(&view);
        drop(view);
        self.write(db, capture).await
    }
    async fn record(&self, world: &crate::WorldHandle, entity: Entity, task_id: u64) -> SysResult {
        let db = self.assignments.read().await;
        let task = TaskKey {
            entity,
            id: task_id,
        };
        if let Some(name) = db.get(&task).cloned() {
            #[cfg(feature = "postgres")]
            if let Storage::Shared(remote) = &self.storage {
                // 保留任务索引直到意图写入成功，防止同时发生的快照替换该索引。
                return remote.mark(&self.name, &name).await;
            }
            let ack = self.mark(name);
            drop(db);
            return ack.await;
        }
        drop(db);
        let (db, view) = self.lock_for_capture(world).await;
        // 等待期间，其他写入可能已为同批任务建立了快照。
        if let Some(name) = db.get(&task).cloned() {
            drop(view);
            #[cfg(feature = "postgres")]
            if let Storage::Shared(remote) = &self.storage {
                // 保留任务索引直到意图写入成功，防止同时发生的快照替换该索引。
                return remote.mark(&self.name, &name).await;
            }
            let ack = self.mark(name);
            drop(db);
            return ack.await;
        }
        // 任务第一次出现，旧快照不能确定它与任务图、审批或实体的关系。
        let capture = Capture::new(&view);
        drop(view);
        if !capture.state.agents.iter().any(|saved| {
            saved.entity == entity && saved.agent.task_id == task_id && saved.agent.effect_pending
        }) {
            return Err(error("tool intent no longer current"));
        }
        self.write(db, capture).await
    }
}

impl Slot {
    fn local(&self) -> &DatabaseWorker {
        match &self.storage {
            Storage::Local(db) => db,
            #[cfg(feature = "postgres")]
            Storage::Shared(_) => unreachable!("local checkpoint operation"),
        }
    }

    // 同一快照内只需标记一次。直到结果与新快照一起提交，恢复时都要按中断处理。
    fn mark(&self, name: String) -> impl Future<Output = SysResult> + Send {
        let slot = self.name.clone();
        self.local().submit(move |connection| {
            connection
                .execute(
                    "INSERT INTO xihe_effects(slot,agent) VALUES (?1,?2)
                     ON CONFLICT(slot,agent) DO NOTHING",
                    params![slot, name],
                )
                .map_err(error)?;
            Ok(())
        })
    }

    // 手动保存的调用者可能已经持有 World 读守卫。始终先取得视图，再锁定槽位。
    // 若槽位正忙，先归还视图再等待。只有同时持有两者时才采集，防止旧快照覆盖新状态。
    async fn lock_for_capture(
        &self,
        world: &crate::WorldHandle,
    ) -> (OwnedRwLockWriteGuard<Assignments>, crate::WorldView) {
        let _gate = self.capture_gate.lock().await;
        loop {
            let view = world.view(&CHECKPOINT_READS).await;
            if let Ok(db) = self.assignments.clone().try_write_owned() {
                return (db, view);
            }
            drop(view);
            drop(self.assignments.write().await);
        }
    }

    async fn write(
        &self,
        mut assignments: OwnedRwLockWriteGuard<Assignments>,
        mut capture: Capture,
    ) -> SysResult {
        if let Some(memory) = capture.memory {
            capture.state.memory = Some(SavedMemory::capture(memory).await);
        }
        let slot = self.name.clone();
        let protection = self.protection.clone();
        let binding = slot.clone();
        let encode = move || -> SysResult<(Vec<u8>, Assignments)> {
            let mut state = capture.state;
            if let Some(graph) = &state.graph {
                graph.validate()?;
            }
            state.validate_agents()?;
            let mut tasks = HashMap::new();
            for saved in &state.agents {
                if saved.agent.status.is_open() && saved.agent.status != AgentStatus::Idle {
                    let key = TaskKey {
                        entity: saved.entity,
                        id: saved.agent.task_id,
                    };
                    tasks.insert(key, saved.agent.name.clone());
                }
            }
            if let Some(memory) = &mut state.memory {
                memory.validate()?;
            }
            let payload = serde_json::to_vec(&state).map_err(error)?;
            drop(state);
            // 单独可解析的回答或工具参数嵌入快照后可能超出反序列化深度上限。
            // 以恢复使用的类型和限制验证完整载荷，不覆盖上一个可恢复的槽位。
            serde_json::from_slice::<State>(&payload).map_err(error)?;
            Ok((protection.seal(&binding, payload)?, tasks))
        };
        #[cfg(feature = "postgres")]
        if let Storage::Shared(remote) = &self.storage {
            let (payload, tasks) = tokio::task::spawn_blocking(encode).await.map_err(error)??;
            remote.write(&slot, payload).await?;
            *assignments = tasks;
            return Ok(());
        }
        let guard = self.protection.clone();
        self.local()
            .submit(move |connection| {
                let (payload, tasks) = encode()?;
                // 新快照含所有未结束调用的内存标记。替换快照和清除旧标记必须同生共死。
                let tx = connection.transaction().map_err(error)?;
                // 新句柄必须证明可读取已有加密槽，防止错误密钥覆写唯一的恢复点。
                let prior=tx.query_row("SELECT payload FROM xihe_checkpoints WHERE slot=?1 AND substr(payload,1,8)=?2",params![slot,protection::HEADER],|r|r.get::<_,Vec<u8>>(0)).optional().map_err(error)?;
                if let Some(prior)=prior {guard.open(&slot,prior)?;}
                tx.execute(
                    "INSERT INTO xihe_checkpoints(slot,version,payload) VALUES (?1,1,?2)
                ON CONFLICT(slot) DO UPDATE SET version=excluded.version,payload=excluded.payload",
                    params![slot, payload],
                )
                .map_err(error)?;
                tx.execute("DELETE FROM xihe_effects WHERE slot=?1", [&slot])
                    .map_err(error)?;
                tx.commit().map_err(error)?;
                *assignments = tasks;
                Ok(())
            })
            .await
    }
}

/// 兼容本地 SQLite 检查点的原有名称。
pub type SqliteCheckpoint = RuntimeCheckpoint;

/// 命名检查点。可手动保存，或作为每帧最后一个系统运行。
/// 只恢复受信任的数据库。模型客户端、工具、系统和授权决定不会写入数据库。
#[derive(Clone)]
pub struct RuntimeCheckpoint {
    slot: Arc<Slot>,
    services: HashMap<String, LlmService>,
    embedder: Option<Arc<dyn Embedder>>,
}

impl RuntimeCheckpoint {
    /// 对检查点载荷启用认证加密。创建句柄后、克隆及首次使用前设置。密钥由宿主独立保管。
    /// 已启用的读取器拒绝明文。迁移时用旧句柄恢复，再用新密钥写到新槽位。
    pub fn encrypted(mut self, key: [u8; 32]) -> SysResult<Self> {
        let slot = Arc::get_mut(&mut self.slot)
            .ok_or_else(|| error("configure encryption before cloning or installing checkpoint"))?;
        slot.protection = Protection::new(key)?;
        Ok(self)
    }

    #[cfg(feature = "postgres")]
    pub(crate) fn shared(name: String, remote: crate::agent_cluster::RemoteSlot) -> Self {
        Self {
            slot: Arc::new(Slot {
                protection: Default::default(),
                capture_gate: Mutex::new(()),
                assignments: Arc::default(),
                name,
                storage: Storage::Shared(remote),
            }),
            services: HashMap::new(),
            embedder: None,
        }
    }

    /// 创建或打开数据库。完整快照与相应的工具执行标记在同一个事务里更新。
    pub fn open(path: impl AsRef<Path>, slot: impl Into<String>) -> SysResult<Self> {
        let slot = slot.into();
        if slot.trim().is_empty() {
            return Err(error("empty checkpoint slot"));
        }
        let db = Connection::open(path).map_err(error)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS xihe_checkpoints (
                slot TEXT PRIMARY KEY, version INTEGER NOT NULL, payload BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS xihe_effects (
                slot TEXT NOT NULL REFERENCES xihe_checkpoints(slot) ON DELETE CASCADE,
                agent TEXT NOT NULL,
                PRIMARY KEY(slot,agent)
            ) WITHOUT ROWID",
        )
        .map_err(error)?;
        Ok(Self {
            slot: Arc::new(Slot {
                protection: Default::default(),
                capture_gate: Mutex::new(()),
                name: slot,
                assignments: Arc::default(),
                storage: Storage::Local(DatabaseWorker::start(db, "checkpoint")?),
            }),
            services: HashMap::new(),
            embedder: None,
        })
    }

    /// 恢复自带客户端的智能体前，按名字重新提供服务。
    pub fn bind_service(&mut self, name: impl Into<String>, service: LlmService) {
        self.services.insert(name.into(), service);
    }

    /// 恢复使用自定义嵌入器的存储时，必须重新提供同一嵌入器。
    pub fn bind_embedder(&mut self, embedder: Arc<dyn Embedder>) {
        self.embedder = Some(embedder);
    }

    /// 在两帧之间手动保存。成功后，该 World 的后续工具执行受此槽位保护。
    /// 再次手动保存到其他槽位时，保护随之切换。旧槽位作为历史快照保留。
    pub async fn save(&self, world: &World) -> SysResult {
        if world.partial_view {
            return Err(error("manual checkpoint requires a complete World"));
        }
        let db = self.slot.assignments.clone().write_owned().await;
        self.slot.write(db, Capture::new(world)).await?;
        world.checkpoint.set(Some(self.slot.clone()));
        Ok(())
    }

    /// 向未添加智能体的 World 恢复任务和记忆，返回新实体索引，并继续保护该 World。
    /// 自定义存储的快照恢复到内存。未执行的审批需重新确认，已开始但未写回的调用按中断处理。
    pub async fn restore(&self, world: &mut World) -> SysResult<HashMap<String, Entity>> {
        let mut assignments = self.slot.assignments.write().await;
        let slot = self.slot.name.clone();
        if world.query::<&ReactAgent>().next().is_some()
            || world.resource::<TaskGraph>().is_some()
            || world.resource::<crate::Agenda>().is_some()
            || world.resource::<crate::TeamExchange>().is_some()
        {
            return Err(error("restore would overwrite existing state"));
        }
        let protection = self.slot.protection.clone();
        let binding = slot.clone();
        let decode = move |bytes: Vec<u8>, mut effects: HashSet<String>| -> SysResult<State> {
            let plain = protection.open(&binding, bytes)?;
            let mut state: State = serde_json::from_slice(&plain).map_err(error)?;
            for saved in &mut state.agents {
                if effects.remove(&saved.agent.name) {
                    if !saved.agent.status.is_open() || saved.agent.status == AgentStatus::Idle {
                        return Err(error("tool intent references an inactive task"));
                    }
                    saved.agent.effect_pending = true;
                }
            }
            if !effects.is_empty() {
                return Err(error("tool intent references a missing agent"));
            }
            Ok(state)
        };
        #[cfg(feature = "postgres")]
        let mut takeover = None;
        let mut state = match &self.slot.storage {
            #[cfg(feature = "postgres")]
            Storage::Shared(remote) => {
                let (bytes, effects, revision) = remote.load(&slot).await?;
                takeover = Some((remote, revision));
                tokio::task::spawn_blocking(move || decode(bytes, effects))
                    .await
                    .map_err(error)??
            }
            Storage::Local(worker) => {
                let slot = slot.clone();
                worker
                    .submit(move |connection| {
                        // 两次读取使用同一个数据库快照，避免读到新旧两代数据的组合。
                        let tx = connection.transaction().map_err(error)?;
                        let (version, bytes): (i64, Vec<u8>) = tx
                            .query_row(
                                "SELECT version,payload FROM xihe_checkpoints WHERE slot=?1",
                                [&slot],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .map_err(error)?;
                        if version != 1 {
                            return Err(error("unsupported checkpoint version"));
                        }
                        let effects = tx
                            .prepare("SELECT agent FROM xihe_effects WHERE slot=?1")
                            .map_err(error)?
                            .query_map([&slot], |row| row.get::<_, String>(0))
                            .map_err(error)?
                            .collect::<Result<HashSet<_>, _>>()
                            .map_err(error)?;
                        tx.commit().map_err(error)?;
                        decode(bytes, effects)
                    })
                    .await?
            }
        };

        if (state.journal.is_some() && world.resource::<Journal>().is_some())
            || (state.memory.is_some() && world.resource::<MemoryService>().is_some())
            || (state.router.is_some() && world.resource::<MetaRouter>().is_some())
            || (state.releases.is_some() && world.resource::<EvolutionManifest>().is_some())
        {
            return Err(error("restore would overwrite existing state"));
        }
        if let Some(graph) = &state.graph {
            graph.validate()?;
        }
        let encoder = match &mut state.memory {
            Some(memory) => memory.prepare(self.embedder.clone())?,
            None => None,
        };
        let saved_workers = state.validate_agents()?;
        let unverified = state
            .graph
            .as_mut()
            .map(|graph| graph.stop_unverified(&saved_workers))
            .unwrap_or_default();
        let journal = state.journal.map(Journal::from_data);
        let gap = state.saved_at.elapsed().unwrap_or_default();
        for saved in &mut state.agents {
            let agent = &mut saved.agent;
            let old_task = agent.task_id;
            agent.task_id = next_task_id();
            if let Some(learning) = &mut saved.learning {
                learning.remap(old_task, agent.task_id);
            }
            if saved.private_service {
                agent.service = Some(self.services.get(&agent.name).cloned().ok_or_else(|| {
                    error(format!("bind service for {} before restoring", agent.name))
                })?);
            }
            if agent.effect_pending && agent.status.is_open() {
                // 审批决定不持久化。已经开始的调用既不能重新批准，也不能等待丢失的决定。
                agent.discard_pending(journal.as_ref());
                agent.fail(&interrupted_tool());
            } else if unverified.contains(&saved.entity)
                && matches!(
                    agent.status,
                    AgentStatus::Working | AgentStatus::AwaitingApproval
                )
            {
                agent.discard_pending(journal.as_ref());
                agent.fail_with("unverified assignment in checkpoint");
            } else if agent.status.is_open() && agent.status != AgentStatus::Idle {
                agent.previous_elapsed = agent.previous_elapsed.saturating_add(gap);
                agent.started = Some(Instant::now());
            }
        }
        #[cfg(feature = "postgres")]
        if let Some((remote, version)) = takeover {
            remote.take(&slot, version).await?
        }
        // 自此没有可失败的操作或 await，读取错误及取消不会留下部分恢复的世界。
        let mut index = HashMap::new();
        let mut remap = HashMap::new();
        let mut busy = false;
        assignments.clear();
        for saved in state.agents {
            let mut agent = saved.agent;
            let entity = world.spawn();
            index.insert(agent.name.clone(), entity);
            remap.insert(saved.entity, entity);
            if let Some(pending) = &mut agent.awaiting {
                pending.request.agent = entity;
                pending.tools = Arc::new(
                    saved
                        .unavailable_tools
                        .into_iter()
                        .map(|name| (name, None))
                        .collect(),
                );
                pending.bind_if_missing(world.resource::<ToolRegistry>());
            }
            busy |= agent.awaits_model();
            if agent.status.is_open() && agent.status != AgentStatus::Idle {
                assignments.insert(
                    TaskKey {
                        entity,
                        id: agent.task_id,
                    },
                    agent.name.clone(),
                );
            }
            if let Some(profile) = saved.profile {
                world.insert(entity, profile);
            }
            if let Some(learning) = saved.learning {
                world.insert(entity, learning);
            }
            world.insert(entity, agent);
        }
        if let Some(saved) = state.graph_runs {
            let work = Work::ensure(world);
            work.next_run = work.next_run.max(saved);
        }
        if let Some(graph) = &mut state.graph {
            graph.remap_workers(world, &remap, &saved_workers);
        }
        if let Some(mut memory) = state.memory {
            for record in &mut memory.records {
                if let Some(old) = record.owner {
                    // 已回收的子智能体仍拥有私有记忆，不能把它们变成公共记录。
                    record.owner = Some(*remap.entry(old).or_insert_with(|| {
                        let retired = world.spawn();
                        world.despawn(retired);
                        retired
                    }));
                }
            }
            let store = InMemoryStore::from_records(
                memory.dimensions,
                encoder,
                memory.records,
                memory.next_id,
            )
            .with_name(memory.name)
            .with_options(memory.options);
            world.insert_resource(MemoryService::new(store));
        }
        if let Some(journal) = journal {
            world.insert_resource(journal);
        }
        if let Some(router) = state.router {
            world.insert_resource(router);
        }
        if let Some(releases) = state.releases {
            world.insert_resource(releases);
        }
        if let Some(agenda) = state.agenda {
            world.insert_resource(agenda);
        }
        if let Some(exchange) = state.exchange {
            world.insert_resource(exchange);
        }
        if let Some(graph) = state.graph {
            let wake = graph.needs_tick(world, &index);
            Work::ensure(world).set("task_graph", wake);
            world.insert_resource(graph);
        }
        Work::ensure(world).set_owned("agents", busy, RESTORED_OWNER);
        world.checkpoint.set(Some(self.slot.clone()));
        Ok(index)
    }
}

#[async_trait::async_trait]
impl System for RuntimeCheckpoint {
    fn name(&self) -> &str {
        "checkpoint"
    }
    fn access(&self) -> Access {
        Access::exclusive()
    }
    fn effect_barrier(&self) -> Option<EffectBarrier> {
        Some(self.slot.clone())
    }

    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        // app.add_system 可把前序系统和检查点合并在同一阶段。先提交它们的延迟更改。
        ctx.apply_commands().await;
        let (db, view) = self.slot.lock_for_capture(&ctx.world).await;
        let capture = Capture::new(&view);
        drop(view);
        self.slot.write(db, capture).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldHandle;

    #[tokio::test]
    async fn dropped_checkpoint_ack_does_not_cancel_or_reorder_submitted_writes() {
        let worker =
            DatabaseWorker::start(Connection::open_in_memory().unwrap(), "checkpoint").unwrap();
        let caller = std::thread::current().id();
        drop(worker.submit(|db| {
            db.execute_batch("CREATE TABLE writes(n INTEGER); INSERT INTO writes VALUES (7);")
                .map_err(error)
        }));
        let (worker_id, value) = worker
            .submit(|db| {
                let value: i32 = db
                    .query_row("SELECT n FROM writes", [], |row| row.get(0))
                    .map_err(error)?;
                Ok((std::thread::current().id(), value))
            })
            .await
            .unwrap();
        assert_ne!(worker_id, caller);
        assert_eq!(value, 7);
    }

    #[tokio::test]
    async fn queued_world_writer_cannot_deadlock_manual_and_automatic_saves() {
        for intent in [false, true] {
            let checkpoint = SqliteCheckpoint::open(":memory:", "lock-order").unwrap();
            let mut automatic = checkpoint.clone();
            let mut world = World::new();
            let mut agent = ReactAgent::new("worker", "").ask("go");
            agent.effect_pending = intent;
            let task_id = agent.task_id();
            let entity = world.spawn_with((agent,));
            let handle = WorldHandle::new(world);
            let manual = handle.read().await;
            // 写者先排队，让自动保存或首次写入的读视图必须等到手动保存释放守卫。
            let mut writer = Box::pin(handle.write());
            assert!(futures::poll!(&mut writer).is_pending());
            let mut capture = Box::pin(async {
                if intent {
                    automatic.slot.record(&handle, entity, task_id).await
                } else {
                    automatic.run(SystemContext::new(handle.clone())).await
                }
            });
            assert!(futures::poll!(&mut capture).is_pending());
            tokio::time::timeout(Duration::from_secs(2), checkpoint.save(&manual))
                .await
                .expect("a capture waiting for World must not retain the DB slot")
                .unwrap();
            drop(manual);
            drop(writer.await);
            capture.await.unwrap();
        }
    }

    #[tokio::test]
    async fn concurrent_first_intents_share_the_new_snapshot() {
        let checkpoint = SqliteCheckpoint::open(":memory:", "first").unwrap();
        let slot = &checkpoint.slot;
        slot.local()
            .submit(|db| {
                db.execute_batch(
                    "CREATE TRIGGER no_rewrite BEFORE UPDATE ON xihe_checkpoints
             BEGIN SELECT RAISE(ABORT, 'redundant full snapshot'); END;",
                )
                .map_err(error)
            })
            .await
            .unwrap();
        let mut world = World::new();
        let jobs = ["alpha", "beta"].map(|name| {
            let mut agent = ReactAgent::new(name, "").ask("go");
            agent.effect_pending = true;
            let task = agent.task_id();
            (world.spawn_with((agent,)), task)
        });
        let handle = WorldHandle::new(world);
        let writer = handle.write().await;
        let mut intents = Box::pin(futures::future::try_join_all(
            jobs.map(|(entity, task)| slot.record(&handle, entity, task)),
        ));
        assert!(futures::poll!(&mut intents).is_pending());
        drop(writer);
        intents.await.unwrap();
        let mut restored = World::new();
        let workers = checkpoint.restore(&mut restored).await.unwrap();
        for name in ["alpha", "beta"] {
            assert_eq!(
                restored.get::<ReactAgent>(workers[name]).unwrap().status(),
                AgentStatus::Failed
            );
        }
    }

    #[tokio::test]
    async fn busy_slot_releases_world_and_snapshots_only_after_admission() {
        let checkpoint = SqliteCheckpoint::open(":memory:", "contended").unwrap();
        let handle = WorldHandle::empty();
        let db = checkpoint.slot.assignments.write().await;
        let mut saves = Box::pin(futures::future::try_join_all((0..4).map(|_| {
            let mut save = checkpoint.clone();
            let ctx = SystemContext::new(handle.clone());
            async move { save.run(ctx).await }
        })));
        assert!(futures::poll!(&mut saves).is_pending());
        let mut world = tokio::time::timeout(Duration::from_secs(2), handle.write())
            .await
            .expect("no retained read view while waiting for DB");
        world.spawn_with((ReactAgent::new("after", ""),));
        drop(world);
        drop(db);
        tokio::time::timeout(Duration::from_secs(2), saves)
            .await
            .unwrap()
            .unwrap();
        let mut restored = World::new();
        assert!(
            checkpoint
                .restore(&mut restored)
                .await
                .unwrap()
                .contains_key("after")
        );
    }
}
