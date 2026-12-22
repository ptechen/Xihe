//! 可选的持久化任务协调器。按能力拉取任务，领取、续租和完成均由协调器的时钟裁决。
//! 同一任务只有当前有效的租约可以写回。重发无法撤销外部副作用，默认不重发。

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
pub(crate) use postgres::{ReadVersion, RemoteSlot};
mod primary;
mod scaling;
pub use scaling::{CapacityWatcher, KubernetesDeployment, ReplicaPolicy, Utilization};
mod control;
pub use control::{ClusterAction, ClusterControl, ControlGrants, ControlPermissions};
mod sharing;
mod training;
mod transport;
pub use crate::agent_orchestrator::ClusterDriver;
pub use sharing::{KnowledgeBridge, Negotiation, SkillPublisher, SkillSubscriber, StrategyCouncil};
pub use training::{ModelVersion, TrainingJob};
pub use transport::{Enrollment, Identity, RemoteWorker};

use crate::ecs_schedule::{SysResult, SystemError};
use crate::sql_worker::DatabaseWorker;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn error(reason: impl std::fmt::Display) -> SystemError {
    SystemError::new("cluster", reason.to_string())
}

const MAX_TEXT: usize = 32 * 1024;
const LEASE_MS: std::ops::RangeInclusive<u128> = 300..=86_400_000;

fn valid_key(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
}

// KnowledgeBridge 的二元主题允许团队名为 round，只有协商主题带轮次。
fn is_round_topic(topic: &str) -> bool {
    matches!(serde_json::from_str::<(String, String, u8)>(topic),
        Ok((kind, session, round)) if kind == "round" && valid_key(&session) && round > 0)
}

/// 任务描述。只传数据，具体代码、模型和工具由工作节点提供。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Job {
    /// 业务幂等键，跨重启保持唯一。
    pub id: String,
    /// 调度所需的能力。
    pub capability: String,
    /// 任务内容。
    pub prompt: String,
    max_attempts: u32,
}

impl Job {
    /// 默认租约过期即失败，避免重复执行外部写入。
    pub fn new(
        id: impl Into<String>,
        capability: impl Into<String>,
        prompt: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            capability: capability.into(),
            prompt: prompt.into(),
            max_attempts: 1,
        }
    }

    /// 显式允许幂等任务在节点失联后重派。上限包含第一次执行。
    pub fn idempotent(mut self, max_attempts: u32) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    pub(crate) fn validate(&self) -> SysResult {
        if !valid_key(&self.id) || !valid_key(&self.capability) || self.max_attempts == 0 {
            return Err(error("invalid job"));
        }
        if self.prompt.len() > MAX_TEXT {
            return Err(error(format!("job prompt exceeds {MAX_TEXT} bytes")));
        }
        Ok(())
    }
}

