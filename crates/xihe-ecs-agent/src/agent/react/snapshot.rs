//! 帧边界与有副作用的工具执行前保存任务状态。数据库含对话、工具结果及记忆，应与原始数据同等保护。
use super::*;
use crate::agent::replay::JournalData;
use crate::agent_memory::{Embedder, HashingEmbedder, InMemoryStore, MemoryRecord, SearchOptions};
use crate::ecs_schedule::SystemError;
use crate::effects::{EffectBarrier, EffectSink};
use crate::{TaskGraph, World};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{any::Any, collections::HashSet, path::Path, time::SystemTime};
use tokio::sync::{Mutex, OwnedMutexGuard};

// 恢复时还不知道将接管工作的 ReAct 系统名。
pub(super) const RESTORED_OWNER: &str = "xihe::checkpoint::restored_agents";

fn error(message: impl Display) -> SystemError {
    SystemError::new("checkpoint", message.to_string())
}

#[derive(Serialize, Deserialize)]
struct SavedAgent {
    entity: Entity,
    private_service: bool,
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
    journal: Option<JournalData>,
    memory: Option<SavedMemory>,
}

// 仅借用检查点需要的列，释放视图后再执行异步存储读取与 SQLite 写入。
static CHECKPOINT_READS: LazyLock<Access> = LazyLock::new(|| {
    Access::read_component::<ReactAgent>()
        .and_read_resource::<TaskGraph>()
        .and_read_resource::<MemoryService>()
        .and_read_resource::<Journal>()
});

struct Capture {
    state: State,
    memory: Option<MemoryService>,
    journal: Option<Journal>,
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
                    agent,
                }
            })
            .collect();
        Self {
            state: State {
                saved_at: SystemTime::now(),
                agents,
                graph: world.resource::<TaskGraph>().cloned(),
                journal: None,
                memory: None,
            },
            memory: MemoryService::from_world(world),
            journal: world.resource::<Journal>().cloned(),
        }
    }
}

// 索引只对应最近一次成功提交或恢复的快照，不跨进程复用运行时任务 ID。
struct Database {
    connection: Connection,
    tasks: HashMap<TaskKey, String>,
}

struct Slot {
    db: Arc<Mutex<Database>>,
    name: String,
}

#[async_trait::async_trait]
impl EffectSink for Slot {
    async fn record(&self, world: &crate::WorldHandle, entity: Entity, task_id: u64) -> SysResult {
        let db = self.db.clone().lock_owned().await;
        let task = TaskKey {
            entity,
            id: task_id,
        };
        if let Some(name) = db.tasks.get(&task).cloned() {
            let slot = self.name.clone();
            // 同一快照内只需标记一次。直到结果与新快照一起提交，恢复时都要按中断处理。
            return tokio::task::spawn_blocking(move || {
                db.connection
                    .execute(
                        "INSERT INTO xihe_effects(slot,agent) VALUES (?1,?2)
                     ON CONFLICT(slot,agent) DO NOTHING",
                        params![slot, name],
                    )
                    .map_err(error)?;
                Ok(())
            })
            .await
            .map_err(error)?;
        }
        // 任务第一次出现，旧快照不能确定它与任务图、审批或实体的关系。
        let capture = world
            .with_access(&CHECKPOINT_READS, |world| Capture::new(world))
            .await;
        if !capture.state.agents.iter().any(|saved| {
            saved.entity == entity && saved.agent.task_id == task_id && saved.agent.effect_pending
        }) {
            return Err(error("tool intent no longer current"));
        }
        self.write(db, capture).await
    }
}

impl Slot {
    async fn write(&self, mut db: OwnedMutexGuard<Database>, mut capture: Capture) -> SysResult {
        if let Some(memory) = capture.memory {
            capture.state.memory = Some(SavedMemory::capture(memory).await);
        }
        let slot = self.name.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = capture.state;
            if let Some(graph) = &state.graph {
                graph.validate()?;
            }
            let mut names = HashSet::new();
            let mut tasks = HashMap::new();
            for saved in &state.agents {
                if !names.insert(&saved.agent.name) {
                    return Err(error("duplicate agent name"));
                }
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
            state.journal = capture.journal.map(|journal| journal.data(true));
            let payload = serde_json::to_vec(&state).map_err(error)?;
            // 新快照含所有未结束调用的内存标记。替换快照和清除旧标记必须同生共死。
            let tx = db.connection.transaction().map_err(error)?;
            tx.execute(
                "INSERT INTO xihe_checkpoints(slot,version,payload) VALUES (?1,1,?2)
                ON CONFLICT(slot) DO UPDATE SET version=excluded.version,payload=excluded.payload",
                params![slot, payload],
            )
            .map_err(error)?;
            tx.execute("DELETE FROM xihe_effects WHERE slot=?1", [&slot])
                .map_err(error)?;
            tx.commit().map_err(error)?;
            db.tasks = tasks;
            Ok(())
        })
        .await
        .map_err(error)?
    }
}

