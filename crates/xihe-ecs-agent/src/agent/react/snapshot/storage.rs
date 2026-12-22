use super::*;

pub(super) enum Storage {
    Local(DatabaseWorker),
    #[cfg(feature = "postgres")]
    Shared(crate::agent_cluster::RemoteSlot),
}

/// 仅在快照和宿主绑定全部通过验证后接管远端修订。
pub(super) enum Lease<'a> {
    Local(std::marker::PhantomData<&'a ()>),
    #[cfg(feature = "postgres")]
    Shared(
        &'a crate::agent_cluster::RemoteSlot,
        crate::agent_cluster::ReadVersion,
    ),
}
impl Lease<'_> {
    pub(super) async fn acquire(self, _slot: &str) -> SysResult {
        match self {
            Self::Local(_) => Ok(()),
            #[cfg(feature = "postgres")]
            Self::Shared(remote, version) => remote.take(_slot, version).await,
        }
    }
}

pub(super) trait CheckpointStore {
    async fn mark(
        &self,
        slot: &str,
        name: String,
        assignments: impl std::ops::Deref<Target = Assignments> + Send,
    ) -> SysResult;
    async fn commit(
        &self,
        slot: String,
        guard: Protection,
        assignments: OwnedRwLockWriteGuard<Assignments>,
        encode: impl FnOnce() -> SysResult<(Vec<u8>, Assignments)> + Send + 'static,
    ) -> SysResult;
    async fn read(
        &self,
        slot: &str,
        decode: impl FnOnce(Vec<u8>, HashSet<String>) -> SysResult<State> + Send + 'static,
    ) -> SysResult<(State, Lease<'_>)>;
}

impl CheckpointStore for Storage {
    async fn mark(
        &self,
        slot: &str,
        name: String,
        assignments: impl std::ops::Deref<Target = Assignments> + Send,
    ) -> SysResult {
        match self {
            #[cfg(feature = "postgres")]
            Self::Shared(remote) => {
                // 远程写入完成前不能替换索引。
                let result = remote.mark(slot, &name).await;
                drop(assignments);
                result
            }
            Self::Local(worker) => {
                // SQLite 工作线程同步入队，同一连接按提交次序处理。
                let slot = slot.to_owned();
                let ack = worker.submit(move |connection| {
                    connection
                        .execute(
                            "INSERT INTO xihe_effects(slot,agent) VALUES (?1,?2)
                     ON CONFLICT(slot,agent) DO NOTHING",
                            params![slot, name],
                        )
                        .map_err(error)?;
                    Ok(())
                });
                drop(assignments);
                ack.await
            }
        }
    }

    async fn commit(
        &self,
        slot: String,
        guard: Protection,
        assignments: OwnedRwLockWriteGuard<Assignments>,
        encode: impl FnOnce() -> SysResult<(Vec<u8>, Assignments)> + Send + 'static,
    ) -> SysResult {
        let mut assignments = assignments;
        match self {
            #[cfg(feature = "postgres")]
            Self::Shared(remote) => {
            let (payload, tasks) = tokio::task::spawn_blocking(encode).await.map_err(error)??;
            remote.write(&slot, payload).await?;
            *assignments = tasks;
                Ok(())
            }
            Self::Local(worker) => worker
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

    async fn read(
        &self,
        slot: &str,
        decode: impl FnOnce(Vec<u8>, HashSet<String>) -> SysResult<State> + Send + 'static,
    ) -> SysResult<(State, Lease<'_>)> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Shared(remote) => {
                let (bytes, effects, revision) = remote.load(slot).await?;
                let state = tokio::task::spawn_blocking(move || decode(bytes, effects))
                    .await
                    .map_err(error)??;
                Ok((state, Lease::Shared(remote, revision)))
            }
            Self::Local(worker) => {
                let slot = slot.to_owned();
                let state = worker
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
                    .await?;
                Ok((state, Lease::Local(std::marker::PhantomData)))
            }
        }
    }
}
