//! Peer-to-peer requests never enter Workspace::dispatch. Only the local UI
//! can grant access, choose a model, approve tools, or import shared text.
mod execute;
mod ledger;
mod network;
mod push;
#[cfg(test)]
mod tests;

use super::*;
use device::{Action, Content, Devices, Item, Kind, Peer, Phase};
use ledger::{Exchange, Ledger, Packet, Validate};
use network::{Network, endpoint};
use std::collections::HashSet;
use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct Hub {
    store: Option<Ledger>,
    task: Option<JoinHandle<()>>,
    generation: u64,
    addresses: Vec<String>,
    online: HashMap<String, device::PathKind>,
    running: HashMap<String, JoinHandle<()>>,
    issue: String,
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Hub {
    fn stop(&mut self) {
        self.generation += 1;
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
        for (_, handle) in self.running.drain() {
            handle.abort();
        }
        self.online.clear();
        self.addresses.clear();
    }
    fn db(&self) -> Result<&Ledger> {
        self.store.as_ref().ok_or_else(|| "设备互联未开启".into())
    }
    fn db_mut(&mut self) -> Result<&mut Ledger> {
        self.store.as_mut().ok_or_else(|| "设备互联未开启".into())
    }
    fn remember_port(&self, proto: &str, port: u16) -> Result<()> {
        if self.db()?.get(proto)? != port.to_string() {
            self.db()?.set(proto, &port.to_string())?;
        }
        Ok(())
    }
    fn changed(&self) -> Result<()> {
        let db = self.db()?;
        let n = db.get("revision")?.parse::<u64>().unwrap_or_default();
        db.set("revision", &n.saturating_add(1).to_string())
    }
    // The activity counter intentionally excludes local edits and link changes.
    // Use a separate cache validator for UI polling, without loading item bodies.
    fn version(&self) -> String {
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
            self.generation,
            self.task.as_ref().is_some_and(|t| !t.is_finished()),
            &self.addresses,
            &self.issue,
            online,
        )
            .hash(&mut hash);
        format!("{:x}", hash.finish())
    }
    fn snapshot(&self) -> Result<Devices> {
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
            enabled: self.task.as_ref().is_some_and(|t| !t.is_finished()),
            identity: db.key.public().to_peer_id().to_string(),
            addresses: self.addresses.clone(),
            relay: db.get("relay")?,
            peers,
            items: db.list()?,
            issue: self.issue.clone(),
            notifications: db.get("notify")? == "1",
            version: self.version(),
            revision: db.get("revision")?.parse().unwrap_or_default(),
        })
    }
    fn interrupt(&mut self) -> Result<()> {
        self.stop();
        let db = self.db()?;
        for mut row in db.list()? {
            if row.executes_here() && matches!(row.phase, Phase::Running | Phase::Approved) {
                row.phase = Phase::Interrupted;
                row.pending = true;
                db.save(&row)?;
            }
        }
        Ok(())
    }
}

