//! 外部写入的执行意图。宿主为每个逻辑副作用提供跨恢复稳定的唯一键。
use crate::{
    Tool, ToolContext, ToolOutcome, ToolRegistry,
    agent_llm::{ToolCall, ToolDescriptor},
    ecs_schedule::{SysResult, SystemError},
    sql_worker::DatabaseWorker,
};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};
use xihe_sqlite::OperationsStore as _;
use xihe_sqlite::{OptionalExtension, Store, params};

/// 账本只存操作键、请求指纹和凭据摘要。未知结果不自动重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationStatus {
    /// 意图已落盘。仍在执行或需要人工核实。
    Pending,
    /// 已执行，含结果或外部对账凭据的 SHA-256。
    Completed(String),
    /// 宿主独立核实未执行。重试需要新授权键。
    NotApplied,
}

/// 一个数据库对应一个信任域。所有进程共享消耗上限、暂停和不可逆撤权状态。
#[derive(Clone)]
pub struct OperationLedger(DatabaseWorker);
fn db_error(error: impl std::fmt::Display) -> SystemError {
    SystemError::new("operation-ledger", error.to_string())
}
impl OperationLedger {
    /// 重新打开不会重置预算。上限与已有设置不符时拒绝启动。
    pub fn open(path: impl AsRef<Path>, budget: u32, capacity: u32) -> SysResult<Self> {
        if budget == 0 || capacity == 0 {
            return Err(db_error("positive limits required"));
        }
        let c = Store::open(path).map_err(db_error)?;
        c.init_operations().map_err(db_error)?;
        c.configure_operations(params![budget, capacity])
            .map_err(db_error)?;
        let matches: bool = c
            .check_policy(params![budget, capacity])
            .map_err(db_error)?;
        if !matches {
            return Err(db_error("operation policy changed"));
        }
        Ok(Self(DatabaseWorker::start(c, "operation-ledger")?))
    }
    /// 控制新的写入。在途操作仍需完成或对账。
    pub async fn pause(&self, paused: bool) -> SysResult {
        self.0
            .submit(move |c| {
                c.pause_operations(xihe_sqlite::params![paused])
                    .map_err(db_error)?;
                Ok(())
            })
            .await
    }
    /// 持久撤销一个授权键，恢复旧 World 也不能重新使用。
    pub async fn revoke(&self, id: String) -> SysResult {
        self.0
            .submit(move |c| {
                c.revoke_operation(xihe_sqlite::params![id])
                    .map_err(db_error)?;
                Ok(())
            })
            .await
    }
    /// 读取执行状态，None 表示没有执行意图。
    pub async fn status(&self, id: &str) -> SysResult<Option<OperationStatus>> {
        let id = id.to_owned();
        self.0
            .submit(move |c| {
                c.operation_receipt(xihe_sqlite::params![id], |r| {
                    Ok(match r.get::<Option<String>>(0)? {
                        None => OperationStatus::Pending,
                        Some(v) if v.is_empty() => OperationStatus::NotApplied,
                        Some(v) => OperationStatus::Completed(v),
                    })
                })
                .optional()
                .map_err(db_error)
            })
            .await
    }
    /// 查询所有需对账的操作键与请求指纹。
    pub async fn pending(&self) -> SysResult<Vec<(String, String)>> {
        self.0
            .submit(|c| {
                c.pending_operations([])
                    .map_err(db_error)?
                    .collect::<xihe_sqlite::Result<_>>()
                    .map_err(db_error)
            })
            .await
    }
    /// 原执行者已停止且宿主已独立核实后提交凭据。None 表示确认未执行。
    pub async fn reconcile(&self, id: &str, proof: Option<&[u8]>) -> SysResult<bool> {
        if proof.is_some_and(|p| p.is_empty()) {
            return Err(db_error("missing proof"));
        }
        let digest = proof
            .map(|p| format!("{:x}", Sha256::digest(p)))
            .unwrap_or_default();
        let id = id.to_owned();
        self.0
            .submit(move |c| {
                Ok(c.reconcile_operation(params![digest, id])
                    .map_err(db_error)?
                    == 1)
            })
            .await
    }
    /// 把一次性授权绑定到注册表中的工具实例。已有审批与 ReAct 预算仍然生效。
    pub fn protect(&self, tools: &mut ToolRegistry, name: &str, id: &str) -> SysResult {
        if id.trim().is_empty() || id.len() > 256 {
            return Err(db_error("invalid operation key"));
        }
        let inner = tools
            .get(name)
            .cloned()
            .ok_or_else(|| db_error("unknown tool"))?;
        if inner.readonly() {
            return Err(db_error("expected effectful tool"));
        }
        tools.register(Guarded {
            inner,
            ledger: self.clone(),
            id: id.to_owned(),
        });
        Ok(())
    }

    async fn reserve(&self, id: String, request: String) -> SysResult<bool> {
        self.0
            .submit(move |c| {
                let changed = c
                    .reserve_operation(params![id, request])
                    .map_err(db_error)?;
                Ok(changed == 1)
            })
            .await
    }
}

struct Guarded {
    inner: Arc<dyn Tool>,
    ledger: OperationLedger,
    id: String,
}
#[async_trait::async_trait]
impl Tool for Guarded {
    fn descriptor(&self) -> ToolDescriptor {
        self.inner.descriptor()
    }
    fn requires_approval(&self) -> bool {
        true
    }
    async fn run(&self, ctx: &ToolContext, c: &ToolCall) -> ToolOutcome {
        let request = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(&c.name, &c.arguments)).unwrap())
        );
        if !matches!(
            self.ledger.reserve(self.id.clone(), request).await,
            Ok(true)
        ) {
            return ToolOutcome::refused(
                "operation not authorized, already reserved or unavailable",
            );
        }
        let outcome = self.inner.run(ctx, c).await;
        if outcome.ok
            && !matches!(
                self.ledger
                    .reconcile(
                        &self.id,
                        Some(&serde_json::to_vec(&outcome.payload).unwrap())
                    )
                    .await,
                Ok(true)
            )
        {
            return ToolOutcome::error("operation requires reconciliation");
        }
        outcome
    }
}