/// 协调器记录的任务状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    /// 可被满足能力要求的节点领取。
    Queued,
    /// 已在指定工作节点运行。
    Running {
        /// 由证书映射的工作节点名。
        worker: String,
        /// 此租约的递增序号。
        attempt: u32,
    },
    /// 当前租约提交的输出。
    Finished(String),
    /// 节点报告失败或无可用重派次数。
    Failed(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct Lease {
    job: Job,
    attempt: u32,
    duration_ms: i64,
}

#[derive(Serialize, Deserialize)]
enum Request {
    Round {
        topic: String,
        ms: i64,
        value: Option<String>,
    },
    Control {
        expected: String,
        action: ClusterAction,
    },
    Vote {
        topic: String,
        value: String,
        revision: i64,
    },
    Consensus {
        topic: String,
        quorum: u32,
    },
    Skill,
    Model,
    Claim,
    Renew {
        id: String,
        attempt: u32,
    },
    Complete {
        id: String,
        attempt: u32,
        result: Result<String, String>,
    },
}
#[derive(Serialize, Deserialize)]
enum Response {
    Window(u64),
    Control(serde_json::Value),
    Consensus(Option<String>),
    Skill(Option<Vec<String>>),
    Model(Option<ModelVersion>),
    Claimed(Option<Lease>),
    Ack(bool),
}

/// 最近请求过任务或续租的节点数与当前排队量。仅供规划参考。
#[derive(Debug, Clone)]
pub struct Availability {
    /// 注册能力名。
    pub capability: String,
    /// 观测窗口内的唯一工作者数。
    pub workers: u32,
    /// 已领取和排队的任务数。
    pub pending: u32,
}

impl Availability {
    fn pressure(&self) -> u32 {
        self.pending.div_ceil(self.workers.max(1))
    }

    /// 将当前每个工作者的积压量作为远程报价的附加代价。
    pub fn profile(
        &self,
        base: u32,
        needs: &[&str],
        instruction: impl Into<String>,
        attempts: u32,
    ) -> crate::WorkerProfile {
        let mut profile = crate::WorkerProfile::default().remote_offer(
            &self.capability,
            base,
            needs,
            instruction,
            attempts,
        );
        profile.set_remote_pressure(&self.capability, self.pressure());
        profile
    }
}

#[derive(Clone)]
enum Backend {
    Sqlite(DatabaseWorker),
    #[cfg(feature = "postgres")]
    Pg(sqlx::PgPool),
}
/// 一个持久化队列。克隆句柄共享 SQLite 线程或 PostgreSQL 连接池。
#[derive(Clone)]
pub struct Coordinator {
    db: Backend,
    lease_ms: i64,
    connection_limit: usize,
    controllers: std::sync::Arc<std::collections::BTreeMap<String, (String, ControlGrants)>>,
    topics: std::sync::Arc<std::collections::BTreeSet<String>>,
    term: Option<(i64, i64)>,
}

impl Coordinator {
    fn sqlite(&self) -> SysResult<&DatabaseWorker> {
        match &self.db {
            Backend::Sqlite(worker) => Ok(worker),
            #[cfg(feature = "postgres")]
            Backend::Pg(_) => Err(error("use PostgreSQL native backups")),
        }
    }

    /// 打开持久化队列。租约范围为 300 毫秒至一天，建议为网络延迟预留充足时间。
    /// 工作者每隔约三分之一租期续租。示例用 30 秒租期，约每 10 秒续租一次。
    pub fn open(path: impl AsRef<Path>, lease: Duration) -> SysResult<Self> {
        if !LEASE_MS.contains(&lease.as_millis()) {
            return Err(error("invalid lease duration"));
        }
        let db = Connection::open(path).map_err(error)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS xihe_jobs(
            id TEXT PRIMARY KEY, capability TEXT NOT NULL, prompt TEXT NOT NULL, attempts INTEGER NOT NULL,
            state TEXT NOT NULL DEFAULT 'queued', attempt INTEGER NOT NULL DEFAULT 0,
            worker TEXT, deadline INTEGER, output TEXT);
            CREATE TABLE IF NOT EXISTS xihe_rounds(capability TEXT NOT NULL,topic TEXT NOT NULL,deadline BIGINT NOT NULL,ms BIGINT NOT NULL,PRIMARY KEY(capability,topic));
            CREATE TABLE IF NOT EXISTS xihe_votes(capability TEXT NOT NULL,topic TEXT NOT NULL,worker TEXT NOT NULL,revision BIGINT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(capability,topic,worker));
            CREATE TABLE IF NOT EXISTS xihe_primary(slot INTEGER PRIMARY KEY CHECK(slot=1),term INTEGER NOT NULL,node TEXT NOT NULL,deadline INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS xihe_publications(capability TEXT PRIMARY KEY,revision INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS xihe_model_history(capability TEXT NOT NULL,revision INTEGER NOT NULL,version TEXT NOT NULL,PRIMARY KEY(capability,revision));
            CREATE TABLE IF NOT EXISTS xihe_models(capability TEXT PRIMARY KEY,revision INTEGER NOT NULL,version TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS xihe_workers(worker TEXT PRIMARY KEY,capability TEXT NOT NULL,seen INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS xihe_skills(capability TEXT PRIMARY KEY,tools TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS xihe_jobs_ready ON xihe_jobs(capability,state);
            CREATE INDEX IF NOT EXISTS xihe_jobs_deadline ON xihe_jobs(deadline) WHERE state='running';").map_err(error)?;
        db.execute_batch(include_str!("monitor.sql"))
            .map_err(error)?;
        Ok(Self {
            db: Backend::Sqlite(DatabaseWorker::start(db, "cluster")?),
            lease_ms: lease.as_millis() as i64,
            connection_limit: 128,
            topics: Default::default(),
            controllers: Default::default(),
            term: None,
        })
    }

    /// 启用明确允许的共享主题。变更信任成员时使用新的主题代号，旧票不会转入新主题。
    pub fn with_topics(
        mut self,
        topics: impl IntoIterator<Item = impl Into<String>>,
    ) -> SysResult<Self> {
        let topics: std::collections::BTreeSet<_> = topics.into_iter().map(Into::into).collect();
        if topics.iter().any(|k| !valid_key(k)) {
            return Err(error("invalid knowledge topic"));
        }
        self.topics = std::sync::Arc::new(topics);
        Ok(self)
    }
    /// 按协调器时间聚合已认证节点。窗口长度由宿主选择。
    pub async fn discover(&self, window: Duration) -> SysResult<Vec<Availability>> {
        let millis = i64::try_from(window.as_millis()).map_err(error)?;
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.discover(millis).await;
        }
        self.transaction(move|tx,now|{
            let mut statement=tx.prepare("SELECT w.capability,COUNT(*),(SELECT COUNT(*) FROM xihe_jobs j WHERE j.capability=w.capability AND j.state IN ('queued','running'))
                FROM xihe_workers w WHERE w.seen>=?1 GROUP BY w.capability ORDER BY w.capability").map_err(error)?;
            statement.query_map([now.saturating_sub(millis)],|row|Ok(Availability{capability:row.get(0)?,workers:row.get(1)?,pending:row.get(2)?})).map_err(error)?
                .collect::<Result<Vec<_>,_>>().map_err(error)
        }).await
    }

    /// 同步已通过本地团队验收的工具名序列。撤回或未通过时清除可下载的建议。
    pub async fn sync_skill(
        &self,
        capability: &str,
        library: &crate::TeamLibrary,
    ) -> SysResult<bool> {
        self.publish_skill(capability, library, None, false).await
    }

    /// 用宿主管理的递增序号同步发布或撤回。已启用序号的能力拒绝乱序和无序号写入。
    pub async fn sync_skill_at(
        &self,
        capability: &str,
        library: &crate::TeamLibrary,
        revision: u64,
    ) -> SysResult<bool> {
        self.publish_skill(
            capability,
            library,
            Some(i64::try_from(revision).map_err(error)?),
            false,
        )
        .await
    }

    async fn publish_skill(
        &self,
        capability: &str,
        library: &crate::TeamLibrary,
        revision: Option<i64>,
        automatic: bool,
    ) -> SysResult<bool> {
        if !valid_key(capability) {
            return Err(error("invalid capability"));
        }
        let payload = library
            .report(capability)
            .filter(|r| r.verified)
            .and_then(|_| library.find(capability))
            .map(|skill| serde_json::to_string(skill.tools()))
            .transpose()
            .map_err(error)?;
        let cap = capability.to_owned();
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.publish(cap, revision, payload, automatic).await;
        }
        self.transaction(move|db,_|{
            let previous:Option<i64>=db.query_row("SELECT revision FROM xihe_publications WHERE capability=?1",[&cap],|row|row.get(0)).optional().map_err(error)?;
            let revision=if automatic{Some(previous.unwrap_or(0).checked_add(1).ok_or_else(||error("skill version exhausted"))?)}else{revision};
            if previous.is_some() && previous>=revision {return Err(error("stale skill publication"))}
            if let Some(revision)=revision{
                db.execute("INSERT INTO xihe_publications VALUES(?1,?2) ON CONFLICT(capability) DO UPDATE SET revision=excluded.revision",params![cap,revision]).map_err(error)?;
            }
            if let Some(tools)=payload{
                db.execute("INSERT INTO xihe_skills(capability,tools) VALUES(?1,?2) ON CONFLICT(capability) DO UPDATE SET tools=excluded.tools",params![cap,tools]).map_err(error)?;
                Ok(true)
            }else{
                db.execute("DELETE FROM xihe_skills WHERE capability=?1",[cap]).map_err(error)?;
                Ok(false)
            }
        }).await
    }

    /// 设置本监听器同时处理的网络请求数，默认 128。执行任务期间不占用连接。
    pub fn with_connection_limit(mut self, limit: std::num::NonZeroUsize) -> Self {
        self.connection_limit = limit.get();
        self
    }

    /// 同一业务键和相同内容重复提交返回 false。不同内容冲突时拒绝覆盖。
    pub async fn submit(&self, job: Job) -> SysResult<bool> {
        Ok(self.submit_many(vec![job]).await?[0])
    }

    /// 在一个事务内提交任务。冲突或非法任务使整批回滚，返回值与输入顺序一致。
    pub async fn submit_many(&self, jobs: Vec<Job>) -> SysResult<Vec<bool>> {
        self.store_jobs(jobs, false).await
    }
    // 预留占用业务键，但不允许工作节点看见。只有保存了派发意图的图才能激活。
    pub(crate) async fn store_jobs(&self, jobs: Vec<Job>, staged: bool) -> SysResult<Vec<bool>> {
        let state = if staged { "staged" } else { "queued" };
        for job in &jobs {
            job.validate()?;
        }
        if jobs.is_empty() {
            return Ok(Vec::new());
        }
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.submit(jobs, state).await;
        }
        self.transaction(move|tx,now|{
            let mut insert=tx.prepare_cached("INSERT INTO xihe_jobs(id,capability,prompt,attempts,state,deadline) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO NOTHING").map_err(error)?;
            let mut fetch=tx.prepare_cached("SELECT id,capability,prompt,attempts FROM xihe_jobs WHERE id=?1").map_err(error)?;
            let mut result=Vec::with_capacity(jobs.len());
            for job in jobs{
                let fresh=insert.execute(params![job.id,job.capability,job.prompt,job.max_attempts,state,staged.then_some(now)]).map_err(error)?==1;
                if !fresh && fetch.query_row([&job.id],read_job).map_err(error)?!=job{return Err(error("conflicting job ID"))}
                result.push(fresh);
            }
            Ok(result)
        }).await
    }

    /// 列出等待检查点确认超过指定时间的预留键，老版本未记录时间的预留也会列出。
    /// 先尝试从原检查点恢复。时间本身不能证明原运行时已放弃任务。
    pub async fn reservations(&self, age: Duration) -> SysResult<Vec<String>> {
        let ms = i64::try_from(age.as_millis()).map_err(error)?;
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.reservations(ms).await;
        }
        self.transaction(move|tx,now|{
            let mut stmt=tx.prepare("SELECT id FROM xihe_jobs WHERE state='staged' AND (deadline IS NULL OR deadline<=?1) ORDER BY id").map_err(error)?;
            stmt.query_map([now.saturating_sub(ms)],|row|row.get(0)).map_err(error)?.collect::<Result<_,_>>().map_err(error)
        }).await
    }

    /// 宿主确认原运行已放弃后撤销指定预留。保留业务键，以免旧检查点复活任务。
    pub async fn abandon_reservation(&self, id: &str) -> SysResult<bool> {
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.abandon(id).await;
        }
        let id = id.to_owned();
        self.transaction(move|tx,_|Ok(tx.execute("UPDATE xihe_jobs SET state='failed',output='reservation abandoned',deadline=NULL WHERE id=?1 AND state='staged'",[id]).map_err(error)?==1)).await
    }

    async fn transaction<R: Send + 'static>(
        &self,
        op: impl FnOnce(&Transaction<'_>, i64) -> SysResult<R> + Send + 'static,
    ) -> SysResult<R> {
        let term = self.term;
        self.sqlite()?
            .submit(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                let now = primary::now()?;
                primary::check(&tx, term, now)?;
                tx.execute(
                    "UPDATE xihe_jobs SET
                       state=CASE WHEN attempt<attempts THEN 'queued' ELSE 'failed' END,
                       output=CASE WHEN attempt>=attempts THEN 'lease expired' END,
                       worker=NULL, deadline=NULL
                     WHERE state='running' AND deadline<=?1",
                    [now],
                )
                .map_err(error)?;
                let result = op(&tx, now)?;
                tx.commit().map_err(error)?;
                Ok(result)
            })
            .await
    }

    /// 读取进度，同时清理逾期租约。未知任务返回 None。
    pub async fn status(&self, id: &str) -> SysResult<Option<JobState>> {
        Ok(self.status_many(&[id.to_owned()]).await?.pop().flatten())
    }

    /// 同一个事务内按输入顺序读取一批任务。整批只清理一次到期租约。
    pub async fn status_many(&self, ids: &[String]) -> SysResult<Vec<Option<JobState>>> {
        self.checked_status(ids, None, false).await
    }

    pub(crate) async fn reconcile(
        &self,
        jobs: &[Job],
        activate: bool,
    ) -> SysResult<Vec<Option<JobState>>> {
        let ids: Vec<_> = jobs.iter().map(|j| j.id.clone()).collect();
        self.checked_status(&ids, Some(jobs), activate).await
    }

    async fn checked_status(
        &self,
        ids: &[String],
        expected: Option<&[Job]>,
        activate: bool,
    ) -> SysResult<Vec<Option<JobState>>> {
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.status(ids, expected, activate).await;
        }
        let expected = expected.map(<[Job]>::to_vec);
        let ids = ids.to_owned();
        self.transaction(move |tx, _| {
            if activate && let Some(batch)=&expected{
                let mut activate=tx.prepare_cached("UPDATE xihe_jobs SET state='queued',deadline=NULL WHERE id=?1 AND capability=?2 AND prompt=?3 AND attempts=?4 AND state='staged'").map_err(error)?;
                for j in batch {activate.execute(params![j.id,j.capability,j.prompt,j.max_attempts]).map_err(error)?;}
            }
            let mut stmt = tx
                .prepare_cached("SELECT state,worker,attempt,output,capability,prompt,attempts FROM xihe_jobs WHERE id=?1")
                .map_err(error)?;
            ids.into_iter().enumerate()
                .map(|(idx,id)| {
                    stmt.query_row([id], |row| {
                        if let Some(jobs)=&expected {
                            let j=&jobs[idx];
                            if j.capability!=row.get::<_,String>(4)? || j.prompt!=row.get::<_,String>(5)? || j.max_attempts!=row.get::<_,u32>(6)? {
                                return Err(rusqlite::Error::QueryReturnedNoRows)
                            }
                        }
                        Ok(match row.get::<_, String>(0)?.as_str() {
                            "staged"=>return Err(rusqlite::Error::QueryReturnedNoRows),
                            "queued" => JobState::Queued,
                            "running" => JobState::Running {
                                worker: row.get(1)?,
                                attempt: row.get(2)?,
                            },
                            "done" => JobState::Finished(row.get(3)?),
                            "failed" => JobState::Failed(row.get(3)?),
                            _ => return Err(rusqlite::Error::InvalidQuery),
                        })
                    })
                    .optional()
                    .map_err(error)
                })
                .collect()
        })
        .await
    }

    async fn handle(&self, worker: String, cap: String, req: Request) -> SysResult<Response> {
        if let Some((allowed, permissions)) = self.controllers.get(&worker) {
            if let Request::Control { expected, action } = req
                && allowed == &cap
                && expected == cap
            {
                let c = ClusterControl::new(self.clone(), &cap)?.grants(*permissions);
                return match c.execute(action).await {
                    Ok(v) => Ok(Response::Control(v)),
                    Err(_) => Ok(Response::Ack(false)),
                };
            }
            return Ok(Response::Ack(false));
        }
        match &req {
            Request::Control { .. } => return Ok(Response::Ack(false)),
            Request::Round { topic, ms, value }
                if !self.topics.contains(topic)
                    || !is_round_topic(topic)
                    || !(1..=86400000).contains(ms)
                    || value.as_ref().is_some_and(|v| !valid_key(v)) =>
            {
                return Ok(Response::Ack(false));
            }
            Request::Vote {
                topic,
                value,
                revision,
            } if !self.topics.contains(topic)
                || !valid_key(value)
                || *revision < 1
                || is_round_topic(topic) =>
            {
                return Ok(Response::Ack(false));
            }
            Request::Consensus { topic, quorum } if !self.topics.contains(topic) || *quorum < 2 => {
                return Ok(Response::Consensus(None));
            }
            _ => {}
        }
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.handle(worker, cap, req).await;
        }
        let duration_ms = self.lease_ms;
        self.transaction(move |tx, now| {
            let until = now.checked_add(duration_ms).ok_or_else(|| error("clock overflow"))?;
            if matches!(req,Request::Claim|Request::Renew{..}){
                tx.execute("INSERT INTO xihe_workers(worker,capability,seen) VALUES(?1,?2,?3)
                    ON CONFLICT(worker) DO UPDATE SET capability=excluded.capability,seen=excluded.seen",params![worker,cap,now]).map_err(error)?;
            }
            match req {
                Request::Control{..}=>Ok(Response::Ack(false)),
                Request::Round{topic,ms,value}=>{
                    tx.execute("INSERT OR IGNORE INTO xihe_rounds VALUES(?1,?2,?3,?4)",params![cap,topic,now+ms,ms]).map_err(error)?;
                    let (deadline,duration):(i64,i64)=tx.query_row("SELECT deadline,ms FROM xihe_rounds WHERE capability=?1 AND topic=?2",params![cap,topic],|r|Ok((r.get(0)?,r.get(1)?))).map_err(error)?;
                    if duration!=ms{return Ok(Response::Ack(false))}
                    if deadline>now && let Some(value)=value{
                        tx.execute("INSERT OR IGNORE INTO xihe_votes VALUES(?1,?2,?3,1,?4)",params![cap,topic,worker,value]).map_err(error)?;
                    }
                    Ok(Response::Window((deadline-now).max(0) as u64))
                }
                Request::Vote{topic,value,revision}=>{
                    let n=tx.execute("INSERT INTO xihe_votes VALUES(?1,?2,?3,?4,?5) ON CONFLICT(capability,topic,worker) DO UPDATE SET revision=excluded.revision,value=excluded.value WHERE xihe_votes.revision<excluded.revision",params![cap,topic,worker,revision,value]).map_err(error)?;
                    Ok(Response::Ack(n==1))
                }
                Request::Consensus{topic,quorum}=>{
                    if is_round_topic(&topic) {
                        let done:bool=tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM xihe_rounds WHERE capability=?1 AND topic=?2 AND deadline<=?3)",
                            params![cap,topic,now],|r|r.get(0)
                        ).map_err(error)?;
                        if !done { return Ok(Response::Consensus(None)) }
                    }
                    let answer=tx.query_row("SELECT value FROM xihe_votes WHERE capability=?1 AND topic=?2 GROUP BY value HAVING COUNT(*)>=?3 AND COUNT(*)*2>(SELECT COUNT(*) FROM xihe_votes WHERE capability=?1 AND topic=?2)",params![cap,topic,quorum],|r|r.get(0)).optional().map_err(error)?;
                    Ok(Response::Consensus(answer))
                }
                Request::Model=> {
                    let result=tx.query_row("SELECT revision,version FROM xihe_models WHERE capability=?1",
                        [cap],|r|Ok(ModelVersion{revision:r.get(0)?,version:r.get(1)?})).optional().map_err(error)?;
                    Ok(Response::Model(result))
                }
                Request::Skill=>{
                    let tools:Option<String>=tx.query_row("SELECT tools FROM xihe_skills WHERE capability=?1",[cap],|row|row.get(0)).optional().map_err(error)?;
                    Ok(Response::Skill(tools.map(|v|serde_json::from_str(&v)).transpose().map_err(error)?))
                }
                Request::Claim => {
                    let job = tx.query_row(
                        "SELECT id,capability,prompt,attempts FROM xihe_jobs
                         WHERE capability=?1 AND state='queued' ORDER BY rowid LIMIT 1",
                        [&cap],
                        read_job,
                    ).optional().map_err(error)?;
                    let Some(job) = job else {
                        return Ok(Response::Claimed(None));
                    };
                    let attempt = tx.query_row(
                        "UPDATE xihe_jobs SET state='running',worker=?1,deadline=?2,
                           attempt=attempt+1 WHERE id=?3 AND state='queued' RETURNING attempt",
                        params![worker, until, job.id],
                        |row| row.get(0),
                    ).map_err(error)?;
                    Ok(Response::Claimed(Some(Lease { job, attempt, duration_ms })))
                }
                Request::Renew { id, attempt } => {
                    let n = tx.execute(
                        "UPDATE xihe_jobs SET deadline=?1 WHERE id=?2 AND attempt=?3
                         AND worker=?4 AND capability=?5 AND state='running'",
                        params![until, id, attempt, worker, cap],
                    ).map_err(error)?;
                    Ok(Response::Ack(n == 1))
                }
                Request::Complete { id, attempt, result } => {
                    let (state, text) = match result {
                        Ok(output) => ("done", output),
                        Err(reason) => ("failed", reason),
                    };
                    if text.len() > MAX_TEXT {
                        return Err(error("result too large"));
                    }
                    let n = tx.execute(
                        "UPDATE xihe_jobs SET state=?1,output=?2,deadline=NULL
                         WHERE id=?3 AND attempt=?4 AND worker=?5 AND capability=?6 AND state='running'",
                        params![state, text, id, attempt, worker, cap],
                    ).map_err(error)?;
                    Ok(Response::Ack(n == 1))
                }
            }
        }).await
    }
}

