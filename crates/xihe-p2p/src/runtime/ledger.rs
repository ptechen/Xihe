//! One durable outbox per studio. A receipt is only sent after SQLite commits.
//! Clearing a row removes its content but keeps its ID so a lost receipt is harmless.
use super::*;
use std::{
    fs,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};
use xihe_sqlite::DevicesStore as _;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

use base64::{Engine, engine::general_purpose::STANDARD};
use libp2p::identity::Keypair;
use std::path::Path;
use xihe_sqlite::{OptionalExtension, Store};

const LIMIT: usize = 128;
/// Largest supported text payload in bytes.
pub const MAX_TEXT: usize = 64 * 1024;
const MAX_IMAGE: usize = 512 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// The only application messages accepted on the device protocol.
pub enum Packet {
    /// A new request or excerpt.
    Offer {
        /// Stable delivery UUID.
        id: String,
        /// Selected payload.
        content: Content,
    },
    /// A state update for an existing delivery.
    Status {
        /// Stable delivery UUID.
        id: String,
        /// Proposed transition.
        phase: Phase,
        /// Reply text.
        answer: String,
    },
}

impl Packet {
    /// Stable identifier shared by all retries.
    pub fn id(&self) -> &str {
        match self {
            Self::Offer { id, .. } | Self::Status { id, .. } => id,
        }
    }
}

/// Project local state onto the restricted packet format.
pub trait Exchange {
    /// Create an offer or a state update.
    fn packet(&self) -> Packet;
    /// Whether this side performs the requested operation.
    fn executes_here(&self) -> bool;
}

impl Exchange for Item {
    fn packet(&self) -> Packet {
        if !self.incoming && matches!(self.phase, Phase::Waiting | Phase::Shared) {
            Packet::Offer {
                id: self.id.clone(),
                content: self.content.clone(),
            }
        } else {
            Packet::Status {
                id: self.id.clone(),
                phase: self.phase,
                answer: self.answer.clone(),
            }
        }
    }

    fn executes_here(&self) -> bool {
        self.content.kind.task() && (self.incoming != (self.content.kind == Kind::Review))
    }
}

