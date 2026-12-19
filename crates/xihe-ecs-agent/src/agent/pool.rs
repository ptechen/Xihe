//! 一个世界共享的模型与工具配额。许可随 future 释放，等待者不持有 World 锁。

use super::LlmService;
use futures::future::BoxFuture;
use std::{
    collections::HashMap,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) struct ModelPermit {
    pub(crate) id: String,
    _local: Option<OwnedSemaphorePermit>,
    _global: Option<OwnedSemaphorePermit>,
}

/// 调用者选择的 ReAct 并发上限及具名模型路由。
///
/// 未安装此资源时维持原有的无限并发。显式安装 `ExecutionPool::default()`
/// 时，每个 ReAct 最多推进 32 个步骤，共享 8 个模型和 8 个工具名额。
/// 克隆同一池可让多个 World 共享模型与工具配额。
#[derive(Clone, Debug)]
pub struct ExecutionPool {
    pub(crate) active: usize,
    global: Option<Arc<Semaphore>>,
    tools: Option<Arc<Semaphore>>,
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
            global: Some(permits(models)),
            tools: Some(permits(tools)),
            tool_limit: tools.max(1),
            routes: Arc::default(),
        }
    }

    /// 由上层自行管理背压时关闭 ReAct 并发限制。每任务的 Guardrails 仍然生效。
    pub fn unlimited() -> Self {
        Self {
            active: usize::MAX,
            global: None,
            tools: None,
            tool_limit: usize::MAX,
            routes: Arc::default(),
        }
    }

    /// 将指定模型 ID 绑定到服务，并单独限制该模型的并发。
    /// Agent 自带的服务优先，未匹配的模型使用 World 默认服务。
    pub fn register(&mut self, model: impl Into<String>, service: LlmService, limit: usize) {
        Arc::make_mut(&mut self.routes).insert(model.into(), (service, permits(limit)));
    }

    pub(crate) fn service(&self, model: Option<&str>) -> Option<LlmService> {
        self.routes.get(model?).map(|(service, _)| service.clone())
    }

    #[cfg(test)]
    pub(crate) async fn model(&self, id: &str) -> ModelPermit {
        let mut requests = ModelRequests::default();
        std::future::poll_fn(|cx| match requests.poll(self, 0, id, cx) {
            Admission::Granted(permit) => Poll::Ready(permit),
            _ => Poll::Pending,
        })
        .await
    }

    pub(crate) async fn tool(&self) -> Option<OwnedSemaphorePermit> {
        Some(acquire(self.tools.clone()?).await)
    }
}

fn permits(n: usize) -> Arc<Semaphore> {
    Arc::new(Semaphore::new(n.clamp(1, Semaphore::MAX_PERMITS)))
}

async fn acquire(gate: Arc<Semaphore>) -> OwnedSemaphorePermit {
    gate.acquire_owned()
        .await
        .expect("private semaphore is never closed")
}

type Request = BoxFuture<'static, OwnedSemaphorePermit>;

fn request(gate: &Arc<Semaphore>) -> Request {
    Box::pin(acquire(gate.clone()))
}

struct Candidate {
    ticket: u64,
    local: Option<OwnedSemaphorePermit>,
    global: Request,
}

// 一个调度器只排一次全局许可。归还许可时再按票号选择可用模型，避免低优先级
// 模型提前占据全局等待队列。局部许可仍然按模型独立等待。
#[derive(Default)]
pub(super) struct ModelRequests {
    local: HashMap<u64, Request>,
    candidate: Option<Candidate>,
}

pub(super) enum Admission {
    LocalBusy,
    GlobalBusy,
    Granted(ModelPermit),
}

impl ModelRequests {
    pub(super) fn cancel(&mut self, ticket: u64) {
        self.local.remove(&ticket);
        if self.candidate.as_ref().is_some_and(|c| c.ticket == ticket) {
            self.candidate = None;
        }
    }

    // 调用方按队首票号升序轮询。更早的模型刚刚可用时继承原来的全局排队位置。
    pub(super) fn poll(
        &mut self,
        pool: &ExecutionPool,
        ticket: u64,
        id: &str,
        cx: &mut Context<'_>,
    ) -> Admission {
        if self.candidate.as_ref().is_none_or(|c| c.ticket != ticket) {
            let local = if let Some((_, gate)) = pool.routes.get(id) {
                let waiting = self.local.entry(ticket).or_insert_with(|| request(gate));
                let Poll::Ready(permit) = waiting.as_mut().poll(cx) else {
                    return Admission::LocalBusy;
                };
                self.local.remove(&ticket);
                Some(permit)
            } else {
                None
            };
            // 仅为显式配额排队。无限全局配额下仍需遵守单独注册的路由限制。
            let Some(gate) = &pool.global else {
                return Admission::Granted(ModelPermit {
                    id: id.to_owned(),
                    _local: local,
                    _global: None,
                });
            };
            let global = self
                .candidate
                .take()
                .map(|c| c.global)
                .unwrap_or_else(|| request(gate));
            self.candidate = Some(Candidate {
                ticket,
                local,
                global,
            });
        }
        let candidate = self.candidate.as_mut().expect("eligible model");
        let Poll::Ready(global) = candidate.global.as_mut().poll(cx) else {
            return Admission::GlobalBusy;
        };
        let local = self.candidate.take().expect("eligible model").local;
        Admission::Granted(ModelPermit {
            id: id.to_owned(),
            _local: local,
            _global: Some(global),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_skips_global_permits_and_honors_explicit_routes() {
        let mut pool = ExecutionPool::unlimited();
        pool.register(
            "limited",
            LlmService::from_provider(crate::MockProvider::text("ok")),
            1,
        );
        assert!(pool.tool().await.is_none());
        let first = pool.model("limited").await;
        assert!(first._global.is_none());
        let mut next = Box::pin(pool.model("limited"));
        assert!(futures::poll!(&mut next).is_pending());
        assert!(pool.model("free").await._global.is_none());
        drop(first);
        assert!(futures::poll!(&mut next).is_ready());
    }
}
