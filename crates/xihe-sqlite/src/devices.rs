//! Named operations for devices.
repository! {
    DevicesStore;
    init init_devices("devices", "PRAGMA secure_delete=ON;", include_str!("../migrations/devices/001.sql"), "");
    fetch setting(1, String) =>
        "SELECT v FROM settings WHERE k=?1";
    write set_setting(2) =>
        "INSERT OR REPLACE INTO settings VALUES (?1,?2)";
    list peers(0) =>
        "SELECT id,label,addr,tasks FROM peers ORDER BY label";
    list peer_routes(0) =>
        "SELECT peer,addr FROM peer_routes ORDER BY peer,addr";
    write pair_peer(4) =>
        "INSERT OR REPLACE INTO peers VALUES (?1,?2,?3,?4)";
    write clear_routes(1) =>
        "DELETE FROM peer_routes WHERE peer=?1";
    write add_route(2) =>
        "INSERT INTO peer_routes VALUES (?1,?2)";
    write revoke_routes(1) =>
        "DELETE FROM peer_routes WHERE peer=?1";
    write delete_peer(1) =>
        "DELETE FROM peers WHERE id=?1";
    write redact_deliveries(1) =>
        "UPDATE items SET body=NULL,pending=0,ready=0 WHERE peer=?1";
    scan visible_items(0, Vec<u8>) =>
        "SELECT body FROM items WHERE body IS NOT NULL ORDER BY rowid DESC";
    fetch item_body(1, Vec<u8>) =>
        "SELECT body FROM items WHERE id=?1 AND body IS NOT NULL";
    write store_item(6) =>
        "INSERT INTO items VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET body=excluded.body,pending=excluded.pending,due=excluded.due,ready=excluded.ready";
    fetch item_count_active(0, usize) =>
        "SELECT count(*) FROM items WHERE body IS NOT NULL";
    write remember_notice(2) =>
        "INSERT OR IGNORE INTO settings VALUES(?,?)";
    write dismiss_item(1) =>
        "UPDATE items SET body=NULL,pending=0,ready=0 WHERE id=?1";
    fetch ready_items(0, String) =>
        "SELECT id FROM items WHERE ready=1 ORDER BY rowid LIMIT 1";
    scan due_items(1, (String,String)) =>
        "SELECT id,peer FROM items WHERE rowid IN (
             SELECT MIN(rowid) FROM items WHERE pending=1 AND due<=?1 GROUP BY peer
         )";
    fetch item_peer(1, String) =>
        "SELECT peer FROM items WHERE id=?1";
}

impl crate::Store {
    /// Changes on this handle, including writes made inside transactions.
    pub fn total_changes(&self) -> u64 {
        self.one("SELECT total_changes()", &[], |row| row.get(0))
            .expect("SQLite always has a total_changes counter")
    }
}

use crate::{Result, Store, params};

/// Serialized delivery, prepared and validated by the protocol layer.
pub struct DeviceItem<'a> {
    /// Stable device message ID.
    pub id: &'a str,
    /// Remote peer.
    pub peer: &'a str,
    /// Serialized message.
    pub body: Vec<u8>,
    /// Awaiting delivery.
    pub pending: bool,
    /// Earliest retry time.
    pub due: u64,
    /// Approved for local execution.
    pub ready: bool,
}

impl Store {
    /// Persist all addresses in the same transaction as the paired peer.
    pub fn pair_device(
        &self,
        id: &str,
        name: &str,
        address: &str,
        tasks: bool,
        alternatives: &[String],
    ) -> Result<()> {
        let tx = self.immediate()?;
        tx.pair_peer(params![id, name, address, tasks])?;
        tx.clear_routes(params![id])?;
        for route in alternatives {
            tx.add_route(params![id, route])?;
        }
        tx.commit()
    }

    /// Remove the identity and redact pending items, keeping deduplication IDs.
    pub fn revoke_device(&self, peer: &str) -> Result<()> {
        let tx = self.immediate()?;
        tx.revoke_routes(params![peer])?;
        tx.delete_peer(params![peer])?;
        tx.redact_deliveries(params![peer])?;
        tx.commit()
    }

    /// Update a single validated delivery.
    pub fn save_device_item(&self, item: &DeviceItem<'_>) -> Result<()> {
        self.store_item(params![
            item.id,
            item.peer,
            item.body,
            item.pending,
            item.due,
            item.ready
        ])?;
        Ok(())
    }

    /// Atomically reserve an optional notice key and enqueue a validated batch.
    pub fn enqueue_items(
        &self,
        items: &[DeviceItem<'_>],
        limit: usize,
        notice: Option<&str>,
    ) -> Result<bool> {
        let tx = self.immediate()?;
        if let Some(key) = notice {
            let [item] = items else {
                return Err(crate::Error::InvalidQuery);
            };
            if tx.remember_notice(params![key, item.id])? == 0 {
                return Ok(false);
            }
        }
        let used: usize = tx.item_count_active([])?;
        if used.saturating_add(items.len()) > limit {
            return Err(crate::Error::Capacity);
        }
        for item in items {
            tx.save_device_item(item)?;
        }
        tx.commit()?;
        Ok(true)
    }
}
