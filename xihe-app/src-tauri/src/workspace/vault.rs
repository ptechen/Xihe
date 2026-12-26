//! Only opaque slot identifiers are persisted in SQLite. The OS holds the connection and secret.
use super::*;
use rusqlite::{OptionalExtension, params};

#[derive(Serialize, Deserialize)]
struct Credential {
    studio: PathBuf,
    model: String,
    base: String,
    name: String,
    anthropic: bool,
    bearer: bool,
    agent: String,
    service: String,
    address: String,
    secret: String,
    id: String,
}
trait Vault {
    fn put(&self, slot: &str, value: &str) -> Result<()>;
    fn get(&self, slot: &str) -> Result<String>;
    fn remove(&self, slot: &str) -> Result<()>;
}
struct System;
#[cfg(desktop)]
impl System {
    fn entry(slot: &str) -> Result<keyring::Entry> {
        let slot = Uuid::parse_str(slot).map_err(|_| "系统凭据标识无效")?;
        keyring::Entry::new("com.app.xihe-app", &slot.to_string())
            .map_err(|_| "系统凭据库不可用".into())
    }
}
#[cfg(desktop)]
impl Vault for System {
    fn put(&self, slot: &str, value: &str) -> Result<()> {
        Self::entry(slot)?
            .set_password(value)
            .map_err(|_| "无法保存至系统凭据库".into())
    }
    fn get(&self, slot: &str) -> Result<String> {
        Self::entry(slot)?
            .get_password()
            .map_err(|_| "请解锁系统凭据库".into())
    }
    fn remove(&self, slot: &str) -> Result<()> {
        match Self::entry(slot)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err("无法删除系统凭据".into()),
        }
    }
}
#[cfg(not(desktop))]
impl Vault for System {
    fn put(&self, _: &str, _: &str) -> Result<()> {
        Err("仅电脑端可用".into())
    }
    fn get(&self, _: &str) -> Result<String> {
        Err("仅电脑端可用".into())
    }
    fn remove(&self, _: &str) -> Result<()> {
        Err("仅电脑端可用".into())
    }
}
impl Workspace {
    pub(super) fn remembered(&self) -> Result<Vec<String>> {
        self.query(|db| {
            db.prepare("SELECT id FROM vault ORDER BY preferred DESC")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
    }
    fn slot(&self, id: &str) -> Result<Option<String>> {
        self.query(|db| {
            db.query_row("SELECT slot FROM vault WHERE id=?", [id], |r| r.get(0))
                .optional()
        })
    }
    pub(super) fn forget(&self, id: &str) -> Result<()> {
        if let Some(slot) = self.slot(id)? {
            System.remove(&slot)?;
            self.query(|db| db.execute("DELETE FROM vault WHERE id=?", [id]))?;
            self.changed();
        }
        Ok(())
    }
    pub(super) fn remember(&self, id: &str, enabled: bool) -> Result<()> {
        self.remember_with(id, enabled, &System)
    }
    fn remember_with(&self, id: &str, enabled: bool, vault: &impl Vault) -> Result<()> {
        let s = self.lock()?;
        if !enabled {
            return self.forget(id);
        }
        let c = s.channels.get(id);
        let m = s.model(c.map_or(id, |c| c.info.model.as_str()))?;
        let credential = Credential {
            studio: self.root.canonicalize().map_err(|e| e.to_string())?,
            id: id.into(),
            base: m.base.clone(),
            name: m.name.clone(),
            model: m.id.clone(),
            anthropic: m.anthropic,
            bearer: m.bearer,
            agent: c.map(|c| c.info.agent.clone()).unwrap_or_default(),
            service: c.map(|c| c.info.service.clone()).unwrap_or_default(),
            address: c.map(|c| c.address.clone()).unwrap_or_default(),
            secret: c
                .map(|c| &c.secret)
                .or_else(|| s.keys.get(id))
                .ok_or("请先连接并输入凭据")?
                .clone(),
        };
        let slot = self.slot(id)?.unwrap_or_else(|| Uuid::new_v4().to_string());
        vault.put(
            &slot,
            &serde_json::to_string(&credential).map_err(|_| "系统凭据错误")?,
        )?;
        if let Err(e) = self.query(|db| {
            db.execute(
                "INSERT OR REPLACE INTO vault VALUES(?,?,?,?,?)",
                params![
                    id,
                    slot,
                    m.id,
                    credential.agent,
                    c.is_some_and(|c| c.info.primary)
                ],
            )
        }) {
            let _ = vault.remove(&slot);
            return Err(e);
        }
        self.changed();
        Ok(())
    }
    pub(super) fn restore_credentials(self: &Arc<Self>) {
        for id in self.remembered().unwrap_or_default() {
            if self.restore_credential(&id, &System).is_err() {
                eprintln!("系统凭据未恢复，请解锁或重新连接");
            }
        }
    }
    fn restore_credential(self: &Arc<Self>, id: &str, vault: &impl Vault) -> Result<()> {
        let value = vault.get(&self.slot(id)?.ok_or("未保存凭据")?)?;
        let c: Credential = serde_json::from_str(&value).map_err(|_| "系统凭据无效")?;
        let mut s = self.lock()?;
        let m = s.model(&c.model)?;
        if c.id != id
            || c.studio != self.root.canonicalize().map_err(|e| e.to_string())?
            || m.name != c.name
            || m.base != c.base
            || m.anthropic != c.anthropic
            || m.bearer != c.bearer
        {
            return Err("凭据的目标发生变化".into());
        }
        if c.service.is_empty() {
            if c.model != id {
                return Err("凭据不匹配".into());
            }
            s.keys.entry(c.model).or_insert(c.secret);
        } else {
            s.pinned(&c.agent, &c.model)?;
            if s.channels.values().any(|v| {
                v.info.agent == c.agent && v.info.model == c.model && v.info.service == c.service
            }) {
                return Ok(());
            }
            let mut channel = Channel::new(c.agent, c.model, c.service, c.secret, c.address)?;
            channel.id = id.into();
            channel.info.id = id.into();
            drop(s);
            self.attach_channel(channel)?;
        }
        self.changed();
        Ok(())
    }
}

#[tokio::test]
async fn restores_only_matching_credentials_and_recipients() {
    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, String>>);
    impl Vault for Memory {
        fn get(&self, slot: &str) -> Result<String> {
            self.0
                .lock()
                .unwrap()
                .get(slot)
                .cloned()
                .ok_or_else(|| "locked".into())
        }
        fn put(&self, slot: &str, value: &str) -> Result<()> {
            self.0.lock().unwrap().insert(slot.into(), value.into());
            Ok(())
        }
        fn remove(&self, slot: &str) -> Result<()> {
            self.0.lock().unwrap().remove(slot);
            Ok(())
        }
    }
    let memory = Memory::default();
    let (dir, _) = validation::fixture(vec![]).await;
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    ws.lock()
        .unwrap()
        .keys
        .insert("m".into(), "secret-text".into());
    ws.remember_with("m", true, &memory).unwrap();
    let c = Channel::new(
        "main".into(),
        "m".into(),
        "feishu".into(),
        "https://open.feishu.cn/open-apis/bot/v2/hook/example-token-000000".into(),
        String::new(),
    )
    .unwrap();
    let id = c.id.clone();
    ws.attach_channel(c).unwrap();
    ws.remember_with(&id, true, &memory).unwrap();
    drop(ws);
    let ws = Arc::new(Workspace::open(dir.path().into()).unwrap());
    ws.restore_credential("m", &memory).unwrap();
    ws.restore_credential(&id, &memory).unwrap();
    assert_eq!(ws.lock().unwrap().keys["m"], "secret-text");
    assert!(ws.lock().unwrap().channels.contains_key(&id));
    let snapshot = ws.snapshot().unwrap().to_string();
    assert!(!snapshot.contains("secret-text") && !snapshot.contains("example-token"));
    ws.lock().unwrap().saved.data.models[0].base = "http://127.0.0.1:99".into();
    assert!(ws.restore_credential("m", &memory).is_err());
}
