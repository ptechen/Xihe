//! 手动检查点只绑定到相应的 World，随列视图及驱动器的所有权转移而保留。
use arc_swap::ArcSwapOption;
use std::sync::Arc;

use crate::{Entity, WorldHandle, ecs_schedule::SysResult};

/// 需要在外部副作用开始前完成的持久化操作。
#[async_trait::async_trait]
pub trait EffectSink: Send + Sync {
    /// 在远程任务变为可领取前，保存当前任务图。非快照型工具屏障无需处理。
    #[cfg(feature = "cluster")]
    async fn prepare_dispatch(&self, _world: &WorldHandle) -> SysResult {
        Ok(())
    }
    /// 记录当前实体与任务的执行意图。失败时调用方必须放弃执行。
    async fn record(&self, world: &WorldHandle, entity: Entity, task_id: u64) -> SysResult;
}

/// 可在多个系统之间共享的执行前持久化操作。
pub type EffectBarrier = Arc<dyn EffectSink>;

#[derive(Clone, Default)]
pub(crate) struct Binding(Arc<ArcSwapOption<EffectBarrier>>);

impl Binding {
    pub(crate) fn set(&self, sink: Option<EffectBarrier>) {
        self.0.store(sink.map(Arc::new));
    }

    pub(crate) fn get(&self) -> Option<EffectBarrier> {
        self.0.load().as_deref().cloned()
    }
}

impl std::fmt::Debug for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Binding")
            .field("active", &self.get().is_some())
            .finish()
    }
}
