//! Peer-to-peer requests never enter Workspace::dispatch. Only the local UI
//! can grant access, choose a model, approve tools, or import shared text.

mod board;
mod execute;
mod push;
#[cfg(test)]
mod tests;

use super::*;
use device::{Action, Content, Devices, Item, Kind, Phase};
use std::collections::HashSet;
use tokio::task::JoinHandle;
use xihe_p2p::{
    Node, PairDevices,
    ledger::{self, Exchange, Ledger, Validate},
    network::{self, Network, Update},
};

#[derive(Default)]
pub(super) struct Hub {
    node: Node,
    task: Option<JoinHandle<()>>,
    generation: u64,
    running: HashMap<String, JoinHandle<()>>,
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
        self.node.reset();
    }
    fn active(&self) -> bool {
        self.task.as_ref().is_some_and(|t| !t.is_finished())
    }
    fn interrupt(&mut self) -> Result<()> {
        self.stop();
        let db = self.node.db()?;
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
        // Migration may have revoked a device while its outbox was offline.
        let grants = self
            .mail()?
            .device_routes([])?
            .collect::<xihe_sqlite::Result<HashSet<String>>>()?;
        hub.stop_notices_matching(|peer| !grants.contains(&format!("device:{peer}")))?;
        let mut network = Network::start(hub.node.db()?)?;
        hub.node.db()?.set("enabled", "1")?;
        hub.node.issue.clear();
        hub.generation += 1;
        let generation = hub.generation;
        let host = Arc::downgrade(self);
        hub.task = Some(tokio::spawn(async move {
            loop {
                let event = network.next_event().await;
                let Some(ws) = host.upgrade() else { break };
                let Ok(mut hub) = ws.devices.lock() else {
                    break;
                };
                if hub.generation != generation {
                    break;
                }
                let result = network.process(&mut hub.node, event).and_then(|update| {
                    if let Update::Tick { wake } = update {
                        if push::Notice::configured().is_some() {
                            for target in wake {
                                let notice = push::Notice::new(
                                    hub.node.db()?,
                                    json!({"type":"wake","target":target}),
                                )?;
                                tokio::spawn(async move {
                                    if let Err(e) = notice.send().await {
                                        eprintln!("设备推送未送达，{e}");
                                    }
                                });
                            }
                        }
                        ws.run_approved(&mut hub)?;
                        ws.exchange_jobs(&mut hub)?;
                    }
                    Ok(())
                });
                if let Err(e) = result {
                    hub.node.issue = e;
                }
            }
        }));
        Ok(())
    }
    #[cfg(target_os = "android")]
    /// Whether Android should keep the multicast discovery lock.
    pub fn discovery_enabled(&self) -> bool {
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
            let db = h.node.db()?;
            return Ok(if db.get("notify")? == "1" {
                json!(db.get("revision")?)
            } else {
                Value::Null
            });
        }
        if !h.node.is_open() {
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
            h.node = Node::open(&self.root)?;
            if h.node.db()?.get("enabled")? == "1"
                && !matches!(action, Action::Enable { .. })
                && let Err(e) = self.launch_network(&mut h)
            {
                h.node.issue = e;
            }
        }
        // Only the foreground device page polls Changes. Startup and background
        // jobs never trigger public IP lookups. Keep the offline UI harness local.
        #[cfg(all(
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(test)
        ))]
        if matches!(action, Action::Changes { .. }) && h.active() {
            h.node.refresh_diagnostics(false);
        }
        match action {
            Action::Changes { version } if version == h.node.version(h.generation, h.active()) => {
                return Ok(Value::Null);
            }
            Action::Changes { .. } | Action::List | Action::Pulse => {}
            Action::Enable { enabled: false } => {
                h.node.db()?.set("enabled", "0")?;
                h.interrupt()?;
            }
            Action::Enable { enabled: true } => {
                if h.task.as_ref().is_none_or(|t| t.is_finished()) {
                    self.launch_network(&mut h)?;
                }
            }
            Action::Notifications { enabled } => {
                h.node
                    .db()?
                    .set("notify", if enabled { "1" } else { "0" })?;
            }
            Action::Revoke { peer } => {
                let ids: Vec<_> = h
                    .node
                    .db()?
                    .list()?
                    .into_iter()
                    .filter(|r| r.peer == peer)
                    .map(|r| r.id)
                    .collect();
                self.revoke_route(&format!("device:{peer}"))?;
                h.node.revoke(&peer)?;
                for id in ids {
                    if let Some(run) = h.running.remove(&id) {
                        run.abort();
                    }
                }
            }
            Action::Dismiss { id } => h.node.db()?.dismiss(&id)?,
            _ if h.task.is_none() => return Err("请先开启设备互联".into()),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Action::Diagnose { automatic } => match automatic {
                Some(enabled) => h.node.set_discovery(enabled)?,
                None => h.node.refresh_diagnostics(true),
            },
            #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
            Action::Diagnose { .. } => return Err("仅电脑端可以检测公网出口".into()),
            Action::Inspect { code } => {
                let peer = network::inspect(&code, h.node.db()?.peer_id())?;
                return Ok(json!(peer));
            }
            Action::Invite { address } => h.node.invite(address)?,
            Action::CancelPairing => h.node.cancel_pairing(),
            Action::Join { code } => h.node.join(&code)?,
            Action::AnswerPairing { peer, accept } => h.node.answer(peer, accept)?,
            Action::Hosting { .. } | Action::Relay { .. } if !h.running.is_empty() => {
                return Err("请等待设备任务结束再切换中继".into());
            }
            Action::Hosting { config } => {
                h.node.set_hosting(&config)?;
                h.stop();
                self.launch_network(&mut h)?;
            }
            Action::Relay { address } => {
                h.node.set_relay(&address)?;
                h.stop();
                self.launch_network(&mut h)?;
            }
            Action::Pair {
                alternatives,
                name,
                address,
                tasks,
            } => {
                h.node.pair(name, address, alternatives, tasks)?;
                for p in h.node.db()?.peers()?.into_iter().filter(|p| !p.tasks) {
                    h.stop_notices(&p.id)?;
                    self.revoke_route(&format!("device:{}", p.id))?;
                }
            }
            Action::Send {
                peers,
                content,
                agent,
                model,
                delay,
            } => {
                content.check()?;
                if content.kind == Kind::Notice {
                    return Err("仅允许由任务看板发送通知".into());
                }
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
                let available = h.node.db()?.peers()?;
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
                h.node.db_mut()?.insert(&batch)?;
            }
            Action::Decide {
                id,
                allow,
                agent,
                model,
            } => {
                let db = h.node.db()?;
                let mut item = db.load(&id)?;
                if item.content.kind == Kind::Board
                    || !item.incoming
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
        Ok(json!(h.node.snapshot(h.generation, h.active())?))
    }
}
