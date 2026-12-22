//! 宿主限定能力和操作权限的集群控制。工具参数不能指定数据库、能力、租约或重派策略。
use super::*;
use serde_json::{Value, json};

/// 本地控制调用。
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClusterAction {
    /// 订阅当前能力的任务状态变化及活跃工作者。首次调用开始保留最近 4096 次变化。
    Monitor {
        /// 已消费的序列号，首次从零开始。
        after: i64,
    },
    /// 读取一个任务族的积压和可用工作者。
    Capacity,
    /// 查询该控制入口提交的任务。
    Status {
        /// 调用者的业务键。
        id: String,
    },
    /// 取消尚未终结的任务，阻止旧租约写回。不能撤回已执行的外部副作用。
    Cancel {
        /// 原业务键。
        id: String,
    },
    /// 仅将已失败任务复制到新业务键，保留原任务历史。
    Retry {
        /// 原业务键。
        id: String,
        /// 新业务键。
        new_id: String,
    },
    /// 幂等提交一次，需显式开启。
    Submit {
        /// 业务键。
        id: String,
        /// 工作内容。
        prompt: String,
    },
}

enum Target {
    Local(Coordinator),
    Remote(RemoteWorker),
}

/// 专用控制证书的权限，不能同时领取任务或参与投票。
#[derive(Clone, Copy, Debug, Default)]
pub struct ControlPermissions {
    /// 允许提交新任务。
    pub submit: bool,
    /// 允许取消和显式重试。
    pub manage: bool,
}

/// 除基础状态读取之外，按控制身份分别授权每个动作。
#[derive(Default, Clone, Copy)]
pub struct ControlGrants {
    /// 创建新任务。
    pub submit: bool,
    /// 取消任务。
    pub cancel: bool,
    /// 用新键重试。
    pub retry: bool,
    /// 观察当前能力的事件和节点名。
    pub monitor: bool,
}
impl From<ControlPermissions> for ControlGrants {
    fn from(p: ControlPermissions) -> Self {
        Self {
            submit: p.submit,
            cancel: p.manage,
            retry: p.manage,
            monitor: false,
        }
    }
}
pub(super) fn snapshot(
    cap: &str,
    after: i64,
    latest: i64,
    events: Vec<Value>,
    mut workers: Vec<Value>,
) -> Value {
    let next = events
        .last()
        .and_then(|v| v["seq"].as_i64())
        .unwrap_or(latest);
    let workers_more = workers.len() > 256;
    workers.truncate(256);
    json!({
        "capability":cap,
        "cursor":next,
        "gap":after>latest || after<latest.saturating_sub(4096),
        "events":events,
        "workers":workers,
        "workers_more":workers_more,
        "more":next<latest
    })
}
impl Coordinator {
    async fn monitor(&self, cap: &str, after: i64) -> SysResult<Value> {
        if after < 0 {
            return Err(error("invalid cursor"));
        }
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.monitor(cap, after).await;
        }
        let cap = cap.to_owned();
        self.transaction(move |tx, now| {
            tx.execute("INSERT OR IGNORE INTO xihe_streams VALUES(?1,0)", [&cap])
                .map_err(error)?;
            let latest = tx
                .query_row("SELECT seq FROM xihe_streams WHERE cap=?1", [&cap], |r| {
                    r.get(0)
                })
                .map_err(error)?;
            let mut changes = tx
                .prepare_cached(
                    "SELECT seq,state,worker FROM xihe_events
                 WHERE cap=?1 AND seq>?2 ORDER BY seq LIMIT 64",
                )
                .map_err(error)?;
            let events = changes
                .query_map(params![cap, after], |r| {
                    let seq: i64 = r.get(0)?;
                    let state: String = r.get(1)?;
                    let worker: Option<String> = r.get(2)?;
                    Ok(json!({"seq":seq,"state":state,"worker":worker}))
                })
                .map_err(error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)?;
            let mut nodes = tx
                .prepare_cached(
                    "SELECT w.worker,(SELECT COUNT(*) FROM xihe_jobs j
                  WHERE j.worker=w.worker AND j.capability=w.capability AND j.state='running')
                 FROM xihe_workers w WHERE w.capability=?1 AND w.seen>=?2
                 ORDER BY w.worker LIMIT 257",
                )
                .map_err(error)?;
            let workers = nodes
                .query_map(params![cap, now - 60000], |r| {
                    let name: String = r.get(0)?;
                    let running: i64 = r.get(1)?;
                    Ok(json!({"name":name,"running":running}))
                })
                .map_err(error)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(error)?;
            Ok(snapshot(&cap, after, latest, events, workers))
        })
        .await
    }

    /// 为登记的控制身份授权。没有匹配项的证书只有普通工作节点权限。
    pub fn with_controller(
        self,
        name: &str,
        capability: &str,
        permissions: ControlPermissions,
    ) -> SysResult<Self> {
        self.grant_controller(name, capability, permissions.into())
    }
    /// 绑定一个控制身份及其独立授权。
    pub fn grant_controller(
        mut self,
        name: &str,
        capability: &str,
        permissions: ControlGrants,
    ) -> SysResult<Self> {
        if !valid_key(name) || !valid_key(capability) || self.controllers.contains_key(name) {
            return Err(error("invalid or duplicate controller"));
        }
        std::sync::Arc::make_mut(&mut self.controllers)
            .insert(name.to_owned(), (capability.into(), permissions));
        Ok(self)
    }
    async fn manage(&self, cap: &str, id: String, retry: Option<String>) -> SysResult<bool> {
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.manage(cap, &id, retry.as_deref()).await;
        }
        let cap = cap.to_owned();
        self.transaction(move|tx,_|{
            let n=match retry {
                None=>tx.execute("UPDATE xihe_jobs SET state='failed',output='cancelled by host',deadline=NULL WHERE id=?1 AND capability=?2 AND state IN ('queued','running')",params![id,cap]),
                Some(new_id)=>tx.execute("INSERT INTO xihe_jobs(id,capability,prompt,attempts,state) SELECT ?3,capability,prompt,attempts,'queued' FROM xihe_jobs WHERE id=?1 AND capability=?2 AND state='failed' ON CONFLICT(id) DO NOTHING",params![id,cap,new_id])
            }.map_err(error)?;
            Ok(n==1)
        }).await
    }
}