/// 一个 SQLite 文件中的一个命名检查点。可手动保存，或作为每帧最后一个系统运行。
/// 只恢复受信任的本地数据库。模型客户端、工具、系统和授权决定不会写入数据库。
#[derive(Clone)]
pub struct SqliteCheckpoint {
    slot: Arc<Slot>,
    services: HashMap<String, LlmService>,
    embedder: Option<Arc<dyn Embedder>>,
}

impl SqliteCheckpoint {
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
                name: slot,
                db: Arc::new(Mutex::new(Database {
                    connection: db,
                    tasks: HashMap::new(),
                })),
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
        let db = self.slot.db.clone().lock_owned().await;
        self.slot.write(db, Capture::new(world)).await?;
        world.checkpoint.set(Some(self.slot.clone()));
        Ok(())
    }

    /// 向未添加智能体的 World 恢复任务和记忆，返回新实体索引，并继续保护该 World。
    /// 自定义存储的快照恢复到内存。未执行的审批需重新确认，已开始但未写回的调用按中断处理。
    pub async fn restore(&self, world: &mut World) -> SysResult<HashMap<String, Entity>> {
        let mut db = self.slot.db.clone().lock_owned().await;
        let slot = self.slot.name.clone();
        let (mut db, mut state) = tokio::task::spawn_blocking(move || {
            // 两次读取使用同一个数据库快照，避免读到新旧两代数据的组合。
            let tx = db.connection.transaction().map_err(error)?;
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
            let mut effects = tx
                .prepare("SELECT agent FROM xihe_effects WHERE slot=?1")
                .map_err(error)?
                .query_map([&slot], |row| row.get::<_, String>(0))
                .map_err(error)?
                .collect::<Result<HashSet<_>, _>>()
                .map_err(error)?;
            tx.commit().map_err(error)?;
            let mut state: State = serde_json::from_slice(&bytes).map_err(error)?;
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
            Ok((db, state))
        })
        .await
        .map_err(error)??;
        if world.query::<&ReactAgent>().next().is_some()
            || world.resource::<TaskGraph>().is_some()
            || (state.journal.is_some() && world.resource::<Journal>().is_some())
            || (state.memory.is_some() && world.resource::<MemoryService>().is_some())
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
        let mut names = HashSet::new();
        let mut saved_tasks = HashMap::new();
        let journal = state.journal.map(Journal::from_data);
        let gap = state.saved_at.elapsed().unwrap_or_default();
        for saved in &mut state.agents {
            let agent = &mut saved.agent;
            if saved_tasks.insert(saved.entity, agent.task_id).is_some()
                || !names.insert(agent.name.clone())
                || (agent.status == AgentStatus::AwaitingApproval) != agent.awaiting.is_some()
                || agent
                    .awaiting
                    .as_ref()
                    .is_some_and(|req| req.agent != saved.entity)
            {
                return Err(error("invalid agent or approval identity"));
            }
            agent.task_id = next_task_id();
            if saved.private_service {
                agent.service = Some(self.services.get(&agent.name).cloned().ok_or_else(|| {
                    error(format!("bind service for {} before restoring", agent.name))
                })?);
            }
            if agent.effect_pending && agent.status.is_open() {
                // 审批决定不持久化。已经开始的调用既不能重新批准，也不能等待丢失的决定。
                agent.discard_pending(journal.as_ref());
                agent.fail(&interrupted_tool());
            } else if agent.status.is_open() && agent.status != AgentStatus::Idle {
                agent.previous_elapsed = agent.previous_elapsed.saturating_add(gap);
                agent.started = Some(Instant::now());
            }
        }
        // 自此没有可失败的操作或 await，读取错误及取消不会留下部分恢复的世界。
        let mut index = HashMap::new();
        let mut remap = HashMap::new();
        let mut busy = false;
        db.tasks.clear();
        for saved in state.agents {
            let mut agent = saved.agent;
            let entity = world.spawn();
            index.insert(agent.name.clone(), entity);
            remap.insert(saved.entity, entity);
            if let Some(req) = &mut agent.awaiting {
                req.agent = entity;
            }
            busy |= agent.awaits_model();
            if agent.status.is_open() && agent.status != AgentStatus::Idle {
                db.tasks.insert(
                    TaskKey {
                        entity,
                        id: agent.task_id,
                    },
                    agent.name.clone(),
                );
            }
            world.insert(entity, agent);
        }
        if let Some(graph) = &mut state.graph {
            graph.remap_workers(world, &remap, &saved_tasks);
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
        if let Some(graph) = state.graph {
            world.insert_resource(graph);
        }
        Work::ensure(world).set_owned("agents", busy, RESTORED_OWNER);
        world.checkpoint.set(Some(self.slot.clone()));
        Ok(index)
    }
}

#[async_trait::async_trait]
impl System for SqliteCheckpoint {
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
        let db = self.slot.db.clone().lock_owned().await;
        let capture = ctx
            .world
            .with_access(&CHECKPOINT_READS, |world| Capture::new(world))
            .await;
        self.slot.write(db, capture).await
    }
}
