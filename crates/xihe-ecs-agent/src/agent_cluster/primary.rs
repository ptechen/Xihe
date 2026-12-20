//! 协调器主备。任期校验与状态变更在同一个写事务内。
use super::*;
use crate::ecs_schedule::StopToken;

pub(super) fn now() -> SysResult<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(error)?;
    i64::try_from(elapsed.as_millis()).map_err(error)
}
pub(super) fn check(tx: &Transaction<'_>, term: Option<(i64, i64)>, now: i64) -> SysResult {
    let current = tx
        .query_row(
            "SELECT term,deadline FROM xihe_primary WHERE slot=1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(error)?;
    match (current, term) {
        (None, None) => Ok(()),
        (Some((epoch, deadline)), Some((id, _))) if id == epoch && deadline > now => Ok(()),
        _ => Err(SystemError::retryable(
            "cluster",
            "coordinator is not the current primary",
        )),
    }
}

impl Coordinator {
    /// 获取有期限的主身份。首次成功后该数据库永久强制检查任期，旧句柄无法继续读写任务。
    pub async fn campaign(&self, node: &str, ttl: Duration) -> SysResult<Option<Self>> {
        if !valid_key(node) || !LEASE_MS.contains(&ttl.as_millis()) {
            return Err(error("invalid primary identity or ttl"));
        }
        let node = node.to_owned();
        let ms = ttl.as_millis() as i64;
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.campaign(node, ms).await;
        }
        let term=self.sqlite()?.submit(move |db|{
            let tx=db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(error)?;
            let now=now()?;
            let term=tx.query_row("INSERT INTO xihe_primary VALUES(1,1,?1,?2)
                ON CONFLICT(slot) DO UPDATE SET term=term+1,node=excluded.node,deadline=excluded.deadline
                WHERE deadline<=?3 RETURNING term",params![node,now+ms,now],|r|r.get::<_,i64>(0)).optional().map_err(error)?;
            tx.commit().map_err(error)?;
            Ok(term)
        }).await?;
        Ok(term.map(|epoch| Self {
            term: Some((epoch, ms)),
            ..self.clone()
        }))
    }

    /// 等待接管。先拿到主身份再绑定服务端口，避免备用进程接受请求。
    pub async fn wait_primary(
        &self,
        node: &str,
        ttl: Duration,
        stop: &StopToken,
    ) -> SysResult<Option<Self>> {
        while !stop.is_stopped() {
            match self.campaign(node, ttl).await {
                Ok(Some(primary)) => return Ok(Some(primary)),
                Ok(None) => {}
                Err(e) if e.retryable => tracing::warn!(%e,"primary acquisition delayed"),
                Err(e) => return Err(e),
            }
            tokio::select! {_=stop.wait()=>break,_=tokio::time::sleep(ttl/3)=>{}}
        }
        Ok(None)
    }

    /// 自动竞选、续期并在失去任期时取消本轮工作。宿主必须使用传入的带任期句柄。
    /// 可重试错误重回竞选，正常结束或不可重试错误退出。宿主任务应可安全取消。
    pub async fn supervise<F: std::future::Future<Output = SysResult>>(
        &self,
        node: &str,
        ttl: Duration,
        stop: &StopToken,
        mut serve: impl FnMut(Self) -> F,
    ) -> SysResult {
        while let Some(primary) = self.wait_primary(node, ttl, stop).await? {
            let work = serve(primary.clone());
            tokio::pin!(work);
            let heartbeat = async {
                loop {
                    tokio::time::sleep(ttl / 3).await;
                    match tokio::time::timeout(ttl / 3, primary.renew_primary()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => return Err(e),
                        Err(_) => {
                            return Err(SystemError::retryable(
                                "cluster",
                                "primary renewal timeout",
                            ));
                        }
                    }
                }
            };
            let result =
                tokio::select! {biased; _=stop.wait()=>return Ok(()),r=heartbeat=>r,r=&mut work=>r};
            match result {
                Err(e) if e.retryable => tracing::warn!(%e,"rejoining election"),
                other => return other,
            }
        }
        Ok(())
    }
    /// 已获取的任期编号。任期是否仍有效由每个事务重新核实。
    pub fn epoch(&self) -> Option<i64> {
        self.term.map(|(term, _)| term)
    }

    /// 非 TLS 服务的调用方需定期续期。serve 自动在约三分之一租期时续期。
    pub async fn renew_primary(&self) -> SysResult {
        let (_, ttl) = self.term.ok_or_else(|| error("missing primary term"))?;
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.renew(ttl).await;
        }
        self.transaction(move |tx, now| {
            tx.execute(
                "UPDATE xihe_primary SET deadline=?1 WHERE slot=1",
                [now + ttl],
            )
            .map_err(error)?;
            Ok(())
        })
        .await
    }

    /// 生成一致的离线恢复副本。路径必须由宿主控制。恢复前必须停止原库所有写入者。
    pub async fn backup(&self, path: impl AsRef<Path>) -> SysResult {
        let dest = path.as_ref().to_owned();
        if !dest.is_absolute() || dest.exists() {
            return Err(error("backup requires a new absolute path"));
        }
        self.transaction(|_, _| Ok(())).await?;
        self.sqlite()?
            .submit(move |db| {
                let mut create = std::fs::OpenOptions::new();
                create.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    create.mode(0o600);
                }
                let path = dest.to_str().ok_or_else(|| error("invalid backup path"))?;
                drop(create.open(&dest).map_err(error)?);
                db.execute("VACUUM INTO ?1", [path]).map_err(error)?;
                Ok(())
            })
            .await
    }
}
