//! Persistent peer policy and the volatile state associated with one network.
pub mod ledger;
pub mod network;
#[cfg(test)]
mod tests;

use crate::device::{self, Content, Devices, Item, Kind, Peer, Phase};
use ledger::{Exchange, Ledger, Packet};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Errors intended for the local application, never sent to a peer.
pub type Result<T> = std::result::Result<T, String>;

/// State for one local identity. A default node opens no files or sockets.
#[derive(Default)]
pub struct Node {
    store: Option<Ledger>,
    addresses: Vec<String>,
    online: HashMap<String, device::PathKind>,
    /// Most recent network or application delivery problem.
    pub issue: String,
    verified: Vec<String>,
    diagnostics: crate::address::Diagnostics,
    #[cfg(desktop)]
    probe: network::Probe,
    pairing: network::Session,
}

impl Node {
    /// Open the device store in an existing, application-owned directory.
    pub fn open(root: &std::path::Path) -> Result<Self> {
        let db = Ledger::open(root)?;
        let automatic = cfg!(desktop) && db.get("auto_probe")? != "0";
        Ok(Self {
            store: Some(db),
            diagnostics: crate::address::Diagnostics {
                automatic,
                ..Default::default()
            },
            ..Self::default()
        })
    }
    /// Whether identity and persistent storage have been initialized.
    pub fn is_open(&self) -> bool {
        self.store.is_some()
    }
    /// Discard live routes and pairing credentials on network shutdown.
    pub fn reset(&mut self) {
        self.online.clear();
        self.addresses.clear();
        self.verified.clear();
        self.diagnostics = crate::address::Diagnostics {
            automatic: self.diagnostics.automatic,
            ..Default::default()
        };
        #[cfg(desktop)]
        {
            self.probe = Default::default();
        }
        self.pairing = Default::default();
    }
    /// Remove persisted permissions and pending approvals for a device.
    pub fn revoke(&mut self, peer: &str) -> Result<()> {
        self.db_mut()?.revoke(peer)?;
        if self.pairing.view.remote == peer {
            self.pairing = Default::default();
        }
        self.online.remove(peer);
        Ok(())
    }
    /// Read the local peer and packet store.
    pub fn db(&self) -> Result<&Ledger> {
        self.store.as_ref().ok_or_else(|| "设备互联未开启".into())
    }
    /// Access the store for a transaction.
    pub fn db_mut(&mut self) -> Result<&mut Ledger> {
        self.store.as_mut().ok_or_else(|| "设备互联未开启".into())
    }
    /// Increment the user-visible activity counter.
    pub fn changed(&self) -> Result<()> {
        let db = self.db()?;
        let n = db.get("revision")?.parse::<u64>().unwrap_or_default();
        db.set("revision", &n.saturating_add(1).to_string())
    }
    // The activity counter intentionally excludes local edits and link changes.
    // Use a separate cache validator for UI polling, without loading item bodies.
    /// Cheap polling fingerprint. Include the driver generation and active state.
    pub fn version(&self, generation: u64, enabled: bool) -> String {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Some(db) = &self.store else {
            return String::new();
        };
        let mut hash = DefaultHasher::new();
        let mut online = self.online.iter().collect::<Vec<_>>();
        online.sort_unstable();
        (
            db.key.public().to_peer_id(),
            db.changes(),
            generation,
            enabled,
            &self.addresses,
            &self.issue,
            &self.pairing.view,
            &self.verified,
            &self.diagnostics,
            online,
        )
            .hash(&mut hash);
        format!("{:x}", hash.finish())
    }
    /// Build a UI snapshot without exposing any device private keys.
    pub fn snapshot(&self, generation: u64, enabled: bool) -> Result<Devices> {
        let Some(db) = &self.store else {
            return Ok(Devices::default());
        };
        let mut peers = db.peers()?;
        for peer in &mut peers {
            peer.path = self.online.get(&peer.id).copied();
            peer.online = peer.path.is_some();
        }
        Ok(Devices {
            platform: std::env::consts::OS.to_owned(),
            enabled,
            identity: db.key.public().to_peer_id().to_string(),
            addresses: self.addresses.clone(),
            relay: db.get("relay")?,
            hosting: device::Hosting::load(db)?,
            pairing: self.pairing.view.clone(),
            verified: self.verified.clone(),
            diagnostics: self.diagnostics.clone(),
            peers,
            items: db.list()?,
            issue: self.issue.clone(),
            notifications: db.get("notify")? == "1",
            version: self.version(generation, enabled),
            revision: db.get("revision")?.parse().unwrap_or_default(),
        })
    }

