//! 无界面任务服务。每个账户独占一个任务库，每个在途任务均由独立 xihe-task 进程执行。
use super::{Result, fingerprint, now, private_dir};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use uuid::Uuid;
use xihe_sqlite::DeskStore as _;
use xihe_sqlite::{OptionalExtension, Store, params};
mod remote;
pub use remote::RemoteTasks;
mod board;
pub use board::TaskBoard;
mod goals;
mod profiles;
mod quality;
pub use quality::{Expected, TaskOutput};
mod worker;
use profiles::Profiles;
pub use profiles::install_skill;
use worker::Worker;

const LIMIT: usize = 8;
const DECISION_WINDOW: Duration = Duration::from_secs(24 * 3600);
const WORKER_TIMEOUT: Duration = Duration::from_secs(600);

/// 宿主选择的执行方式。HTTP 请求不能修改地址、模型或进程参数。
#[derive(Clone, Debug)]
pub enum Mode {
    /// 离线文件演示。
    Demo,
    /// 受信回环模型。
    Local(std::num::NonZeroU16, String),
    /// Desktop worker with a non-secret connection fingerprint.
    Studio(String),
}

impl Mode {
    fn args(&self) -> Vec<String> {
        match self {
            Self::Studio(scope) => vec!["--xihe-worker".into(), scope.clone()],
            Self::Demo => vec!["--demo".into()],
            Self::Local(port, model) => vec!["--local".into(), port.to_string(), model.clone()],
        }
    }
}

/// 认证成功的请求来源。内部调度和自动验收有独立的去重空间。
#[derive(Clone, Copy)]
pub enum Channel {
    /// 本机 API。
    Web,
    /// 单用户 Telegram。
    Telegram,
    /// 飞书单聊。
    Feishu,
}

/// 任务和目标共用的请求格式。对外只接受已授权的 profile 名。
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// 同一渠道内唯一的幂等键。
    pub event: String,
    /// submit、status、approve、deny、accept、reject、cancel、resume 或目标操作。
    pub action: String,
    /// 新任务的问题。
    #[serde(default)]
    pub question: String,
    /// 一份任务资料副本。
    #[serde(default)]
    pub source: String,
    /// 配置名，默认自动选择。
    #[serde(default)]
    pub profile: String,
    /// 已有任务或目标的 ID。
    #[serde(default)]
    pub key: String,
    /// 写操作必须匹配当前版本。
    pub revision: Option<u64>,
    /// 周期秒数。
    pub period: Option<u64>,
    /// 派发次数。
    pub count: Option<u64>,
}

impl Request {
    fn validate_input(&self) -> Result<()> {
        if self.question.trim().is_empty()
            || self.question.len() > 8192
            || self.source.len() > 65536
        {
            return Err("invalid question or source".into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Row {
    id: String,
    created: u64,
    channel: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    question: String,
    state: String,
    detail: Value,
    revision: u64,
    profile: String,
}

/// 可嵌入的任务宿主。提交与恢复需要在 Tokio 运行时内调用。
#[derive(Clone)]
pub struct Desk(Arc<Mutex<Host>>);

/// 请求和只读快照。
pub trait TaskService {
    /// 返回任务或目标标识。复用事件只返回原结果。
    fn handle(&self, channel: Channel, request: Request) -> Result<Value>;
    /// 最近 50 个任务、可选配置和未完成的目标。
    fn snapshot(&self) -> Result<Value>;
}

/// 由宿主驱动的周期任务与恢复操作。
pub trait ScheduleTasks {
    /// 在指定 Unix 秒检查到期任务。
    fn tick(&self, time: u64) -> Result<()>;
    /// 按空闲容量重新绑定挂起的任务。
    fn recover(&self) -> Result<()>;
}

struct Host {
    owner: Weak<Mutex<Host>>,
    db: Store,
    profiles: Profiles,
    binary: PathBuf,
    args: Vec<String>,
    store: PathBuf,
    workers: BTreeMap<String, Worker>,
    connection: Option<Value>,
}

impl Desk {
    /// 打开独占的 SQLite 库。profiles 来自宿主文件，绝不取自任务请求。
    pub fn open(path: &Path, binary: &Path, mode: Mode, profiles: Option<Value>) -> Result<Self> {
        let binary = binary.canonicalize()?;
        if !binary.is_file() {
            return Err("missing worker binary".into());
        }
        let args = mode.args();
        let profiles = Profiles::new(profiles, &args)?;
        let mut workers = path.as_os_str().to_owned();
        workers.push(".workers");
        let store = PathBuf::from(workers);
        private_dir(&store)?;
        if !store.symlink_metadata()?.is_dir() {
            return Err("invalid worker store".into());
        }
        let store = store.canonicalize()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // 不要额外打开再关闭已有数据库，POSIX 会释放本进程在该文件上的锁。
            if let Err(error) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                && error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(error.into());
            }
        }
        let db = Store::open_board(path)?;
        db.init_board()?;
        Ok(Self(Arc::new_cyclic(|owner| {
            Mutex::new(Host {
                owner: owner.clone(),
                db,
                profiles,
                binary,
                args,
                store,
                workers: BTreeMap::new(),
                connection: None,
            })
        })))
    }
    fn lock(&self) -> Result<MutexGuard<'_, Host>> {
        self.0.lock().map_err(|_| "desk unavailable".into())
    }
}

impl TaskService for Desk {
    fn handle(&self, channel: Channel, request: Request) -> Result<Value> {
        let channel = match channel {
            Channel::Web => "web",
            Channel::Telegram => "telegram",
            Channel::Feishu => "feishu",
        };
        if request.event.is_empty() || request.event.chars().count() > 200 {
            return Err("invalid event".into());
        }
        let mut host = self.lock()?;
        if matches!(
            request.action.as_str(),
            "schedule" | "pause" | "continue" | "remove"
        ) {
            if channel != "web" {
                return Err("web-only agenda".into());
            }
            return host.goal(request);
        }
        Ok(serde_json::to_value(host.task(channel, request)?)?)
    }
    fn snapshot(&self) -> Result<Value> {
        let host = self.lock()?;
        let keys = host.db.visible_tasks()?;
        let tasks = keys
            .iter()
            .map(|key| host.row(key))
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({
            "tasks": tasks,
            "goals": host.goals()?,
            "profiles": host.profiles.public(),
            "demo": host.args[0] == "--demo",
        }))
    }
}

