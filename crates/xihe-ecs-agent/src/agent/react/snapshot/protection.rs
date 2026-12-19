//! 仅加密快照载荷。版本和槽位名参与认证。密钥不写入快照。
use super::{SysResult, error};
use ring::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use std::sync::Arc;

pub(super) const HEADER: &[u8; 8] = b"XIHEENC1";

#[derive(Clone, Default)]
pub(super) struct Protection(Option<Arc<LessSafeKey>>);

impl Protection {
    pub(super) fn new(key: [u8; 32]) -> SysResult<Self> {
        let raw = UnboundKey::new(&aead::AES_256_GCM, &key)
            .map_err(|_| error("invalid checkpoint key"))?;
        Ok(Self(Some(Arc::new(LessSafeKey::new(raw)))))
    }
    fn aad(slot: &str) -> Aad<Vec<u8>> {
        Aad::from([HEADER.as_slice(), slot.as_bytes()].concat())
    }
    pub(super) fn seal(&self, slot: &str, mut bytes: Vec<u8>) -> SysResult<Vec<u8>> {
        let Some(key) = &self.0 else { return Ok(bytes) };
        let mut nonce = [0u8; aead::NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| error("checkpoint randomness unavailable"))?;
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Self::aad(slot),
            &mut bytes,
        )
        .map_err(|_| error("checkpoint encryption failed"))?;
        Ok([HEADER.as_slice(), &nonce, &bytes].concat())
    }
    pub(super) fn open(&self, slot: &str, mut bytes: Vec<u8>) -> SysResult<Vec<u8>> {
        let failed = || error("checkpoint authentication failed");
        let Some(key) = &self.0 else {
            if bytes.starts_with(HEADER) {
                return Err(error("encrypted checkpoint needs a key"));
            }
            return Ok(bytes);
        };
        if !bytes.starts_with(HEADER) {
            return Err(failed());
        }
        let data = &mut bytes[HEADER.len()..];
        let (prefix, ciphertext) = data
            .split_at_mut_checked(aead::NONCE_LEN)
            .ok_or_else(failed)?;
        let nonce = Nonce::try_assume_unique_for_key(prefix).map_err(|_| failed())?;
        let plain = key
            .open_in_place(nonce, Self::aad(slot), ciphertext)
            .map_err(|_| failed())?;
        Ok(plain.to_vec())
    }
}