impl Workspace {
    fn launch_network(self: &Arc<Self>, hub: &mut Hub) -> Result<()> {
        let network = Network::start(hub.db()?)?;
        hub.db()?.set("enabled", "1")?;
        hub.issue.clear();
        hub.generation += 1;
        hub.task = Some(tokio::spawn(
            network.run(Arc::downgrade(self), hub.generation),
        ));
        Ok(())
    }
    #[cfg(target_os = "android")]
    pub(crate) fn discovery_enabled(&self) -> bool {
        self.devices
            .lock()
            .is_ok_and(|hub| hub.task.as_ref().is_some_and(|t| !t.is_finished()))
    }
    pub(super) fn resume_devices(self: &Arc<Self>) {
        if !self.root.join("devices.sqlite").exists() {
            return;
        }
        if let Err(e) = self.devices(Action::List) {
            eprintln!("设备互联无法恢复，{e}");
        }
    }
    pub(super) fn devices(self: &Arc<Self>, action: Action) -> Result<Value> {
        let mut h = self.devices.lock().map_err(|_| "设备互联已停止")?;
        if matches!(action, Action::Pulse) {
            if h.task.is_none() {
                return Ok(json!(null));
            }
            let db = h.db()?;
            return Ok(if db.get("notify")? == "1" {
                json!(db.get("revision")?)
            } else {
                Value::Null
            });
        }
        if h.store.is_none() {
            if !self.root.join("devices.sqlite").exists()
                && matches!(action, Action::Changes { .. })
            {
                return Ok(Value::Null);
            }
            if !self.root.join("devices.sqlite").exists()
                && !matches!(action, Action::Enable { enabled: true })
            {
                return if matches!(action, Action::List | Action::Enable { enabled: false }) {
                    Ok(json!(Devices::default()))
                } else {
                    Err("请先开启设备互联".into())
                };
            }
            h.store = Some(Ledger::open(&self.root)?);
            if h.db()?.get("enabled")? == "1"
                && !matches!(action, Action::Enable { .. })
                && let Err(e) = self.launch_network(&mut h)
            {
                h.issue = e;
            }
        }
        match action {
            Action::Changes { version } if version == h.version() => return Ok(Value::Null),
            Action::Changes { .. } | Action::List | Action::Pulse => {}
            Action::Enable { enabled: false } => {
                h.db()?.set("enabled", "0")?;
                h.interrupt()?;
            }
            Action::Enable { enabled: true } => {
                if h.task.as_ref().is_none_or(|t| t.is_finished()) {
                    self.launch_network(&mut h)?;
                }
            }
            Action::Notifications { enabled } => {
                h.db()?.set("notify", if enabled { "1" } else { "0" })?;
            }
            Action::Revoke { peer } => {
                let ids: Vec<_> = h
                    .db()?
                    .list()?
                    .into_iter()
                    .filter(|r| r.peer == peer)
                    .map(|r| r.id)
                    .collect();
                h.db_mut()?.revoke(&peer)?;
                h.online.remove(&peer);
                for id in ids {
                    if let Some(run) = h.running.remove(&id) {
                        run.abort();
                    }
                }
            }
            Action::Dismiss { id } => h.db()?.dismiss(&id)?,
            _ if h.task.is_none() => return Err("请先开启设备互联".into()),
            Action::Inspect { code } => {
                let peer = network::inspect(&code, h.db()?.key.public().to_peer_id())?;
                return Ok(json!(peer));
            }
            Action::Relay { address } => {
                if !address.is_empty() {
                    let (_, id) = endpoint(&address)?;
                    if address.contains("p2p-circuit") || id == h.db()?.key.public().to_peer_id() {
                        return Err("中继地址无效".into());
                    }
                }
                if !h.running.is_empty() {
                    return Err("请等待设备任务结束再切换中继".into());
                }
                h.db()?.set("relay", &address)?;
                h.stop();
                self.launch_network(&mut h)?;
            }
            Action::Pair {
                alternatives,
                name,
                address,
                tasks,
            } => {
                let (primary, id) = endpoint(address.trim())?;
                let alternatives = network::alternatives(&primary, id, alternatives, false)?;
                let peer = Peer {
                    alternatives,
                    name: name.trim().into(),
                    id: id.to_string(),
                    address: primary.to_string(),
                    tasks,
                    ..Peer::default()
                };
                if !tasks
                    && h.db()?.list()?.iter().any(|i| {
                        i.peer == peer.id
                            && i.incoming
                            && i.content.kind.task()
                            && matches!(i.phase, Phase::Waiting | Phase::Running | Phase::Approved)
                    })
                {
                    return Err("请先处理待批准的任务，或移除设备".into());
                }
                h.db()?.pair(&peer)?;
                h.issue.clear();
            }
            Action::Send {
                peers,
                content,
                agent,
                model,
                delay,
            } => {
                content.check()?;
                if peers.is_empty()
                    || peers.len() > 4
                    || peers.iter().collect::<HashSet<_>>().len() != peers.len()
                    || (peers.len() > 1 && content.kind != Kind::Ask)
                    || delay > 525600
                {
                    return Err("请选择 1 台设备，模型问答最多可选 4 台，延迟限一年".into());
                }
                if content.kind == Kind::Review {
                    self.check_model(&agent, &model)?;
                }
                let available = h.db()?.peers()?;
                let created = jobs::now();
                let mut batch = vec![];
                let group = if peers.len() > 1 {
                    Uuid::new_v4().to_string()
                } else {
                    String::new()
                };
                for peer in peers {
                    if !available.iter().any(|p| p.id == peer) {
                        return Err("请先核对设备身份".into());
                    }
                    let approval = content.kind == Kind::Review;
                    batch.push(Item {
                        batch: group.clone(),
                        id: Uuid::new_v4().to_string(),
                        peer,
                        created,
                        incoming: false,
                        due: created + u64::from(delay) * 60,
                        content: content.clone(),
                        pending: true,
                        phase: if content.kind.task() {
                            Phase::Waiting
                        } else {
                            Phase::Shared
                        },
                        agent: if approval {
                            agent.clone()
                        } else {
                            String::new()
                        },
                        model: if approval {
                            model.clone()
                        } else {
                            String::new()
                        },
                        answer: String::new(),
                    });
                }
                h.db_mut()?.insert(&batch)?;
            }
            Action::Decide {
                id,
                allow,
                agent,
                model,
            } => {
                let db = h.db()?;
                let mut item = db.load(&id)?;
                if !item.incoming
                    || item.phase != Phase::Waiting
                    || !item.content.kind.task()
                    || !db.peers()?.iter().any(|p| p.id == item.peer && p.tasks)
                {
                    return Err("审批已失效".into());
                }
                if allow && item.executes_here() {
                    let invocation = self.prepare(&item.content, &agent, &model)?;
                    item.agent = agent;
                    item.model = model;
                    self.launch_work(&mut h, item, invocation)?;
                } else {
                    item.phase = if allow {
                        Phase::Approved
                    } else {
                        Phase::Rejected
                    };
                    item.pending = !allow || !item.executes_here();
                    db.save(&item)?;
                }
            }
        }
        Ok(json!(h.snapshot()?))
    }
}