fn read_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    Ok(Job {
        id: row.get(0)?,
        capability: row.get(1)?,
        prompt: row.get(2)?,
        max_attempts: row.get(3)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) async fn check_round_team(db: &Coordinator) {
        let topic = r#"["round","format"]"#;
        let round = r#"["round","format",1]"#;
        let db = db.clone().with_topics([topic, round]).unwrap();
        let vote = |topic: &str| Request::Vote {
            topic: topic.into(),
            value: "csv".into(),
            revision: 1,
        };
        let request = |worker: &str, req| db.handle(worker.into(), "read".into(), req);
        assert!(matches!(
            request(
                "one",
                Request::Round {
                    topic: topic.into(),
                    ms: 100,
                    value: None
                }
            )
            .await
            .unwrap(),
            Response::Ack(false)
        ));
        assert!(matches!(
            request("one", vote(round)).await.unwrap(),
            Response::Ack(false)
        ));
        for worker in ["one", "two"] {
            assert!(matches!(
                request(worker, vote(topic)).await.unwrap(),
                Response::Ack(true)
            ));
        }
        assert!(matches!(
            request("one", Request::Consensus { topic: topic.into(), quorum: 2 }).await.unwrap(),
            Response::Consensus(Some(v)) if v == "csv"
        ));
    }

    #[tokio::test]
    async fn team_named_round_can_vote_without_a_deadline() {
        let db = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
        check_round_team(&db).await;
    }

    #[tokio::test]
    async fn staged_job_requires_exact_durable_authorization() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stage.db");
        let c = Coordinator::open(&path, Duration::from_secs(5)).unwrap();
        let job = Job::new("once", "read", "facts");
        c.store_jobs(vec![job.clone()], true).await.unwrap();
        drop(c);
        let c = Coordinator::open(&path, Duration::from_secs(5)).unwrap();
        assert!(c.status("once").await.unwrap().is_none());
        assert_eq!(
            c.reconcile(std::slice::from_ref(&job), false)
                .await
                .unwrap(),
            vec![None]
        );
        let _ = c
            .reconcile(&[Job::new("once", "read", "other")], true)
            .await;
        assert!(matches!(
            c.handle("w".into(), "read".into(), Request::Claim)
                .await
                .unwrap(),
            Response::Claimed(None)
        ));
        c.reconcile(std::slice::from_ref(&job), true).await.unwrap();
        assert_eq!(claim(&c, "w").await.attempt, 1);
        c.reconcile(&[job], true).await.unwrap();
        assert!(matches!(
            c.handle("w".into(), "read".into(), Request::Claim)
                .await
                .unwrap(),
            Response::Claimed(None)
        ));
    }

    #[tokio::test]
    async fn concurrent_remote_graphs_keep_same_named_nodes_separate_after_restart() {
        use crate::{
            Agenda, AgentRuntime, App, Goal, GoalDriver, GoalState, Learning, LlmService,
            MockProvider, ReactAgent, SqliteCheckpoint, SubGoal, ToolRegistry, Verification,
            WorkerProfile,
        };
        let db = Coordinator::open(":memory:", Duration::from_secs(10)).unwrap();
        let cp = SqliteCheckpoint::open(":memory:", "batch").unwrap();
        let mut b = AgentRuntime::configure(
            LlmService::from_provider(MockProvider::echo("unused")),
            ToolRegistry::new(),
        );
        b.register(
            ReactAgent::new("proxy", ""),
            Learning::new(),
            WorkerProfile::default().remote_offer("read", 1, &[], "read", 1),
        )
        .unwrap();
        let mut agenda = Agenda::new(2).concurrent();
        for request in ["north", "south"] {
            agenda
                .enqueue(
                    Goal {
                        first: SubGoal::new("read", request),
                        revisions: 0,
                    },
                    1,
                    &[],
                )
                .unwrap();
        }
        let mut rt = b
            .agenda(agenda, GoalDriver::new(|_| Verification::Accept))
            .cluster(db.clone(), "run", Duration::from_millis(3))
            .unwrap()
            .checkpoint(cp.clone())
            .build()
            .await
            .unwrap();
        rt.run(3).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let count: i64 = db
                    .transaction(|tx, _| {
                        tx.query_row(
                            "SELECT COUNT(*) FROM xihe_jobs WHERE state='queued'",
                            [],
                            |r| r.get(0),
                        )
                        .map_err(error)
                    })
                    .await
                    .unwrap();
                if count == 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(rt);
        let mut app = App::new();
        cp.restore(app.world_mut()).await.unwrap();
        let mut rt = AgentRuntime::builder(app)
            .agenda(
                Agenda::default(),
                GoalDriver::new(|e| {
                    if e.answer.contains(&e.goal.request) {
                        Verification::Accept
                    } else {
                        Verification::Reject("wrong goal".into())
                    }
                }),
            )
            .cluster(db.clone(), "run", Duration::from_millis(3))
            .unwrap()
            .build()
            .await
            .unwrap();
        rt.run(1).await.unwrap();
        let first = claim(&db, "w").await;
        let second = claim(&db, "w2").await;
        assert_ne!(first.job.id, second.job.id);
        for (w, l) in [("w2", second), ("w", first)] {
            let response = db
                .handle(
                    w.into(),
                    "read".into(),
                    Request::Complete {
                        id: l.job.id,
                        attempt: l.attempt,
                        result: Ok(l.job.prompt),
                    },
                )
                .await
                .unwrap();
            assert!(matches!(response, Response::Ack(true)));
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                rt.run(2).await.unwrap();
                let agenda = rt.app().world().resource::<Agenda>().unwrap();
                if agenda.running().count() == 0 {
                    for id in 1..=2 {
                        assert_eq!(agenda.state(id), Some(&GoalState::Done(Ok(()))))
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cleanup_never_activates_an_abandoned_or_already_live_reservation() {
        let db = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
        let jobs = vec![
            Job::new("live", "read", "a"),
            Job::new("orphan", "read", "b"),
        ];
        db.store_jobs(jobs.clone(), true).await.unwrap();
        db.reconcile(&jobs[..1], true).await.unwrap();
        assert!(
            db.reservations(Duration::from_secs(10))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(db.reservations(Duration::ZERO).await.unwrap(), ["orphan"]);
        assert!(!db.abandon_reservation("live").await.unwrap());
        assert!(db.abandon_reservation("orphan").await.unwrap());
        assert!(db.reservations(Duration::ZERO).await.unwrap().is_empty());
        assert!(matches!(
            db.reconcile(&jobs, true).await.unwrap()[1],
            Some(JobState::Failed(_))
        ));
        assert_eq!(claim(&db, "w").await.job.id, "live");
    }
    async fn claim(c: &Coordinator, worker: &str) -> Lease {
        let Response::Claimed(Some(lease)) = c
            .handle(worker.into(), "read".into(), Request::Claim)
            .await
            .unwrap()
        else {
            panic!("job should be claimable")
        };
        lease
    }

    async fn expire(c: &Coordinator) {
        c.sqlite()
            .unwrap()
            .submit(|db| {
                db.execute("UPDATE xihe_jobs SET deadline=0 WHERE state='running'", [])
                    .map_err(error)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_recovers_a_lease_and_fences_late_results_and_renewals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.db");
        let broker = Coordinator::open(&path, Duration::from_secs(10)).unwrap();
        broker
            .submit(Job::new("job", "read", "data").idempotent(2))
            .await
            .unwrap();
        assert_eq!(claim(&broker, "worker").await.attempt, 1);
        expire(&broker).await;
        drop(broker);
        let broker = Coordinator::open(&path, Duration::from_secs(10)).unwrap();
        assert_eq!(claim(&broker, "worker").await.attempt, 2);
        let write = |attempt| Request::Complete {
            id: "job".into(),
            attempt,
            result: Ok("current".into()),
        };
        for request in [
            Request::Renew {
                id: "job".into(),
                attempt: 1,
            },
            write(1),
        ] {
            assert!(matches!(
                broker
                    .handle("worker".into(), "read".into(), request)
                    .await
                    .unwrap(),
                Response::Ack(false)
            ));
        }
        assert!(matches!(
            broker
                .handle("other".into(), "read".into(), write(2))
                .await
                .unwrap(),
            Response::Ack(false)
        ));
        assert!(matches!(
            broker
                .handle("worker".into(), "read".into(), write(2))
                .await
                .unwrap(),
            Response::Ack(true)
        ));
        assert_eq!(
            broker.status("job").await.unwrap(),
            Some(JobState::Finished("current".into()))
        );
    }

    #[tokio::test]
    async fn lease_loss_never_automatically_repeats_default_work_and_retries_are_bounded() {
        let broker = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
        for (name, n) in [("one", 1), ("two", 2)] {
            let job = Job::new(name, "read", "task");
            broker
                .submit(if n == 1 { job } else { job.idempotent(n) })
                .await
                .unwrap();
            for expected in 1..=n {
                assert_eq!(claim(&broker, "w").await.attempt, expected);
                expire(&broker).await;
            }
            assert_eq!(
                broker.status(name).await.unwrap(),
                Some(JobState::Failed("lease expired".into()))
            );
        }
    }
}