/// Local and incoming payload checks.
pub trait Validate {
    /// Validate content limits and media types.
    fn check(&self) -> Result<()>;
}
impl Validate for Content {
    fn check(&self) -> Result<()> {
        if self.title.chars().count() > 128
            || self.title.chars().any(char::is_control)
            || self.text.trim().is_empty()
            || self.text.len() > MAX_TEXT
            || self.text.contains("PRIVATE KEY-----")
        {
            return Err("设备消息须为 1 至 64 KiB 的文本，标题限 128 字，不可包含私钥".into());
        }
        if !self.image.is_empty() {
            let (prefix, data) = self.image.split_once(',').ok_or("图片格式无效")?;
            if self.kind != Kind::Ask || data.len() > MAX_IMAGE {
                return Err("图片仅用于模型问答，编码后限 512 KiB".into());
            }
            let bytes = STANDARD.decode(data).map_err(|_| "图片编码无效")?;
            if !matches!(prefix, "data:image/jpeg;base64" if bytes.starts_with(&[0xff,0xd8,0xff]))
                && !matches!(prefix, "data:image/png;base64" if bytes.starts_with(b"\x89PNG\r\n\x1a\n"))
            {
                return Err("请选择 PNG 或 JPEG 图片".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
/// Distinguishes retryable failures from permanent refusals.
pub enum ReceiveError {
    /// Temporary storage failure.
    Storage(String),
    /// Incoming packet failed validation or policy.
    Declined(String),
}
impl ReceiveError {
    /// User-facing failure description.
    pub fn message(self) -> String {
        match self {
            Self::Storage(s) | Self::Declined(s) => s,
        }
    }
}
impl From<&str> for ReceiveError {
    fn from(value: &str) -> Self {
        Self::Declined(value.into())
    }
}
impl From<String> for ReceiveError {
    fn from(value: String) -> Self {
        Self::Storage(value)
    }
}

/// SQLite-backed peer permissions, delivery queue and local identity.
pub struct Ledger {
    db: Store,
    pub(super) key: Keypair,
}

fn err(e: xihe_sqlite::Error) -> String {
    format!("设备记录保存或读取失败，{e}")
}

impl Ledger {
    /// Public identity used to authenticate sessions.
    pub fn peer_id(&self) -> libp2p::PeerId {
        self.key.public().to_peer_id()
    }

    /// Sign a local application notice without exporting the device key.
    pub fn sign(&self, payload: &[u8]) -> Result<Vec<u8>> {
        self.key.sign(payload).map_err(|_| "设备签名失败".into())
    }

    /// Verify a locally signed notice.
    pub fn verify(&self, payload: &[u8], signature: &[u8]) -> bool {
        self.key.public().verify(payload, signature)
    }

    /// Open or create the peer store and key in the given directory.
    pub fn open(root: &Path) -> Result<Self> {
        let file = root.join("devices.sqlite");
        let key_file = root.join(".device-key");
        if file.is_symlink() || key_file.is_symlink() {
            return Err("设备存储路径无效".into());
        }
        let key = if key_file.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if fs::metadata(&key_file)
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode()
                    & 0o077
                    != 0
                {
                    return Err("设备密钥文件必须只允许本人访问".into());
                }
            }
            Keypair::from_protobuf_encoding(&fs::read(&key_file).map_err(|e| e.to_string())?)
                .map_err(|_| "无法读取设备身份")?
        } else {
            if file.exists() {
                return Err("设备身份丢失，已暂停互联".into());
            }
            let key = Keypair::generate_ed25519();
            let mut temp = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
            temp.write_all(&key.to_protobuf_encoding().map_err(|e| e.to_string())?)
                .and_then(|_| temp.as_file().sync_all())
                .map_err(|e| e.to_string())?;
            temp.persist_noclobber(key_file)
                .map_err(|e| e.to_string())?;
            key
        };
        if !file.exists() {
            let mut options = fs::OpenOptions::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .write(true)
                .create_new(true)
                .open(&file)
                .map_err(|e| e.to_string())?;
        }
        let db = Store::open(file).map_err(err)?;
        db.init_devices().map_err(err)?;
        let ledger = Self { db, key };
        let id = ledger.key.public().to_peer_id().to_string();
        if ledger.get("identity")?.is_empty() {
            ledger.set("identity", &id)?;
        } else if ledger.get("identity")? != id {
            return Err("设备身份与数据库不匹配".into());
        }
        for mut item in ledger.list()? {
            if item.executes_here() && item.phase == Phase::Running {
                item.phase = Phase::Interrupted;
                item.pending = true;
                ledger.save(&item)?;
            }
        }
        Ok(ledger)
    }
    /// Total writes in this database connection.
    pub fn changes(&self) -> u64 {
        self.db.total_changes()
    }
    /// Read a local setting, returning an empty string for an unset key.
    pub fn get(&self, key: &str) -> Result<String> {
        Ok(self
            .db
            .setting(xihe_sqlite::params![key])
            .optional()
            .map_err(err)?
            .unwrap_or_default())
    }
    /// Replace a local setting.
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.db
            .set_setting(xihe_sqlite::params![key, value])
            .map_err(err)?;
        Ok(())
    }
    /// Read persisted peers and routes.
    pub fn peers(&self) -> Result<Vec<Peer>> {
        let mut peers = self
            .db
            .peers([], |r| {
                Ok(Peer {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    address: r.get(2)?,
                    tasks: r.get(3)?,
                    ..Peer::default()
                })
            })
            .map_err(err)?
            .collect::<xihe_sqlite::Result<Vec<_>>>()
            .map_err(err)?;

        let rows = self
            .db
            .peer_routes([], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)))
            .map_err(err)?;
        for row in rows {
            let (id, addr) = row.map_err(err)?;
            if let Some(peer) = peers.iter_mut().find(|p| p.id == id) {
                peer.alternatives.push(addr);
            }
        }
        Ok(peers)
    }
    /// Atomically persist a validated peer and its routes.
    pub fn pair(&self, peer: &Peer) -> Result<()> {
        if peer.name.trim().is_empty()
            || peer.name.chars().count() > 48
            || peer.name.chars().any(char::is_control)
            || peer.id == self.key.public().to_peer_id().to_string()
        {
            return Err("请填写其他设备的名称和连接地址".into());
        }
        let peers = self.peers()?;
        if !peers.iter().any(|p| p.id == peer.id) && peers.len() >= 16 {
            return Err("最多连接 16 台设备".into());
        }
        if peers.iter().any(|p| p.id != peer.id && p.name == peer.name) {
            return Err("设备名称已存在".into());
        }
        self.db
            .pair_device(
                &peer.id,
                &peer.name,
                &peer.address,
                peer.tasks,
                &peer.alternatives,
            )
            .map_err(err)
    }
    /// Remove a peer and its deliveries.
    pub fn revoke(&mut self, peer: &str) -> Result<()> {
        self.db.revoke_device(peer).map_err(err)
    }
    /// Read inbox and outbox records.
    pub fn list(&self) -> Result<Vec<Item>> {
        let rows = self.db.visible_items([]).map_err(err)?;
        rows.map(|r| serde_json::from_slice(&r.map_err(err)?).map_err(|e| e.to_string()))
            .collect()
    }
    /// Read a single delivery.
    pub fn load(&self, id: &str) -> Result<Item> {
        let bytes: Vec<u8> = self
            .db
            .item_body(xihe_sqlite::params![id])
            .optional()
            .map_err(err)?
            .ok_or("设备记录已移除")?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }
    /// Save an updated delivery.
    pub fn save(&self, item: &Item) -> Result<()> {
        self.db.save_device_item(&Self::encode(item)?).map_err(err)
    }
    fn encode(item: &Item) -> Result<xihe_sqlite::DeviceItem<'_>> {
        Ok(xihe_sqlite::DeviceItem {
            id: &item.id,
            peer: &item.peer,
            body: serde_json::to_vec(item).map_err(|e| e.to_string())?,
            pending: item.pending,
            due: item.due,
            ready: item.executes_here() && item.phase == Phase::Approved,
        })
    }
    fn enqueue(&self, items: &[Item], key: Option<&str>) -> Result<bool> {
        let batch = items.iter().map(Self::encode).collect::<Result<Vec<_>>>()?;
        self.db
            .enqueue_items(&batch, LIMIT, key)
            .map_err(|e| match e {
                xihe_sqlite::Error::Capacity => "设备记录已满，请清理已结束的记录".to_owned(),
                _ => err(e),
            })
    }
    /// Queue a batch in one transaction.
    pub fn insert(&mut self, items: &[Item]) -> Result<()> {
        self.enqueue(items, None).map(|_| ())
    }
    /// Store a notification and its idempotency key in one commit.
    pub fn queue_notice(&mut self, key: &str, item: &Item) -> Result<bool> {
        if item.incoming || item.content.kind != Kind::Notice || key.is_empty() {
            return Err("无效通知".into());
        }
        item.content.check()?;
        self.enqueue(std::slice::from_ref(item), Some(&format!("notice:{key}")))
    }
    /// Discard a delivery without losing deduplication history.
    pub fn dismiss(&self, id: &str) -> Result<()> {
        let item = self.load(id)?;
        let scheduled = !item.incoming && item.pending && item.due > now();
        if !scheduled
            && (item.pending
                || matches!(
                    item.phase,
                    Phase::Running | Phase::Approved | Phase::Waiting
                ))
        {
            return Err("请先完成当前任务和同步".into());
        }
        self.db
            .dismiss_item(xihe_sqlite::params![id])
            .map_err(err)?;
        Ok(())
    }
    /// Next approved task for local execution.
    pub fn ready(&self) -> Result<Option<Item>> {
        self.db
            .ready_items([])
            .optional()
            .map_err(err)?
            .map(|id| self.load(&id))
            .transpose()
    }
    // Only the oldest due envelope per peer can enter the transport at a time.
    /// Pending delivery and peer IDs ready to transmit.
    pub fn due(&self) -> Result<Vec<(String, String)>> {
        self.db
            .due_items(xihe_sqlite::params![now()])
            .map_err(err)?
            .collect::<xihe_sqlite::Result<_>>()
            .map_err(err)
    }
    /// Validate and commit a packet from an authenticated peer before acknowledging it.
    pub fn accept(
        &mut self,
        peer: &str,
        packet: Packet,
    ) -> std::result::Result<bool, ReceiveError> {
        let source = self
            .peers()?
            .into_iter()
            .find(|p| p.id == peer)
            .ok_or("未授权设备")?;
        if !Uuid::try_parse(packet.id()).is_ok_and(|v| v.to_string() == packet.id()) {
            return Err("无效设备事件".into());
        }
        match packet {
            Packet::Offer { id, content } => {
                content.check().map_err(ReceiveError::Declined)?;
                if content.kind.task() && !source.tasks {
                    return Err("未授权任务请求".into());
                }
                let seen: Option<String> = self
                    .db
                    .item_peer(xihe_sqlite::params![&id])
                    .optional()
                    .map_err(err)?;
                if let Some(old) = seen {
                    if old != peer {
                        return Err("无效设备事件".into());
                    }
                    return Ok(false);
                }
                let phase = if content.kind.task() {
                    Phase::Waiting
                } else {
                    Phase::Shared
                };
                self.insert(&[Item {
                    batch: String::new(),
                    id,
                    content,
                    peer: peer.into(),
                    phase,
                    created: now(),
                    incoming: true,
                    pending: false,
                    answer: String::new(),
                    agent: String::new(),
                    model: String::new(),
                    due: 0,
                }])?;
            }
            Packet::Status { id, phase, answer } => {
                let mut row = self.load(&id).map_err(|e| {
                    if e == "设备记录已移除" {
                        ReceiveError::Declined(e)
                    } else {
                        ReceiveError::Storage(e)
                    }
                })?;
                if row.peer != peer || !row.content.kind.task() || answer.len() > MAX_TEXT {
                    return Err("无效任务回执".into());
                }
                if row.phase == phase
                    || (row.phase == Phase::Running
                        && phase == Phase::Approved
                        && !row.incoming
                        && row.content.kind == Kind::Review)
                    || matches!(
                        row.phase,
                        Phase::Completed | Phase::Rejected | Phase::Interrupted | Phase::Failed
                    )
                {
                    return Ok(false);
                }
                if row.executes_here() {
                    // Only the designated reviewer may release a locally authored text request.
                    if row.incoming
                        || row.content.kind != Kind::Review
                        || row.phase != Phase::Waiting
                        || !matches!(phase, Phase::Approved | Phase::Rejected)
                        || !answer.is_empty()
                    {
                        return Err("无效的远程审批".into());
                    }
                } else if !matches!(
                    phase,
                    Phase::Running
                        | Phase::Completed
                        | Phase::Failed
                        | Phase::Interrupted
                        | Phase::Rejected
                ) || (row.incoming && row.phase == Phase::Waiting)
                {
                    return Err("无效任务状态".into());
                }
                row.phase = phase;
                row.answer = answer;
                row.pending = false;
                self.save(&row)?;
            }
        }
        Ok(true)
    }
}