    /// Validate and persist a relay reservation endpoint for the next launch.
    pub fn set_relay(&self, address: &str) -> Result<()> {
        if !address.is_empty() {
            let (_, id) = network::endpoint(address)?;
            if address.contains("p2p-circuit") || id == self.db()?.peer_id() {
                return Err("中继地址无效".into());
            }
        }
        self.db()?.set("relay", address)
    }

    /// Save validated desktop hosting settings for the next launch.
    pub fn set_hosting(&self, config: &device::Hosting) -> Result<()> {
        config.validate()?;
        self.db()?.set(
            "hosting",
            &serde_json::to_string(config).map_err(|e| e.to_string())?,
        )
    }
}

/// Pairing controls called by the local user interface only.
pub trait PairDevices {
    /// Issue one short-lived desktop invitation for a local listener.
    fn invite(&mut self, address: String) -> Result<()>;
    /// Validate a scanned invitation and initiate the authenticated exchange.
    fn join(&mut self, code: &str) -> Result<()>;
    /// Confirm or reject the authenticated identity currently on screen.
    fn answer(&mut self, peer: String, accept: bool) -> Result<()>;
    /// Invalidate the pending invitation or stop requesting approval.
    fn cancel_pairing(&mut self);
    /// Manually add a peer or change locally granted permissions.
    fn pair(
        &mut self,
        name: String,
        address: String,
        alternatives: Vec<String>,
        tasks: bool,
    ) -> Result<()>;
}

impl PairDevices for Node {
    fn invite(&mut self, address: String) -> Result<()> {
        // Enforce eligibility here too, including every alternate embedded in the QR.
        let routes = self
            .addresses
            .iter()
            .filter(|a| crate::address::Scope::of(a).allows_pairing(self.verified.contains(a)))
            .cloned()
            .collect::<Vec<_>>();
        self.pairing.invite(address, &routes)
    }
    fn join(&mut self, code: &str) -> Result<()> {
        self.pairing.join(code, self.db()?.peer_id())
    }
    fn answer(&mut self, peer: String, accept: bool) -> Result<()> {
        self.pairing
            .answer(self.store.as_ref().ok_or("设备互联未开启")?, peer, accept)
    }
    fn cancel_pairing(&mut self) {
        self.pairing = Default::default();
    }
    fn pair(
        &mut self,
        name: String,
        address: String,
        alternatives: Vec<String>,
        tasks: bool,
    ) -> Result<()> {
        let (primary, id) = network::paired_endpoint(address.trim())?;
        let (address, alternatives) = if let Some(primary) = primary {
            let routes = network::alternatives(&primary, id, alternatives, false)?;
            (primary.to_string(), routes)
        } else {
            if !alternatives.is_empty()
                || !self
                    .db()?
                    .peers()?
                    .iter()
                    .any(|p| p.id == id.to_string() && p.address == address)
            {
                return Err("请输入完整设备地址".into());
            }
            (address, Vec::new())
        };
        let peer = Peer {
            alternatives,
            name: name.trim().into(),
            id: id.to_string(),
            address,
            tasks,
            ..Peer::default()
        };
        if !tasks
            && self.db()?.list()?.iter().any(|i| {
                i.peer == peer.id
                    && i.incoming
                    && i.content.kind.task()
                    && matches!(i.phase, Phase::Waiting | Phase::Running | Phase::Approved)
            })
        {
            return Err("请先处理待批准的任务，或移除设备".into());
        }
        self.db()?.pair(&peer)?;
        self.issue.clear();

        Ok(())
    }
}