/// MCP、桌面端与嵌入式宿主共享的控制入口。
pub struct ClusterControl {
    target: Target,
    capability: String,
    permissions: ControlGrants,
}
impl ClusterControl {
    /// 默认只读。传入已选举的协调器可沿用同一任期。
    pub fn new(broker: Coordinator, capability: &str) -> SysResult<Self> {
        if !valid_key(capability) {
            return Err(error("invalid capability"));
        }
        Ok(Self {
            target: Target::Local(broker),
            capability: capability.into(),
            permissions: Default::default(),
        })
    }
    /// 仅打开已有的本地队列库。多主集群应在主节点上使用 new。
    pub fn local(path: impl AsRef<std::path::Path>, capability: &str) -> SysResult<Self> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(error("missing cluster queue"));
        }
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(error)?;
        db.prepare("SELECT id,capability,state FROM xihe_jobs LIMIT 0")
            .map_err(error)?;
        drop(db);
        Self::new(
            Coordinator::open(path, Duration::from_secs(30))?,
            capability,
        )
    }
    /// 连接已配置的双向 TLS 控制端点。服务端独立核对能力和权限。
    pub fn remote(worker: RemoteWorker, capability: &str) -> SysResult<Self> {
        if !valid_key(capability) {
            return Err(error("invalid capability"));
        }
        Ok(Self {
            target: Target::Remote(worker),
            capability: capability.into(),
            permissions: Default::default(),
        })
    }
    /// 从宿主 JSON 文件读取地址、服务端名称和 DER 文件路径。私钥为 PKCS#8。
    pub fn remote_config(path: impl AsRef<Path>, capability: &str) -> SysResult<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Config {
            address: std::net::SocketAddr,
            server: String,
            ca: String,
            certificate: String,
            key: String,
            #[serde(default)]
            standby: Vec<std::net::SocketAddr>,
        }
        let path = path.as_ref();
        let cfg: Config =
            serde_json::from_slice(&std::fs::read(path).map_err(error)?).map_err(error)?;
        let read =
            |p: &str| std::fs::read(path.parent().unwrap_or(Path::new(".")).join(p)).map_err(error);
        let mut worker = RemoteWorker::new(
            cfg.address,
            cfg.server,
            read(&cfg.ca)?,
            Identity::new(read(&cfg.certificate)?, read(&cfg.key)?),
        )?;
        for addr in cfg.standby {
            worker = worker.with_standby(addr);
        }
        Self::remote(worker, capability)
    }
    /// 单独开放取消。已经开始的外部副作用可能继续执行。
    pub fn allow_cancel(mut self) -> Self {
        self.permissions.cancel = true;
        self
    }
    /// 单独开放显式重试。只用于允许再次执行的工作。
    pub fn allow_retry(mut self) -> Self {
        self.permissions.retry = true;
        self
    }
    /// 开放取消和显式重试，宿主应确保重复执行不会造成不可接受的副作用。
    pub fn allow_management(self) -> Self {
        self.allow_cancel().allow_retry()
    }
    /// 限定本入口可发起的动作，远端仍会独立核对。
    pub fn grants(mut self, permissions: ControlGrants) -> Self {
        self.permissions = permissions;
        self
    }
    /// 开放当前能力的状态流和节点视图。
    pub fn allow_monitor(mut self) -> Self {
        self.permissions.monitor = true;
        self
    }
    /// 开放单次任务提交。
    pub fn allow_submit(mut self) -> Self {
        self.permissions.submit = true;
        self
    }
    /// MCP 动作和参数清单。
    pub fn descriptor(&self) -> Value {
        let mut actions = vec!["capacity", "status"];
        if self.permissions.submit {
            actions.push("submit");
        }
        if self.permissions.cancel {
            actions.push("cancel")
        }
        if self.permissions.retry {
            actions.push("retry")
        }
        if self.permissions.monitor {
            actions.push("monitor")
        }
        json!({"name":"xihe_cluster","description":"Check worker capacity, query a job or monitor activity, submit, cancel or retry if enabled. Retry needs a fresh new_id.","inputSchema":{"type":"object","properties":{"action":{"enum":actions},"after":{"type":"integer","minimum":0},"id":{"type":"string","maxLength":128},"new_id":{"type":"string","maxLength":128},"prompt":{"type":"string","maxLength":32768}},"required":["action"],"additionalProperties":false}})
    }
    /// 检查授权并按能力隔离业务键，接口仅返回进度，不返回任务内容。
    pub async fn execute(&self, action: ClusterAction) -> SysResult<Value> {
        let cap = &self.capability;
        let allowed = match &action {
            ClusterAction::Monitor { .. } => self.permissions.monitor,
            ClusterAction::Submit { .. } => self.permissions.submit,
            ClusterAction::Cancel { .. } => self.permissions.cancel,
            ClusterAction::Retry { .. } => self.permissions.retry,
            _ => true,
        };
        if !allowed {
            return Err(error("control action not authorized"));
        }
        self.target.dispatch(cap, action).await
    }
}

