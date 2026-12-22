//! 由共享的 PostgreSQL 写端持有任期、时钟与队列。主切换须等待所有旧事务退出。
use super::*;
use sqlx::{
    PgPool, Postgres, Row,
    postgres::{PgConnectOptions, PgRow, PgSslMode},
    query, query_scalar,
};
type Tx = sqlx::Transaction<'static, Postgres>;

impl From<sqlx::Error> for SystemError {
    fn from(e: sqlx::Error) -> Self {
        // 不把连接串、参数或任务内容带入日志。
        let code = e
            .as_database_error()
            .and_then(|e| e.code())
            .unwrap_or_default();
        if matches!(
            &e,
            sqlx::Error::Io(_)
                | sqlx::Error::PoolTimedOut
                | sqlx::Error::PoolClosed
                | sqlx::Error::Protocol(_)
        ) || code.starts_with("08")
            || code.starts_with("40")
            || matches!(&*code, "25006" | "55P03" | "57P01" | "57P02" | "57P03")
        {
            SystemError::retryable("cluster", "PostgreSQL temporarily unavailable")
        } else if !code.is_empty() {
            error(format!("PostgreSQL SQLSTATE {code}"))
        } else {
            error("PostgreSQL connection or data error")
        }
    }
}
pub(super) struct Session<'a> {
    pool: &'a PgPool,
    owner: &'a Coordinator,
}

impl Coordinator {
    /// 连接多个主机共享的 PostgreSQL 写端。TCP 强制验证服务器证书和主机名。
    /// 首次使用时建表。服务前必须先 campaign 或 wait_primary。数据库主备由部署方管理。
    pub async fn postgres(url: &str, lease: Duration) -> SysResult<Self> {
        if !LEASE_MS.contains(&lease.as_millis()) {
            return Err(error("invalid lease duration"));
        }
        let mut options = url
            .parse::<PgConnectOptions>()
            .map_err(|_| error("invalid postgres URL"))?;
        if options.get_socket().is_none() {
            options = options.ssl_mode(PgSslMode::VerifyFull);
        }
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(options)
            .await?;
        let mut tx = pool.begin().await?;
        // 只在初始化时串行执行 DDL，避免两台主机首次启动时冲突。
        query("SELECT pg_advisory_xact_lock(1483303013)")
            .execute(&mut *tx)
            .await?;
        for stmt in include_str!("postgres.sql")
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            query(stmt).execute(&mut *tx).await?;
        }
        sqlx::raw_sql(include_str!("monitor_pg.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Self {
            db: Backend::Pg(pool),
            lease_ms: lease.as_millis() as i64,
            term: None,
            connection_limit: 128,
            topics: Default::default(),
            controllers: Default::default(),
        })
    }
    pub(super) fn pg(&self) -> Option<Session<'_>> {
        match &self.db {
            Backend::Pg(pool) => Some(Session { pool, owner: self }),
            _ => None,
        }
    }
}

