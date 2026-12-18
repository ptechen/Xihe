//! 可选的持久化任务协调器。按能力拉取任务，领取、续租和完成均由协调器的时钟裁决。
//! 同一任务只有当前有效的租约可以写回。重发无法撤销外部副作用，默认不重发。

mod transport;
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
    Claimed(Option<Lease>),
    Ack(bool),
}

/// 一个持久化队列。克隆句柄共享 SQLite 线程。
#[derive(Clone)]
pub struct Coordinator {
    db: DatabaseWorker,
    lease_ms: i64,
    connection_limit: usize,
}

impl Coordinator {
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
            CREATE INDEX IF NOT EXISTS xihe_jobs_ready ON xihe_jobs(capability,state);
            CREATE INDEX IF NOT EXISTS xihe_jobs_deadline ON xihe_jobs(deadline) WHERE state='running';").map_err(error)?;
        Ok(Self {
            db: DatabaseWorker::start(db, "cluster")?,
            lease_ms: lease.as_millis() as i64,
            connection_limit: 128,
        })
    }

    /// 设置本监听器同时处理的网络请求数，默认 128。执行任务期间不占用连接。
    pub fn with_connection_limit(mut self, limit: std::num::NonZeroUsize) -> Self {
        self.connection_limit = limit.get();
        self
    }

    /// 同一业务键和相同内容重复提交返回 false。不同内容冲突时拒绝覆盖。
    pub async fn submit(&self, job: Job) -> SysResult<bool> {
        if !valid_key(&job.id)
            || !valid_key(&job.capability)
            || job.prompt.len() > MAX_TEXT
            || job.max_attempts == 0
        {
            return Err(error("invalid job"));
        }
        self.db
            .submit(move |db| {
                let inserted = db
                    .execute(
                        "INSERT INTO xihe_jobs(id,capability,prompt,attempts) VALUES(?1,?2,?3,?4)
                ON CONFLICT(id) DO NOTHING",
                        params![job.id, job.capability, job.prompt, job.max_attempts],
                    )
                    .map_err(error)?;
                if inserted == 1 {
                    return Ok(true);
                }
                let old = db
                    .query_row(
                        "SELECT id,capability,prompt,attempts FROM xihe_jobs WHERE id=?1",
                        [&job.id],
                        read_job,
                    )
                    .map_err(error)?;
                if old != job {
                    return Err(error("conflicting job ID"));
                }
                Ok(false)
            })
            .await
    }

    async fn transaction<R: Send + 'static>(
        &self,
        op: impl FnOnce(&Transaction<'_>, i64) -> SysResult<R> + Send + 'static,
    ) -> SysResult<R> {
        self.db
            .submit(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                let elapsed = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(error)?;
                let now = i64::try_from(elapsed.as_millis()).map_err(error)?;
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
        let id = id.to_owned();
        self.transaction(move |tx, _| {
            tx.query_row(
                "SELECT state,worker,attempt,output FROM xihe_jobs WHERE id=?1",
                [id],
                |row| {
                    Ok(match row.get::<_, String>(0)?.as_str() {
                        "queued" => JobState::Queued,
                        "running" => JobState::Running {
                            worker: row.get(1)?,
                            attempt: row.get(2)?,
                        },
                        "done" => JobState::Finished(row.get(3)?),
                        "failed" => JobState::Failed(row.get(3)?),
                        _ => return Err(rusqlite::Error::InvalidQuery),
                    })
                },
            )
            .optional()
            .map_err(error)
        })
        .await
    }

    async fn handle(&self, worker: String, cap: String, req: Request) -> SysResult<Response> {
        let duration_ms = self.lease_ms;
        self.transaction(move |tx, now| {
            let until = now.checked_add(duration_ms).ok_or_else(|| error("clock overflow"))?;
            match req {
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
        c.db.submit(|db| {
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
