//! Desktop-only adapter. The studio owns slot allocation and credential binding.
use crate::Result;
use uuid::Uuid;
use xihe_studio::Vault;

pub(crate) struct System;
impl System {
    fn entry(slot: &str) -> Result<keyring::Entry> {
        let slot = Uuid::parse_str(slot).map_err(|_| "系统凭据标识无效")?;
        keyring::Entry::new("com.app.xihe-app", &slot.to_string())
            .map_err(|_| "系统凭据库不可用".into())
    }
}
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