async fn clock(tx: &mut Tx) -> SysResult<i64> {
    Ok(
        query_scalar("SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint")
            .fetch_one(&mut **tx)
            .await?,
    )
}
fn job(row: &PgRow) -> SysResult<Job> {
    Ok(Job {
        id: row.try_get("id")?,
        capability: row.try_get("capability")?,
        prompt: row.try_get("prompt")?,
        max_attempts: u32::try_from(row.try_get::<i64, _>("attempts")?).map_err(error)?,
    })
}
impl Session<'_> {
    pub(super) async fn campaign(&self, node: String, ms: i64) -> SysResult<Option<Coordinator>> {
        let mut tx = self.pool.begin().await?;
        let deadline: i64 =
            query_scalar("SELECT deadline FROM xihe_primary WHERE slot=1 FOR UPDATE")
                .fetch_one(&mut *tx)
                .await?;
        let now = clock(&mut tx).await?;
        if deadline > now {
            tx.commit().await?;
            return Ok(None);
        }
        let term = query_scalar(
            "UPDATE xihe_primary SET term=term+1,node=$1,deadline=$2 WHERE slot=1 RETURNING term",
        )
        .bind(node)
        .bind(now + ms)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Coordinator {
            term: Some((term, ms)),
            ..self.owner.clone()
        }))
    }

    pub(super) async fn renew(&self, ttl: i64) -> SysResult {
        let (mut tx, now) = self.checked(true).await?;
        query("UPDATE xihe_primary SET deadline=$1 WHERE slot=1")
            .bind(now + ttl)
            .execute(&mut *tx)
            .await?;
        Ok(tx.commit().await?)
    }
    async fn checked(&self, exclusive: bool) -> SysResult<(Tx, i64)> {
        let mut tx = self.pool.begin().await?;
        let row = query(if exclusive {
            "SELECT term,deadline FROM xihe_primary WHERE slot=1 FOR UPDATE"
        } else {
            "SELECT term,deadline FROM xihe_primary WHERE slot=1 FOR SHARE"
        })
        .fetch_one(&mut *tx)
        .await?;
        let now = clock(&mut tx).await?;
        if Some(row.try_get::<i64, _>("term")?) != self.owner.epoch()
            || row.try_get::<i64, _>("deadline")? <= now
        {
            return Err(SystemError::retryable(
                "cluster",
                "coordinator is not the current primary",
            ));
        }
        if !exclusive {
            query("UPDATE xihe_jobs SET state=CASE WHEN attempt<attempts THEN 'queued' ELSE 'failed' END,
                output=CASE WHEN attempt>=attempts THEN 'lease expired' END,worker=NULL,deadline=NULL
                WHERE state='running' AND deadline<=$1").bind(now).execute(&mut *tx).await?;
        }
        Ok((tx, now))
    }
    pub(super) async fn change_model(
        &self,
        target: &str,
        parent: Option<&ModelVersion>,
        next: &ModelVersion,
        restore: Option<i64>,
    ) -> SysResult<bool> {
        let (mut tx, _) = self.checked(false).await?;
        if let Some(revision) = restore
            && !query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM xihe_model_history
                 WHERE capability=$1 AND revision=$2 AND version=$3)",
            )
            .bind(target)
            .bind(revision)
            .bind(&next.version)
            .fetch_one(&mut *tx)
            .await?
        {
            return Ok(false);
        }
        let result = if let Some(prev) = parent {
            query(
                "UPDATE xihe_models SET revision=$2,version=$3
                   WHERE capability=$1 AND revision=$4 AND version=$5",
            )
            .bind(target)
            .bind(next.revision)
            .bind(&next.version)
            .bind(prev.revision)
            .bind(&prev.version)
            .execute(&mut *tx)
            .await?
        } else {
            query("INSERT INTO xihe_models VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
                .bind(target)
                .bind(next.revision)
                .bind(&next.version)
                .execute(&mut *tx)
                .await?
        };
        if result.rows_affected() == 1
            && let Some(prev) = parent
        {
            query("INSERT INTO xihe_model_history VALUES($1,$2,$3)")
                .bind(target)
                .bind(prev.revision)
                .bind(&prev.version)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }
    pub(super) async fn publish(
        &self,
        cap: String,
        revision: Option<i64>,
        payload: Option<String>,
        automatic: bool,
    ) -> SysResult<bool> {
        let (mut tx, _) = self.checked(false).await?;
        let n = query(
            "INSERT INTO xihe_skills(capability,revision,tools) VALUES($1,CASE WHEN $4 THEN 1 ELSE $2::bigint END,$3)
            ON CONFLICT(capability) DO UPDATE SET tools=excluded.tools,revision=CASE WHEN $4 THEN coalesce(xihe_skills.revision,0)+1 ELSE excluded.revision END
            WHERE $4 OR xihe_skills.revision IS NULL OR excluded.revision>xihe_skills.revision",
        )
        .bind(cap)
        .bind(revision)
        .bind(&payload)
        .bind(automatic)
        .execute(&mut *tx)
        .await?;
        if n.rows_affected() != 1 {
            return Err(error("stale skill publication"));
        }
        tx.commit().await?;
        Ok(payload.is_some())
    }
    pub(super) async fn backlog(&self, cap: &str) -> SysResult<u32> {
        let (mut tx, _) = self.checked(false).await?;
        let count: i64 = query_scalar(
            "SELECT COUNT(*) FROM xihe_jobs WHERE capability=$1 AND state IN ('queued','running')",
        )
        .bind(cap)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        u32::try_from(count).map_err(error)
    }
    pub(super) async fn discover(&self, window: i64) -> SysResult<Vec<Availability>> {
        let (mut tx, now) = self.checked(false).await?;
        let rows=query("SELECT w.capability,COUNT(*) AS workers,(SELECT COUNT(*) FROM xihe_jobs j WHERE j.capability=w.capability AND j.state IN ('queued','running')) AS pending
            FROM xihe_workers w WHERE w.seen>=$1 GROUP BY w.capability ORDER BY w.capability").bind(now.saturating_sub(window)).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|r| {
                Ok(Availability {
                    capability: r.try_get("capability")?,
                    workers: u32::try_from(r.try_get::<i64, _>("workers")?).map_err(error)?,
                    pending: u32::try_from(r.try_get::<i64, _>("pending")?).map_err(error)?,
                })
            })
            .collect()
    }
    pub(super) async fn reservations(&self, ms: i64) -> SysResult<Vec<String>> {
        let (mut tx, now) = self.checked(false).await?;
        let ids=query_scalar("SELECT id FROM xihe_jobs WHERE state='staged' AND (deadline IS NULL OR deadline<=$1) ORDER BY id").bind(now.saturating_sub(ms)).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(ids)
    }
    pub(super) async fn abandon(&self, id: &str) -> SysResult<bool> {
        let (mut tx, _) = self.checked(false).await?;
        let n=query("UPDATE xihe_jobs SET state='failed',output='reservation abandoned',deadline=NULL WHERE id=$1 AND state='staged'").bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(n.rows_affected() == 1)
    }
    pub(super) async fn monitor(&self, cap: &str, after: i64) -> SysResult<serde_json::Value> {
        use serde_json::json;
        let (mut tx, now) = self.checked(false).await?;
        query("INSERT INTO xihe_streams VALUES($1,0) ON CONFLICT DO NOTHING")
            .bind(cap)
            .execute(&mut *tx)
            .await?;
        let latest = query_scalar("SELECT seq FROM xihe_streams WHERE cap=$1 FOR SHARE")
            .bind(cap)
            .fetch_one(&mut *tx)
            .await?;
        let events = query(
            "SELECT seq,state,worker FROM xihe_events
                            WHERE cap=$1 AND seq>$2 ORDER BY seq LIMIT 64",
        )
        .bind(cap)
        .bind(after)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|r| {
            Ok(json!({
                "seq":r.try_get::<i64,_>(0)?,
                "state":r.try_get::<String,_>(1)?,
                "worker":r.try_get::<Option<String>,_>(2)?
            }))
        })
        .collect::<SysResult<Vec<_>>>()?;
        let workers = query("SELECT w.worker,(SELECT COUNT(*) FROM xihe_jobs j
                             WHERE j.worker=w.worker AND j.capability=w.capability AND j.state='running')
                             FROM xihe_workers w WHERE w.capability=$1 AND w.seen>=$2
                             ORDER BY w.worker LIMIT 257")
            .bind(cap).bind(now-60000).fetch_all(&mut *tx).await?.into_iter()
            .map(|r| Ok(json!({
                "name":r.try_get::<String,_>(0)?,
                "running":r.try_get::<i64,_>(1)?
            }))).collect::<SysResult<Vec<_>>>()?;
        tx.commit().await?;
        Ok(control::snapshot(cap, after, latest, events, workers))
    }
    pub(super) async fn manage(&self, cap: &str, id: &str, retry: Option<&str>) -> SysResult<bool> {
        let (mut tx, _) = self.checked(false).await?;
        let result=match retry{
            None=>query("UPDATE xihe_jobs SET state='failed',output='cancelled by host',deadline=NULL WHERE id=$1 AND capability=$2 AND state IN ('queued','running')").bind(id).bind(cap).execute(&mut *tx).await?,
            Some(new_id)=>query("INSERT INTO xihe_jobs(id,capability,prompt,attempts,state) SELECT $3,capability,prompt,attempts,'queued' FROM xihe_jobs WHERE id=$1 AND capability=$2 AND state='failed' ON CONFLICT(id) DO NOTHING").bind(id).bind(cap).bind(new_id).execute(&mut *tx).await?
        };
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }
    pub(super) async fn submit(&self, jobs: Vec<Job>, state: &str) -> SysResult<Vec<bool>> {
        let (mut tx, now) = self.checked(false).await?;
        let mut fresh = Vec::with_capacity(jobs.len());
        for j in jobs {
            let created=query("INSERT INTO xihe_jobs(id,capability,prompt,attempts,state,deadline) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(id) DO NOTHING")
                .bind(&j.id).bind(&j.capability).bind(&j.prompt).bind(i64::from(j.max_attempts)).bind(state).bind((state=="staged").then_some(now)).execute(&mut *tx).await?.rows_affected()==1;
            if !created
                && job(
                    &query("SELECT id,capability,prompt,attempts FROM xihe_jobs WHERE id=$1")
                        .bind(&j.id)
                        .fetch_one(&mut *tx)
                        .await?,
                )? != j
            {
                return Err(error("conflicting job ID"));
            }
            fresh.push(created);
        }
        tx.commit().await?;
        Ok(fresh)
    }
    pub(super) async fn status(
        &self,
        ids: &[String],
        expected: Option<&[Job]>,
        activate: bool,
    ) -> SysResult<Vec<Option<JobState>>> {
        let (mut tx, _) = self.checked(false).await?;
        if activate && let Some(batch) = expected {
            let caps: Vec<_> = batch.iter().map(|j| j.capability.as_str()).collect();
            let prompts: Vec<_> = batch.iter().map(|j| j.prompt.as_str()).collect();
            let attempts: Vec<_> = batch.iter().map(|j| i64::from(j.max_attempts)).collect();
            query("UPDATE xihe_jobs j SET state='queued',deadline=NULL FROM unnest($1::text[],$2::text[],$3::text[],$4::bigint[]) AS b(id,cap,prompt,attempts)
             WHERE j.state='staged' AND j.id=b.id AND j.capability=b.cap AND j.prompt=b.prompt AND j.attempts=b.attempts")
             .bind(ids).bind(caps).bind(prompts).bind(attempts).execute(&mut *tx).await?;
        }
        let rows=query("SELECT id,state,worker,attempt,output,capability,prompt,attempts FROM unnest($1::text[]) WITH ORDINALITY AS req(id,pos)
            LEFT JOIN xihe_jobs USING(id) ORDER BY pos").bind(ids).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        rows.into_iter()
            .enumerate()
            .map(|(idx, r)| {
                let state = r.try_get::<Option<String>, _>("state")?;
                if let Some(jobs) = expected
                    && state.is_some()
                    && job(&r)? != jobs[idx]
                {
                    return Ok(None);
                }
                Ok(match state.as_deref() {
                    None | Some("staged") => None,
                    Some("queued") => Some(JobState::Queued),
                    Some("running") => Some(JobState::Running {
                        worker: r.try_get("worker")?,
                        attempt: u32::try_from(r.try_get::<i64, _>("attempt")?).map_err(error)?,
                    }),
                    Some("done") => Some(JobState::Finished(r.try_get("output")?)),
                    Some("failed") => Some(JobState::Failed(r.try_get("output")?)),
                    _ => return Err(error("invalid job state")),
                })
            })
            .collect()
    }
    pub(super) async fn handle(
        &self,
        worker: String,
        cap: String,
        req: Request,
    ) -> SysResult<Response> {
        let (mut tx, now) = self.checked(false).await?;
        let duration_ms = self.owner.lease_ms;
        if matches!(req, Request::Claim | Request::Renew { .. }) {
            query("INSERT INTO xihe_workers(worker,capability,seen) VALUES($1,$2,$3)
                ON CONFLICT(worker) DO UPDATE SET capability=excluded.capability,seen=greatest(xihe_workers.seen,excluded.seen)")
                .bind(&worker).bind(&cap).bind(now).execute(&mut *tx).await?;
        }
        let response = match req {
            Request::Control { .. } => Response::Ack(false),
            Request::Round { topic, ms, value } => {
                query("INSERT INTO xihe_rounds VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
                    .bind(&cap)
                    .bind(&topic)
                    .bind(now + ms)
                    .bind(ms)
                    .execute(&mut *tx)
                    .await?;
                let row=query("SELECT deadline,ms FROM xihe_rounds WHERE capability=$1 AND topic=$2 FOR UPDATE").bind(&cap).bind(&topic).fetch_one(&mut *tx).await?;
                let deadline: i64 = row.try_get("deadline")?;
                let now = clock(&mut tx).await?;
                if row.try_get::<i64, _>("ms")? != ms {
                    return Ok(Response::Ack(false));
                }
                if deadline > now
                    && let Some(value) = value
                {
                    query("INSERT INTO xihe_votes VALUES($1,$2,$3,1,$4) ON CONFLICT DO NOTHING")
                        .bind(cap)
                        .bind(topic)
                        .bind(worker)
                        .bind(value)
                        .execute(&mut *tx)
                        .await?;
                }
                Response::Window((deadline - now).max(0) as u64)
            }
            Request::Vote {
                topic,
                value,
                revision,
            } => {
                let n=query("INSERT INTO xihe_votes VALUES($1,$2,$3,$4,$5) ON CONFLICT(capability,topic,worker) DO UPDATE SET revision=excluded.revision,value=excluded.value WHERE xihe_votes.revision<excluded.revision")
                    .bind(cap).bind(topic).bind(worker).bind(revision).bind(value).execute(&mut *tx).await?;
                Response::Ack(n.rows_affected() == 1)
            }
            Request::Consensus { topic, quorum } => {
                if is_round_topic(&topic) {
                    let end: Option<i64> = query_scalar("SELECT deadline FROM xihe_rounds WHERE capability=$1 AND topic=$2 FOR SHARE")
                        .bind(&cap).bind(&topic).fetch_optional(&mut *tx).await?;
                    let now = clock(&mut tx).await?;
                    if end.is_none_or(|deadline| deadline > now) {
                        return Ok(Response::Consensus(None));
                    }
                }
                let answer=query_scalar("SELECT value FROM xihe_votes WHERE capability=$1 AND topic=$2 GROUP BY value HAVING COUNT(*)>=$3 AND COUNT(*)*2>(SELECT COUNT(*) FROM xihe_votes WHERE capability=$1 AND topic=$2)")
                    .bind(cap).bind(topic).bind(i64::from(quorum)).fetch_optional(&mut *tx).await?;
                Response::Consensus(answer)
            }
            Request::Model => {
                let row = query("SELECT revision,version FROM xihe_models WHERE capability=$1")
                    .bind(cap)
                    .fetch_optional(&mut *tx)
                    .await?;
                Response::Model(
                    row.map(|r| {
                        Ok::<_, sqlx::Error>(ModelVersion {
                            revision: r.try_get(0)?,
                            version: r.try_get(1)?,
                        })
                    })
                    .transpose()?,
                )
            }
            Request::Skill => {
                let tools: Option<String> = query_scalar(
                    "SELECT tools FROM xihe_skills WHERE capability=$1 AND tools IS NOT NULL",
                )
                .bind(cap)
                .fetch_optional(&mut *tx)
                .await?;
                Response::Skill(
                    tools
                        .map(|s| serde_json::from_str(&s))
                        .transpose()
                        .map_err(error)?,
                )
            }
            Request::Claim => {
                let row=query("UPDATE xihe_jobs SET state='running',worker=$1,deadline=$2,attempt=attempt+1
                    WHERE id=(SELECT id FROM xihe_jobs WHERE capability=$3 AND state='queued' ORDER BY seq LIMIT 1 FOR UPDATE SKIP LOCKED)
                    RETURNING id,capability,prompt,attempts,attempt").bind(worker).bind(now+duration_ms).bind(cap).fetch_optional(&mut *tx).await?;
                Response::Claimed(
                    row.map(|r| -> SysResult<Lease> {
                        Ok(Lease {
                            job: job(&r)?,
                            attempt: u32::try_from(r.try_get::<i64, _>("attempt")?)
                                .map_err(error)?,
                            duration_ms,
                        })
                    })
                    .transpose()?,
                )
            }
            Request::Renew { id, attempt } => {
                let n=query("UPDATE xihe_jobs SET deadline=greatest(deadline,$1) WHERE id=$2 AND attempt=$3 AND worker=$4 AND capability=$5 AND state='running' AND deadline>extract(epoch FROM clock_timestamp())*1000")
                    .bind(now+duration_ms).bind(id).bind(i64::from(attempt)).bind(worker).bind(cap).execute(&mut *tx).await?;
                Response::Ack(n.rows_affected() == 1)
            }
            Request::Complete {
                id,
                attempt,
                result,
            } => {
                let (state, text) = match result {
                    Ok(x) => ("done", x),
                    Err(x) => ("failed", x),
                };
                if text.len() > MAX_TEXT {
                    return Err(error("result too large"));
                }
                let n=query("UPDATE xihe_jobs SET state=$1,output=$2,deadline=NULL WHERE id=$3 AND attempt=$4 AND worker=$5 AND capability=$6 AND state='running' AND deadline>extract(epoch FROM clock_timestamp())*1000")
                    .bind(state).bind(text).bind(id).bind(i64::from(attempt)).bind(worker).bind(cap).execute(&mut *tx).await?;
                Response::Ack(n.rows_affected() == 1)
            }
        };
        tx.commit().await?;
        Ok(response)
    }
}

#[path = "postgres_checkpoint.rs"]
mod checkpoint;
pub(crate) use checkpoint::RemoteSlot;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    struct Server<'a> {
        root: &'a Path,
        name: &'static str,
        port: u16,
    }
    impl Server<'_> {
        fn dir(&self) -> std::path::PathBuf {
            self.root.join(self.name)
        }
        fn ctl(&self, action: &str) {
            let mut cmd = Command::new("pg_ctl");
            cmd.arg("-D").arg(self.dir()).args(["-w", "-t", "30"]);
            if action == "start" {
                cmd.arg("-l").arg(self.dir().join("postgres.log")).arg("-o").arg(format!("-k {} -p {} -c listen_addresses='' -c wal_level=replica -c max_wal_senders=4",self.root.display(),self.port));
            }
            assert!(cmd.arg(action).status().unwrap().success(), "{action}");
        }
        async fn open(&self) -> Coordinator {
            Coordinator::postgres(
                &format!(
                    "postgres://xihe@localhost:{}/postgres?host={}&sslmode=disable",
                    self.port,
                    self.root.display()
                ),
                Duration::from_millis(1200),
            )
            .await
            .unwrap()
        }
    }
    impl Drop for Server<'_> {
        fn drop(&mut self) {
            if self.dir().join("postmaster.pid").exists() {
                let _ = Command::new("pg_ctl")
                    .arg("-D")
                    .arg(self.dir())
                    .args(["-m", "fast", "-w", "stop"])
                    .status();
            }
        }
    }
    #[tokio::test]
    #[ignore = "requires local PostgreSQL binaries and Unix sockets"]
    async fn physical_standby_recovers_jobs_and_fences_old_attempts() {
        let tmp = tempfile::Builder::new()
            .prefix("xihe-pg-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = tmp.path();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let primary = Server {
            root,
            name: "p",
            port: 55431,
        };
        let standby = Server {
            root,
            name: "s",
            port: 55432,
        };
        assert!(
            Command::new("initdb")
                .args([
                    "--auth-local=trust",
                    "--auth-host=reject",
                    "-U",
                    "xihe",
                    "-D"
                ])
                .arg(primary.dir())
                .output()
                .unwrap()
                .status
                .success()
        );
        primary.ctl("start");
        let db = primary.open().await;
        let ttl = Duration::from_secs(3);
        assert!(
            Command::new("pg_basebackup")
                .arg("-h")
                .arg(root)
                .args([
                    "-p", "55431", "-U", "xihe", "-c", "fast", "-R", "-X", "stream", "-D"
                ])
                .arg(standby.dir())
                .status()
                .unwrap()
                .success()
        );
        standby.ctl("start");
        let round = r#"["round","ops",1]"#;
        let first = db
            .campaign("old", ttl)
            .await
            .unwrap()
            .unwrap()
            .with_topics(["format", round])
            .unwrap();
        crate::agent_cluster::tests::check_round_team(&first).await;
        first
            .store_jobs(vec![Job::new("abandoned", "deferred", "x")], true)
            .await
            .unwrap();
        assert_eq!(
            first.reservations(Duration::ZERO).await.unwrap(),
            ["abandoned"]
        );
        assert!(first.abandon_reservation("abandoned").await.unwrap());
        let control = ClusterControl::new(first.clone(), "ops")
            .unwrap()
            .allow_submit()
            .allow_management()
            .allow_monitor();
        let monitor = || ClusterAction::Monitor { after: 0 };
        assert_eq!(control.execute(monitor()).await.unwrap()["cursor"], 0);
        let ballot = |value: &str| Request::Round {
            topic: round.into(),
            ms: 2000,
            value: Some(value.into()),
        };
        let decision = || Request::Consensus {
            topic: round.into(),
            quorum: 2,
        };
        for (node, value) in [("one", "csv"), ("one", "xml"), ("two", "csv")] {
            assert!(
                matches!(first.handle(node.into(),"read".into(),ballot(value)).await.unwrap(),Response::Window(n) if n>0)
            );
        }
        assert!(matches!(
            first
                .handle("one".into(), "read".into(), decision())
                .await
                .unwrap(),
            Response::Consensus(None)
        ));
        control
            .execute(ClusterAction::Submit {
                id: "old".into(),
                prompt: "pg".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            control
                .execute(ClusterAction::Cancel { id: "old".into() })
                .await
                .unwrap()["cancelled"],
            true
        );
        assert_eq!(
            control
                .execute(ClusterAction::Retry {
                    id: "old".into(),
                    new_id: "new".into()
                })
                .await
                .unwrap()["inserted"],
            true
        );
        let staged = Job::new("pg-stage", "deferred", "task");
        first.store_jobs(vec![staged.clone()], true).await.unwrap();
        assert_eq!(first.status("pg-stage").await.unwrap(), None);
        assert_eq!(
            first.reconcile(&[staged], true).await.unwrap(),
            vec![Some(JobState::Queued)]
        );
        for w in ["one", "two"] {
            assert!(matches!(
                first
                    .handle(
                        w.into(),
                        "read".into(),
                        Request::Vote {
                            topic: "format".into(),
                            value: "csv".into(),
                            revision: 1
                        }
                    )
                    .await
                    .unwrap(),
                Response::Ack(true)
            ));
        }
        assert!(
            matches!(first.handle("one".into(),"read".into(),Request::Consensus{topic:"format".into(),quorum:2}).await.unwrap(), Response::Consensus(Some(value)) if value=="csv")
        );
        assert!(db.status("a").await.is_err());
        assert!(db.campaign("standby", ttl).await.unwrap().is_none());
        first.renew_primary().await.unwrap();
        let jobs = vec![
            Job::new("a", "read", "one").idempotent(2),
            Job::new("b", "read", "two"),
            Job::new("c", "read", "three"),
        ];
        assert_eq!(
            first.submit_many(jobs.clone()).await.unwrap(),
            vec![true; 3]
        );
        assert_eq!(first.submit_many(jobs).await.unwrap(), vec![false; 3]);
        assert_eq!(first.pg().unwrap().backlog("read").await.unwrap(), 3);
        let request = |req| first.handle("w".into(), "read".into(), req);
        for id in ["a", "b", "c"] {
            let Response::Claimed(Some(l)) = request(Request::Claim).await.unwrap() else {
                panic!()
            };
            assert_eq!(l.job.id, id);
        }
        assert!(matches!(
            request(Request::Renew {
                id: "a".into(),
                attempt: 1
            })
            .await
            .unwrap(),
            Response::Ack(true)
        ));
        assert!(matches!(
            request(Request::Complete {
                id: "c".into(),
                attempt: 1,
                result: Ok("ready".into())
            })
            .await
            .unwrap(),
            Response::Ack(true)
        ));
        assert_eq!(first.discover(ttl).await.unwrap()[0].pending, 2);
        let library = crate::TeamLibrary::new(2, 4);
        first.sync_skill_at("read", &library, 5).await.unwrap();
        first
            .publish_skill("read", &library, None, true)
            .await
            .unwrap();
        assert!(first.sync_skill_at("read", &library, 6).await.is_err());
        assert!(matches!(
            request(Request::Skill).await.unwrap(),
            Response::Skill(None)
        ));
        let plan = TrainingJob {
            id: "fit".into(),
            trainer: "train".into(),
            target: "read".into(),
            dataset: "data".into(),
            parent: None,
        };
        first.submit(plan.job().unwrap()).await.unwrap();
        let train = |req| first.handle("trainer".into(), "train".into(), req);
        assert!(matches!(
            train(Request::Claim).await.unwrap(),
            Response::Claimed(Some(_))
        ));
        assert!(matches!(
            train(Request::Complete {
                id: "fit".into(),
                attempt: 1,
                result: Ok("v1".into())
            })
            .await
            .unwrap(),
            Response::Ack(true)
        ));
        assert!(
            first
                .release_training(&plan, |v| v == "v1")
                .await
                .unwrap()
                .is_some()
        );
        let old = ModelVersion {
            revision: 1,
            version: "v1".into(),
        };
        let second = TrainingJob {
            id: "fit-2".into(),
            parent: Some(old.clone()),
            ..plan.clone()
        };
        first.submit(second.job().unwrap()).await.unwrap();
        assert!(matches!(
            train(Request::Claim).await.unwrap(),
            Response::Claimed(Some(_))
        ));
        assert!(matches!(
            train(Request::Complete {
                id: "fit-2".into(),
                attempt: 1,
                result: Ok("v2".into())
            })
            .await
            .unwrap(),
            Response::Ack(true)
        ));
        let current = first
            .release_training(&second, |v| v == "v2")
            .await
            .unwrap()
            .unwrap();
        let mut world = crate::World::new();
        let reader = world.spawn_with((
            crate::ReactAgent::new("reader", "").ask("open"),
            crate::Learning::new(),
        ));
        world.insert_resource(crate::Agenda::new(4));
        let checkpoint = first
            .checkpoint("agents")
            .unwrap()
            .encrypted([42; 32])
            .unwrap();
        checkpoint.save(&world).await.unwrap();
        assert!(
            first
                .checkpoint("agents")
                .unwrap()
                .save(&world)
                .await
                .is_err()
        );
        checkpoint.save(&world).await.unwrap();
        let task = world.get::<crate::ReactAgent>(reader).unwrap().task_id();
        crate::System::effect_barrier(&checkpoint)
            .unwrap()
            .record(&crate::WorldHandle::new(world), reader, task)
            .await
            .unwrap();
        let lsn: String = query_scalar("SELECT pg_current_wal_flush_lsn()::text")
            .fetch_one(first.pg().unwrap().pool)
            .await
            .unwrap();
        let replica = PgPool::connect(&format!(
            "postgres://xihe@localhost:55432/postgres?host={}&sslmode=disable",
            root.display()
        ))
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while !query_scalar::<_, bool>(
                "SELECT coalesce(pg_last_wal_replay_lsn()>=$1::text::pg_lsn,false)",
            )
            .bind(&lsn)
            .fetch_one(&replica)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(50)).await
            }
        })
        .await
        .unwrap();
        replica.close().await;
        primary.ctl("stop");
        standby.ctl("promote");
        let recovered = standby.open().await;
        let next = recovered
            .wait_primary("next", ttl, &crate::ecs_schedule::StopToken::new())
            .await
            .unwrap()
            .unwrap();
        assert!(next.epoch() > first.epoch());
        let next = next.with_topics(["format", round]).unwrap();
        let events = ClusterControl::new(next.clone(), "ops")
            .unwrap()
            .allow_monitor()
            .execute(monitor())
            .await
            .unwrap();
        assert_eq!(events["cursor"], 3);
        assert_eq!(events["events"][1]["state"], "failed");
        for node in ["three", "four"] {
            assert!(matches!(
                next.handle(node.into(), "read".into(), ballot("xml"))
                    .await
                    .unwrap(),
                Response::Window(0)
            ));
        }
        assert!(
            matches!(next.handle("one".into(),"read".into(),decision()).await.unwrap(),Response::Consensus(Some(value)) if value=="csv")
        );
        assert!(
            matches!(next.handle("one".into(),"read".into(),Request::Model).await.unwrap(),
            Response::Model(Some(v)) if v==current)
        );
        assert!(
            next.release_training(&plan, |_| true)
                .await
                .unwrap()
                .is_none()
        );
        let previous = next
            .rollback_training("read", &current, &old, |v| v == "v1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            previous,
            ModelVersion {
                revision: 3,
                version: "v1".into()
            }
        );
        assert!(
            next.release_training(&second, |_| true)
                .await
                .unwrap()
                .is_none()
        );
        let mut restored = crate::World::new();
        let owner = next
            .checkpoint("agents")
            .unwrap()
            .encrypted([42; 32])
            .unwrap();
        let ids = owner.restore(&mut restored).await.unwrap();
        assert!(restored.resource::<crate::Agenda>().is_some());
        assert!(restored.get::<crate::Learning>(ids["reader"]).is_some());
        assert_eq!(
            restored
                .get::<crate::ReactAgent>(ids["reader"])
                .unwrap()
                .status(),
            crate::AgentStatus::Failed
        );
        let mut other = crate::World::new();
        let takeover = next
            .checkpoint("agents")
            .unwrap()
            .encrypted([42; 32])
            .unwrap();
        takeover.restore(&mut other).await.unwrap();
        assert!(owner.save(&restored).await.is_err());
        takeover.save(&other).await.unwrap();
        assert!(next.sync_skill_at("read", &library, 4).await.is_err());
        assert_eq!(
            next.status_many(&["c".into(), "a".into(), "b".into(), "d".into()])
                .await
                .unwrap(),
            vec![
                Some(JobState::Finished("ready".into())),
                Some(JobState::Queued),
                Some(JobState::Failed("lease expired".into())),
                None
            ]
        );
        let request = |req| next.handle("w".into(), "read".into(), req);
        assert!(matches!(
            request(Request::Claim).await.unwrap(),
            Response::Claimed(Some(Lease { attempt: 2, .. }))
        ));
        for attempt in [1, 2] {
            let Response::Ack(ok) = request(Request::Complete {
                id: "a".into(),
                attempt,
                result: Ok("done".into()),
            })
            .await
            .unwrap() else {
                panic!()
            };
            assert_eq!(ok, attempt == 2)
        }
    }
}