impl Host {
    fn duplicate(&self, channel: &str, event: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .event_task(xihe_sqlite::params![channel, event])
            .optional()?)
    }
    fn row(&self, key: &str) -> Result<Row> {
        Ok(self.db.task_detail(xihe_sqlite::params![key], |r| {
            let text: String = r.get(5)?;
            let detail = serde_json::from_str(&text)
                .map_err(|e| xihe_sqlite::Error::Decode(e.to_string()))?;
            Ok(Row {
                id: r.get(0)?,
                created: r.get(1)?,
                channel: r.get(2)?,
                question: r.get(3)?,
                state: r.get(4)?,
                detail,
                revision: r.get(6)?,
                profile: r.get(7)?,
                parent: r.get(8)?,
            })
        })?)
    }
    fn set(db: &Store, key: &str, state: &str, detail: &Value) -> Result<()> {
        if matches!(
            state,
            "accepted" | "rejected" | "cancelled" | "interrupted" | "blocked"
        ) {
            db.clear_quality(xihe_sqlite::params![key])?;
        }
        if matches!(state, "approval" | "review") {
            db.decision_deadline(params![key, now()? + DECISION_WINDOW.as_secs()])?;
        }
        db.update_task(params![state, detail.to_string(), key])?;
        Ok(())
    }
    fn examples(&self, scope: &str, channel: &str) -> Result<Vec<Value>> {
        self.db
            .training_samples(xihe_sqlite::params![scope, channel])?
            .map(|r| Ok(serde_json::from_str(&r?)?))
            .collect()
    }
    fn submit(&mut self, channel: &str, req: Request) -> Result<Row> {
        self.insert_task(channel, req, None, None)
    }
    fn insert_task(
        &mut self,
        channel: &str,
        req: Request,
        dependency: Option<&str>,
        check: Option<Expected>,
    ) -> Result<Row> {
        req.validate_input()?;
        let p = self.profiles.resolve(&req.profile, &req.question)?;
        let paused = self.pause_suggestions(&p.scope, channel)?;
        let history = if paused {
            vec![]
        } else {
            self.examples(&p.scope, channel)?
        };
        let mut transfer = vec![];
        if history.is_empty() && !paused {
            for origin in p.transfer {
                let origin = self.profiles.resolve(&origin, "")?;
                if self.pause_suggestions(&origin.scope, channel)? {
                    transfer.clear();
                    break;
                }
                transfer.push(self.examples(&origin.scope, channel)?);
            }
        }
        let mut data = json!({"history":history,"transfer":transfer});
        let key = Uuid::new_v4().simple().to_string();
        let tx = self.db.transaction()?;
        tx.create_task(params![key, now()?, channel, req.question])?;
        tx.save_input(params![key, req.source, p.name, p.scope, data.to_string()])?;
        tx.save_event(params![channel, req.event, key])?;
        if let Some(check) = check {
            tx.save_quality(params![key, check.mode, check.answer, paused])?;
        } else if paused {
            tx.defer_quality(xihe_sqlite::params![&key])?;
        }
        if let Some(parent) = dependency {
            tx.add_dependency(params![key, parent])?;
            Self::set(&tx, &key, "waiting", &json!({"after":parent}))?;
            tx.commit()?;
            return self.row(&key);
        }
        tx.commit()?;
        data["question"] = json!(req.question);
        data["source"] = json!(req.source);
        data["profile"] = p.config["profile"].clone();
        data["target"] = p.config["target"].clone();
        self.launch(&key, p.auto, data)?;
        self.row(&key)
    }

    fn restore(&self, row: &Row) -> Result<(bool, Value)> {
        let (source, scope, checkpoint, history): (String, String, String, String) =
            self.db.restore_input(xihe_sqlite::params![&row.id])?;
        let p = self.profiles.resolve(&row.profile, &row.question)?;
        if scope != p.scope {
            return Err("execution scope changed".into());
        }
        let mut data: Value = serde_json::from_str(&history)?;
        if data.is_array() {
            data = json!({"history":data});
        }
        if !data.is_object() {
            return Err("invalid history".into());
        }
        data["question"] = json!(row.question);
        data["source"] = json!(source);
        data["restore"] = serde_json::from_str(&checkpoint)?;
        data["profile"] = p.config["profile"].clone();
        data["target"] = p.config["target"].clone();
        Ok((p.auto, data))
    }

    fn task(&mut self, channel: &str, req: Request) -> Result<Row> {
        if let Some(key) = self.duplicate(channel, &req.event)? {
            return self.row(&key);
        }
        if matches!(req.action.as_str(), "submit" | "resume") {
            tokio::runtime::Handle::try_current()?;
            if self.workers.len() >= LIMIT {
                return Err("task limit reached".into());
            }
        }
        if req.action == "submit" {
            return self.submit(channel, req);
        }
        let key = &req.key;
        let row = self.row(key)?;
        if req.action == "status" {
            return Ok(row);
        }
        if req.revision != Some(row.revision) {
            return Err("stale decision".into());
        }
        let parked = self.connection.is_some()
            && !self.workers.contains_key(key)
            && matches!(row.state.as_str(), "approval" | "review");
        let active = parked || self.workers.contains_key(key);
        let mut restore = None;
        let decision = match (row.state.as_str(), req.action.as_str()) {
            ("suspended", "resume") => {
                restore = Some(self.restore(&row)?);
                None
            }
            (_, "cancel") if active || matches!(row.state.as_str(), "suspended" | "waiting") => {
                None
            }
            ("approval", "approve") if active => Some(true),
            ("approval", "deny") | ("review", "reject") if active => Some(false),
            ("review", "accept")
                if active
                    && row.detail["clean"] == true
                    && row.detail["check"]["passed"] != false =>
            {
                Some(true)
            }
            _ => return Err("invalid state or decision".into()),
        };
        let mut pending = None;
        if parked && let Some(approved) = decision {
            let until: u64 = self.db.decision_expiry(xihe_sqlite::params![key])?;
            if now()? >= until {
                return Err("approval expired".into());
            }
            if self.workers.len() >= LIMIT {
                return Err("task limit reached".into());
            }
            tokio::runtime::Handle::try_current()?;
            restore = Some(self.restore(&row)?);
            pending = Some((row.state.clone(), row.detail.clone(), approved));
        }
        let tx = self.db.transaction()?;
        tx.record_event(params![channel, req.event, key])?;
        tx.record_decision(params![key, row.revision, channel, req.action, now()?])?;
        // 审批发送前先撤销旧检查点。进程在外部操作期间退出时不能重放审批。
        if restore.is_none() || pending.is_some() {
            tx.reset_checkpoint(xihe_sqlite::params![key])?;
        }
        if req.action == "cancel" {
            Self::set(&tx, key, "cancelled", &json!({}))?;
            tx.commit()?;
            self.workers.remove(key);
        } else {
            tx.resume_task(xihe_sqlite::params![key])?;
            tx.commit()?;
            if let Some((auto, data)) = restore {
                self.launch_decision(key, auto, data, pending)?;
            } else if let Some(pass) = decision
                && self.workers[key].send(pass).is_err()
            {
                self.interrupt(key)?;
            }
        }
        self.row(key)
    }
}