fn scoped_key(cap: &str, id: &str) -> SysResult<String> {
    if !valid_key(id) {
        return Err(error("invalid job id"));
    }
    let key = json!(["control", cap, id]).to_string();
    if !valid_key(&key) {
        return Err(error("scoped job id too long"));
    }
    Ok(key)
}

trait ControlBackend {
    async fn dispatch(&self, cap: &str, action: ClusterAction) -> SysResult<Value>;
}

impl ControlBackend for Target {
    async fn dispatch(&self, cap: &str, action: ClusterAction) -> SysResult<Value> {
        let broker = match self {
            Target::Remote(worker) => return worker.control(cap, action).await,
            Target::Local(broker) => broker,
        };
        match action {
            ClusterAction::Monitor { after } => broker.monitor(cap, after).await,
            ClusterAction::Cancel { id } => {
                let cancelled = broker.manage(cap, scoped_key(cap, &id)?, None).await?;
                Ok(json!({"id":id,"cancelled":cancelled}))
            }
            ClusterAction::Retry { id, new_id } => {
                if id == new_id {
                    return Err(error("retry requires a new id"));
                }
                let inserted = broker
                    .manage(cap, scoped_key(cap, &id)?, Some(scoped_key(cap, &new_id)?))
                    .await?;
                Ok(json!({"id":new_id,"inserted":inserted}))
            }
            ClusterAction::Capacity => {
                let available = broker
                    .discover(Duration::from_secs(60))
                    .await?
                    .into_iter()
                    .find(|a| a.capability == cap);
                let (workers, pending) = match available {
                    Some(a) => (a.workers, a.pending),
                    None => (0, broker.backlog(cap).await?),
                };
                Ok(json!({"capability":cap,"workers":workers,"pending":pending}))
            }
            ClusterAction::Status { id } => {
                let state = match broker.status(&scoped_key(cap, &id)?).await? {
                    None => "unknown",
                    Some(JobState::Queued) => "queued",
                    Some(JobState::Running { .. }) => "running",
                    Some(JobState::Finished(_)) => "finished",
                    Some(JobState::Failed(_)) => "failed",
                };
                Ok(json!({"id":id,"state":state}))
            }
            ClusterAction::Submit { id, prompt } => {
                if prompt.trim().is_empty() {
                    return Err(error("submission disabled or empty prompt"));
                }
                let inserted = broker
                    .submit(Job::new(&scoped_key(cap, &id)?, cap, &prompt))
                    .await?;
                Ok(json!({"id":id,"inserted":inserted}))
            }
        }
    }
}
#[tokio::test]
async fn control_is_deny_by_default_and_scopes_ids() {
    let db = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
    let c = ClusterControl::new(db.clone(), "qa").unwrap();
    let submit = || ClusterAction::Submit {
        id: "a".into(),
        prompt: "work".into(),
    };
    assert!(c.execute(submit()).await.is_err());
    let c = c.allow_submit();
    assert_eq!(c.execute(submit()).await.unwrap()["inserted"], true);
    assert_eq!(c.execute(submit()).await.unwrap()["inserted"], false);
    let other = ClusterControl::new(db, "other").unwrap();
    let status = || ClusterAction::Status { id: "a".into() };
    assert_eq!(other.execute(status()).await.unwrap()["state"], "unknown");
    assert_eq!(c.execute(status()).await.unwrap()["state"], "queued");
}

