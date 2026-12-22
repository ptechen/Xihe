//! 单写者共享检查点。任期隔离旧主，槽位修订号隔离同一任期的过期句柄。
use super::*;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicI64, Ordering},
};

pub(crate) struct RemoteSlot {
    leader: Coordinator,
    revision: AtomicI64,
}

impl Coordinator {
    /// 给当前 PostgreSQL 主节点创建检查点句柄。已有槽位应先恢复到空 World。
    /// 每次接管都要使用新句柄，同一进程内用 clone 共享一个写入者。
    pub fn checkpoint(&self, slot: impl Into<String>) -> SysResult<crate::RuntimeCheckpoint> {
        let slot = slot.into();
        if !valid_key(&slot) || self.epoch().is_none() || self.pg().is_none() {
            return Err(error("expected a PostgreSQL primary and a valid slot"));
        }
        Ok(crate::RuntimeCheckpoint::shared(
            slot,
            RemoteSlot {
                leader: self.clone(),
                revision: AtomicI64::new(0),
            },
        ))
    }
}
impl RemoteSlot {
    async fn transaction(&self) -> SysResult<Tx> {
        let (tx, _) = self
            .leader
            .pg()
            .ok_or_else(|| error("expected postgres"))?
            .checked(false)
            .await?;
        Ok(tx)
    }
    pub(crate) async fn mark(&self, slot: &str, agent: &str) -> SysResult {
        let mut tx = self.transaction().await?;
        let n=query("UPDATE xihe_checkpoints SET effects=CASE WHEN $1=ANY(effects) THEN effects ELSE array_append(effects,$1) END WHERE slot=$2 AND revision=$3")
            .bind(agent).bind(slot).bind(self.revision.load(Ordering::Acquire)).execute(&mut *tx).await?;
        if n.rows_affected() != 1 {
            return Err(error("stale checkpoint intent"));
        }
        Ok(tx.commit().await?)
    }
    pub(crate) async fn write(&self, slot: &str, payload: Vec<u8>) -> SysResult {
        let mut tx = self.transaction().await?;
        let expected = self.revision.load(Ordering::Acquire);
        let next: Option<i64> = if expected == 0 {
            query_scalar("INSERT INTO xihe_checkpoints(slot,version,revision,payload) VALUES($1,1,1,$2) ON CONFLICT(slot) DO NOTHING RETURNING revision")
                .bind(slot).bind(payload).fetch_optional(&mut *tx).await?
        } else {
            query_scalar("UPDATE xihe_checkpoints SET payload=$1,revision=revision+1,effects='{}' WHERE slot=$2 AND revision=$3 RETURNING revision")
                .bind(payload).bind(slot).bind(expected).fetch_optional(&mut *tx).await?
        };
        let revision = next.ok_or_else(|| error("restore checkpoint before writing this slot"))?;
        tx.commit().await?;
        self.revision.store(revision, Ordering::Release);
        Ok(())
    }
    pub(crate) async fn load(
        &self,
        slot: &str,
    ) -> SysResult<(Vec<u8>, HashSet<String>, ReadVersion)> {
        if self.revision.load(Ordering::Acquire) != 0 {
            return Err(error("use a new handle for checkpoint takeover"));
        }
        let mut tx = self.transaction().await?;
        let row = query(
            "SELECT revision,payload,effects FROM xihe_checkpoints WHERE slot=$1 AND version=1",
        )
        .bind(slot)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| error("missing or unsupported checkpoint"))?;
        let data = row.try_get("payload")?;
        let version = ReadVersion {
            revision: row.try_get("revision")?,
            effects: row.try_get("effects")?,
        };
        tx.commit().await?;
        Ok((data, version.effects.iter().cloned().collect(), version))
    }
    // 完成反序列化和服务绑定之后再争取写权限。期间新增的执行意图也会令接管失败。
    pub(crate) async fn take(&self, slot: &str, version: ReadVersion) -> SysResult {
        let mut tx = self.transaction().await?;
        let revision = query_scalar(
            "UPDATE xihe_checkpoints SET revision=revision+1
            WHERE slot=$1 AND version=1 AND revision=$2 AND effects=$3 RETURNING revision",
        )
        .bind(slot)
        .bind(version.revision)
        .bind(version.effects)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| error("checkpoint changed during restore"))?;
        tx.commit().await?;
        self.revision.store(revision, Ordering::Release);
        Ok(())
    }
}

pub(crate) struct ReadVersion {
    revision: i64,
    effects: Vec<String>,
}
