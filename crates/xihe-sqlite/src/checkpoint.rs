//! Named operations for checkpoint.
repository! {
    CheckpointStore;
    init init_checkpoint("checkpoint", "PRAGMA foreign_keys=ON;", include_str!("../migrations/checkpoint/001.sql"), "");
    write mark_effect(2) =>
        "INSERT INTO xihe_effects(slot,agent) VALUES (?1,?2)
         ON CONFLICT(slot,agent) DO NOTHING";
    fetch previous_payload(2, Vec<u8>) =>
        "SELECT payload FROM xihe_checkpoints WHERE slot=?1 AND substr(payload,1,8)=?2";
    write save_checkpoint(2) =>
        "INSERT INTO xihe_checkpoints(slot,version,payload) VALUES (?1,1,?2)
         ON CONFLICT(slot) DO UPDATE SET version=excluded.version,payload=excluded.payload";
    write clear_effects(1) =>
        "DELETE FROM xihe_effects WHERE slot=?1";
    fetch checkpoint(1, (i64,Vec<u8>)) =>
        "SELECT version,payload FROM xihe_checkpoints WHERE slot=?1";
    scan checkpoint_effects(1, String) =>
        "SELECT agent FROM xihe_effects WHERE slot=?1";
}

use crate::{OptionalExtension, Store, params};
use std::collections::HashSet;

impl Store {
    /// Check the previous protected bytes under the writer lock. Never clear
    /// an effect until the replacement and its validation both succeed.
    pub fn replace_checkpoint<E>(
        &self,
        slot: &str,
        header: &[u8; 8],
        payload: &[u8],
        validate: impl FnOnce(Vec<u8>) -> Result<(), E>,
        error: impl Fn(crate::Error) -> E,
    ) -> Result<(), E> {
        let tx = self.immediate().map_err(&error)?;
        if let Some(prior) = tx
            .previous_payload(params![slot, header])
            .optional()
            .map_err(&error)?
        {
            validate(prior)?;
        }
        tx.save_checkpoint(params![slot, payload]).map_err(&error)?;
        tx.clear_effects(params![slot]).map_err(&error)?;
        tx.commit().map_err(error)
    }

    /// Read the snapshot and effect markers from the same generation.
    pub fn load_checkpoint(&self, slot: &str) -> crate::Result<(i64, Vec<u8>, HashSet<String>)> {
        let tx = self.transaction()?;
        let (version, bytes) = tx.checkpoint(params![slot])?;
        let effects = tx
            .checkpoint_effects(params![slot])?
            .collect::<crate::Result<_>>()?;
        tx.commit()?;
        Ok((version, bytes, effects))
    }
}