#[tokio::test]
async fn cancelled_lease_cannot_overwrite_retry() {
    let db = Coordinator::open(":memory:", Duration::from_secs(30)).unwrap();
    let c = ClusterControl::new(db.clone(), "qa")
        .unwrap()
        .allow_submit()
        .allow_management();
    c.execute(ClusterAction::Submit {
        id: "one".into(),
        prompt: "work".into(),
    })
    .await
    .unwrap();
    let rpc = |req| db.handle("worker".into(), "qa".into(), req);
    let Response::Claimed(Some(lease)) = rpc(Request::Claim).await.unwrap() else {
        panic!()
    };
    let retry = || ClusterAction::Retry {
        id: "one".into(),
        new_id: "two".into(),
    };
    assert_eq!(c.execute(retry()).await.unwrap()["inserted"], false);
    assert_eq!(
        c.execute(ClusterAction::Cancel { id: "one".into() })
            .await
            .unwrap()["cancelled"],
        true
    );
    assert_eq!(c.execute(retry()).await.unwrap()["inserted"], true);
    assert_eq!(c.execute(retry()).await.unwrap()["inserted"], false);
    assert!(matches!(
        rpc(Request::Complete {
            id: lease.job.id,
            attempt: lease.attempt,
            result: Ok("old".into())
        })
        .await
        .unwrap(),
        Response::Ack(false)
    ));
    let Response::Claimed(Some(next)) = rpc(Request::Claim).await.unwrap() else {
        panic!()
    };
    assert_eq!(next.job.id, scoped_key(&c.capability, "two").unwrap());
    assert_eq!(next.job.prompt, "work");
}

#[tokio::test]
async fn monitor_retention_is_per_capability_and_does_not_grant_retry() {
    let db = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
    let c = ClusterControl::new(db.clone(), "qa")
        .unwrap()
        .grants(ControlGrants {
            cancel: true,
            monitor: true,
            ..Default::default()
        });
    let monitor = |after| ClusterAction::Monitor { after };
    let other = ClusterControl::new(db.clone(), "other")
        .unwrap()
        .allow_monitor();
    assert_eq!(other.execute(monitor(0)).await.unwrap()["cursor"], 0);
    assert!(c.execute(monitor(-1)).await.is_err());
    assert_eq!(c.execute(monitor(0)).await.unwrap()["cursor"], 0);
    let issuer = ClusterControl::new(db.clone(), "qa")
        .unwrap()
        .allow_submit();
    issuer
        .execute(ClusterAction::Submit {
            id: "task".into(),
            prompt: "private".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        c.execute(ClusterAction::Cancel { id: "task".into() })
            .await
            .unwrap()["cancelled"],
        true
    );
    assert!(
        c.execute(ClusterAction::Retry {
            id: "task".into(),
            new_id: "copy".into()
        })
        .await
        .is_err()
    );
    db.submit_many(
        (0..4095)
            .map(|i| Job::new(format!("unit-{i}"), "qa", "private"))
            .collect(),
    )
    .await
    .unwrap();
    db.transaction(|tx, now| {
        let mut add = tx
            .prepare("INSERT INTO xihe_workers VALUES(?1,'qa',?2)")
            .map_err(error)?;
        for i in 0..257 {
            add.execute(params![format!("node-{i}"), now])
                .map_err(error)?;
        }
        Ok(())
    })
    .await
    .unwrap();
    let page = c.execute(monitor(0)).await.unwrap();
    assert_eq!(page["workers_more"], true);
    assert_eq!(page["workers"].as_array().unwrap().len(), 256);
    assert_eq!(page["gap"], true);
    assert_eq!(page["cursor"], 65);
    assert_eq!(page["more"], true);
    assert!(!page.to_string().contains("private"));
    let page = c.execute(monitor(65)).await.unwrap();
    assert_eq!(page["events"][0]["seq"], 66);
    assert_eq!(page["gap"], false);
    assert_eq!(other.execute(monitor(0)).await.unwrap()["cursor"], 0);
}
