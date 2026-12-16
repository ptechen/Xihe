//! 一个世界共享的模型与工具配额。许可随 future 释放，等待者不持有 World 锁。

use super::LlmService;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) struct ModelPermit {
    pub(crate) id: String,
    _local: Option<OwnedSemaphorePermit>,
    _global: OwnedSemaphorePermit,
}

/// 调用者选择的 ReAct 并发上限及具名模型路由。
///
/// 未安装此资源时维持原有的无限并发。显式安装 `ExecutionPool::default()`
/// 时，每个 ReAct 最多推进 32 个步骤，共享 8 个模型和 8 个工具名额。
/// 克隆同一池可让多个 World 共享模型与工具配额。
#[derive(Clone, Debug)]
pub struct ExecutionPool {
    pub(crate) active: usize,
    global: Arc<Semaphore>,
    tools: Arc<Semaphore>,
    pub(crate) tool_limit: usize,
    routes: Arc<HashMap<String, (LlmService, Arc<Semaphore>)>>,
}

impl Default for ExecutionPool {
    fn default() -> Self {
        Self::new(32, 8, 8)
    }
}

impl ExecutionPool {
    /// 每个 ReAct 系统同时推进的步骤数、全局模型请求数和全局工具调用数。零按一处理。
    pub fn new(active: usize, models: usize, tools: usize) -> Self {
        Self {
            active: active.max(1),
            global: permits(models),
            tools: permits(tools),
            tool_limit: tools.max(1),
            routes: Arc::default(),
        }
    }

    /// 由上层自行管理背压时关闭 ReAct 并发限制。每任务的 Guardrails 仍然生效。
    pub fn unlimited() -> Self {
        Self::new(usize::MAX, Semaphore::MAX_PERMITS, Semaphore::MAX_PERMITS)
    }

    /// 将指定模型 ID 绑定到服务，并单独限制该模型的并发。
    /// Agent 自带的服务优先，未匹配的模型使用 World 默认服务。
    pub fn register(&mut self, model: impl Into<String>, service: LlmService, limit: usize) {
        Arc::make_mut(&mut self.routes).insert(model.into(), (service, permits(limit)));
    }

    pub(crate) fn service(&self, model: Option<&str>) -> Option<LlmService> {
        self.routes.get(model?).map(|(service, _)| service.clone())
    }

    pub(crate) async fn model(&self, id: &str) -> ModelPermit {
        // 先等特定模型再等全局，以免慢模型占住其他服务的全局名额。
        let local = match self.routes.get(id) {
            Some((_, gate)) => Some(acquire(gate).await),
            None => None,
        };
        ModelPermit {
            id: id.to_owned(),
            _local: local,
            _global: acquire(&self.global).await,
        }
    }

    pub(crate) async fn tool(&self) -> OwnedSemaphorePermit {
        acquire(&self.tools).await
    }
}

fn permits(n: usize) -> Arc<Semaphore> {
    Arc::new(Semaphore::new(n.clamp(1, Semaphore::MAX_PERMITS)))
}

async fn acquire(gate: &Arc<Semaphore>) -> OwnedSemaphorePermit {
    gate.clone()
        .acquire_owned()
        .await
        .expect("private semaphore is never closed")
}
