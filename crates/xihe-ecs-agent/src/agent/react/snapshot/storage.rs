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
                    connection.mark_effect(params![slot, name]).map_err(error)?;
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
                let (payload, tasks) =
                    tokio::task::spawn_blocking(encode).await.map_err(error)??;
                remote.write(&slot, payload).await?;
                *assignments = tasks;
                Ok(())
            }
            Self::Local(worker) => {
                worker
                    .submit(move |connection| {
                        let (payload, tasks) = encode()?;
                        connection.replace_checkpoint(
                            &slot,
                            protection::HEADER,
                            &payload,
                            |prior| guard.open(&slot, prior).map(|_| ()),
                            error,
                        )?;
                        *assignments = tasks;
                        Ok(())
                    })
                    .await
            }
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
                        let (version, bytes, effects) =
                            connection.load_checkpoint(&slot).map_err(error)?;
                        if version != 1 {
                            return Err(error("unsupported checkpoint version"));
                        }
                        decode(bytes, effects)
                    })
                    .await?;
                Ok((state, Lease::Local(std::marker::PhantomData)))
            }
        }
    }
}
