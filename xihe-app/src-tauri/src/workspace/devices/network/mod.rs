//! The transport allowlist and the inbox check both use the authenticated peer,
//! never an ID supplied in an application message. Relays are transport only.
#![allow(
    unreachable_code,
    reason = "NetworkBehaviour derives conversions for the infallible allowlist and connection limits events"
)]
mod routes;
#[cfg(test)]
mod tests;
use super::*;
use futures::StreamExt;
use libp2p::{
    Multiaddr, PeerId, StreamProtocol, Swarm, SwarmBuilder, allow_block_list, connection_limits,
    dcutr, identify, mdns,
    multiaddr::Protocol,
    noise, ping, relay,
    request_response::{self as rpc, Message, OutboundRequestId, ProtocolSupport},
    swarm::{
        NetworkBehaviour, SwarmEvent,
        behaviour::toggle::Toggle,
        dial_opts::{DialOpts, PeerCondition},
    },
    yamux,
};
use routes::{Address, Discover, Routes, SelectPath};
use std::{collections::HashSet, sync::Weak, time::Duration};
use tokio::time::{Instant, interval};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
enum Receipt {
    Saved,
    Declined,
    Retry,
}

#[derive(NetworkBehaviour)]
struct Protocols {
    allow: allow_block_list::Behaviour<allow_block_list::AllowedPeers>,
    limits: connection_limits::Behaviour,
    link: rpc::json::Behaviour<Packet, Receipt>,
    local: Toggle<mdns::tokio::Behaviour>,
    relay: relay::client::Behaviour,
    identify: identify::Behaviour,
    hole: dcutr::Behaviour,
    ping: ping::Behaviour,
}

pub(super) fn endpoint(text: &str) -> Result<(Multiaddr, PeerId)> {
    if text.len() > 512 {
        return Err("设备地址过长".into());
    }
    let address = text
        .parse::<Multiaddr>()
        .map_err(|_| "请输入完整设备地址")?;
    let mut parts = address.iter();
    let valid_ip = matches!(parts.next(),Some(Protocol::Ip4(ip)) if !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast());
    let valid_transport = match parts.next() {
        Some(Protocol::Tcp(p)) => p != 0,
        Some(Protocol::Udp(p)) => p != 0 && parts.next() == Some(Protocol::QuicV1),
        _ => false,
    };
    if valid_ip
        && valid_transport
        && let Some(Protocol::P2p(mut id)) = parts.next()
    {
        if let Some(extra) = parts.next() {
            if extra != Protocol::P2pCircuit {
                return Err("中继地址无效".into());
            }
            let Some(Protocol::P2p(target)) = parts.next() else {
                return Err("设备地址缺少身份".into());
            };
            id = target;
        }
        if parts.next().is_none() {
            return Ok((address, id));
        }
    }
    Err("请输入包含设备身份的 IPv4 TCP 或 QUIC 地址".into())
}

const MAX_ALTERNATIVES: usize = 5;
pub(super) fn alternatives(
    primary: &Multiaddr,
    peer: PeerId,
    addresses: Vec<String>,
    scanned: bool,
) -> Result<Vec<String>> {
    if addresses.len() > MAX_ALTERNATIVES {
        return Err("最多添加 5 个备用地址".into());
    }
    let mut result = Vec::new();
    for raw in addresses {
        let (addr, id) = endpoint(raw.trim())?;
        if id != peer || (scanned && addr.host().is_some_and(|ip| ip.is_loopback())) {
            return Err("备用地址必须属于同一设备".into());
        }
        let text = addr.to_string();
        if addr != *primary && !result.contains(&text) {
            result.push(text)
        }
    }
    Ok(result)
}

// Decoding a code never authorizes a peer or starts a connection.
pub(super) fn inspect(code: &str, local: PeerId) -> Result<Peer> {
    const INVALID: &str = "配对码无效，请扫描其他羲和设备的配对码。";
    if code.len() > 1024 {
        return Err(INVALID.into());
    }
    let invite: device::Invitation = serde_json::from_str(code).map_err(|_| INVALID)?;
    if invite.protocol != device::Invitation::PROTOCOL {
        return Err(INVALID.into());
    }
    let (address, id) = endpoint(&invite.address).map_err(|_| INVALID)?;
    if id == local || matches!(address.iter().next(),Some(Protocol::Ip4(ip)) if ip.is_loopback()) {
        return Err(INVALID.into());
    }
    let platform = match invite.platform.as_str() {
        "macos" => "Mac",
        "ios" => "iOS",
        "android" => "Android",
        "windows" => "Windows",
        "linux" => "Linux",
        _ => return Err(INVALID.into()),
    };
    let alternatives = alternatives(&address, id, invite.alternatives, true)?;
    let id = id.to_string();
    Ok(Peer {
        alternatives,
        name: format!("{} · {}", platform, &id[id.len().saturating_sub(6)..]),
        id,
        address: address.to_string(),
        ..Peer::default()
    })
}

pub(super) struct Network {
    swarm: Swarm<Protocols>,
    relays: HashSet<PeerId>,
    flight: HashMap<OutboundRequestId, (String, Phase, PeerId)>,
    routes: Routes,
    wakes: HashMap<PeerId, (String, Instant)>,
    busy: HashMap<PeerId, Instant>,
}

impl Network {
    pub fn start(db: &Ledger) -> Result<Self> {
        let id = db.key.public().to_peer_id();
        let mut swarm = SwarmBuilder::with_existing_identity(db.key.clone())
            .with_tokio()
            .with_tcp(
                Default::default(),
                noise::Config::new,
                yamux::Config::default,
            )
            .map_err(|e| e.to_string())?
            .with_quic_config(|mut cfg| {
                cfg.handshake_timeout = Duration::from_secs(3);
                cfg
            })
            .with_relay_client(noise::Config::new, yamux::Config::default)
            .map_err(|e| e.to_string())?
            .with_behaviour(|key, relay| {
                let local = mdns::tokio::Behaviour::new(
                    mdns::Config {
                        ttl: Duration::from_secs(30),
                        query_interval: Duration::from_secs(10),
                        ..Default::default()
                    },
                    id,
                )
                .ok();
                Protocols {
                    allow: Default::default(),
                    limits: connection_limits::Behaviour::new(
                        connection_limits::ConnectionLimits::default()
                            .with_max_pending_incoming(Some(16))
                            .with_max_established(Some(48))
                            .with_max_established_per_peer(Some(3)),
                    ),
                    link: rpc::json::Behaviour::with_codec(
                        rpc::json::codec::Codec::default()
                            .set_request_size_maximum(1024 * 1024)
                            .set_response_size_maximum(16),
                        [(
                            StreamProtocol::new("/xihe/devices/1"),
                            ProtocolSupport::Full,
                        )],
                        rpc::Config::default()
                            .with_max_concurrent_streams(12)
                            .with_request_timeout(Duration::from_secs(10)),
                    ),
                    local: Toggle::from(local),
                    relay,
                    identify: identify::Behaviour::new(identify::Config::new(
                        "/xihe/1".into(),
                        key.public(),
                    )),
                    hole: dcutr::Behaviour::new(id),
                    ping: ping::Behaviour::new(
                        ping::Config::new()
                            .with_interval(Duration::from_secs(5))
                            .with_timeout(Duration::from_secs(3)),
                    ),
                }
            })
            .unwrap_or_else(|never| match never {})
            .with_swarm_config(|cfg| cfg.with_idle_connection_timeout(Duration::from_secs(90)))
            .with_connection_timeout(Duration::from_secs(5))
            .build();
        let mut relays = HashSet::new();
        let relay = db.get("relay")?;
        if !relay.is_empty() {
            let (addr, r) = endpoint(&relay)?;
            swarm.behaviour_mut().allow.allow_peer(r);
            relays.insert(r);
            swarm
                .listen_on(addr.with(Protocol::P2pCircuit))
                .map_err(|e| e.to_string())?;
        }
        for proto in ["tcp", "udp"] {
            let port = db.get(proto)?.parse::<u16>().unwrap_or_default();
            let bind = |port| {
                format!(
                    "/ip4/0.0.0.0/{proto}/{port}{}",
                    if proto == "tcp" { "" } else { "/quic-v1" }
                )
                .parse::<Multiaddr>()
                .unwrap()
            };
            if let Err(error) = swarm
                .listen_on(bind(port))
                .or_else(|_| swarm.listen_on(bind(0)))
                && proto == "tcp"
            {
                return Err(error.to_string());
            }
        }
        Ok(Self {
            swarm,
            relays,
            flight: HashMap::new(),
            routes: Routes::default(),
            wakes: HashMap::new(),
            busy: HashMap::new(),
        })
    }

    fn reconcile(&mut self, h: &mut Hub) -> Result<()> {
        let db = h.db()?;
        let mut wanted = self.relays.clone();
        let mut targets = vec![];
        for peer in db.peers()? {
            let (addr, id) = endpoint(&peer.address)?;
            wanted.insert(id);
            let mut configured = vec![addr];
            for extra in peer.alternatives {
                let (address, target) = endpoint(&extra)?;
                if target == id {
                    configured.push(address);
                }
            }
            for address in &configured {
                for part in address.iter() {
                    if let Protocol::P2p(r) = part {
                        wanted.insert(r);
                    }
                }
            }
            targets.push((configured, id));
        }
        let allow = &mut self.swarm.behaviour_mut().allow;
        for old in allow.allowed_peers().clone().difference(&wanted) {
            allow.disallow_peer(*old);
            self.wakes.remove(old);
            self.busy.remove(old);
        }
        for id in wanted {
            allow.allow_peer(id);
        }
        let now = Instant::now();
        self.routes.maintain(now);
        let mut online = HashMap::new();
        for (configured, peer) in targets {
            // Replace a working path only once its successor has authenticated.
            for old in self.routes.superseded(peer) {
                self.swarm.close_connection(old);
            }
            if let Some(kind) = self.routes.active(peer) {
                online.insert(peer.to_string(), kind);
            }
            if let Some(addr) = self.routes.next(peer, &configured, now) {
                let opts = DialOpts::peer_id(peer)
                    .condition(PeerCondition::Always)
                    .addresses(vec![addr.clone()])
                    .build();
                let id = opts.connection_id();
                self.routes.dialing(id, peer, addr);
                if self.swarm.dial(opts).is_err() {
                    self.routes.failed(id, now);
                }
            }
        }
        let notify = push::Notice::configured().is_some() && db.get("notify")? == "1";
        for (id, target) in db.due()? {
            let peer = target.parse::<PeerId>().map_err(|_| "设备身份无效")?;
            if notify
                && !self.swarm.is_connected(&peer)
                && self
                    .wakes
                    .get(&peer)
                    .is_none_or(|(previous, at)| previous != &id && now >= *at)
                && db.load(&id)?.phase != Phase::Running
            {
                let notice = push::Notice::new(db, json!({"type":"wake","target":target}))?;
                self.wakes
                    .insert(peer, (id.clone(), now + Duration::from_secs(60)));
                tokio::spawn(async move {
                    if let Err(e) = notice.send().await {
                        eprintln!("设备推送未送达，{e}")
                    }
                });
            }
            if self.swarm.is_connected(&peer)
                && !self.flight.values().any(|(_, _, p)| *p == peer)
                && self.busy.get(&peer).is_none_or(|until| now >= *until)
            {
                let item = db.load(&id)?;
                let id = self
                    .swarm
                    .behaviour_mut()
                    .link
                    .send_request(&peer, item.packet());
                self.flight.insert(id, (item.id, item.phase, peer));
            }
        }
        h.online = online;
        Ok(())
    }

    // Upgrade older single-address pairings using only a second transport for
    // the same configured IP, advertised by the authenticated peer itself.
    fn learn_transports(db: &Ledger, peer: PeerId, listen: Vec<Multiaddr>) -> Result<()> {
        let Some(mut paired) = db.peers()?.into_iter().find(|p| p.id == peer.to_string()) else {
            return Ok(());
        };
        let (primary, _) = endpoint(&paired.address)?;
        if primary.transport() == device::PathKind::Relay
            || paired.alternatives.len() >= MAX_ALTERNATIVES
        {
            return Ok(());
        }
        let known = paired
            .alternatives
            .iter()
            .filter_map(|s| endpoint(s).ok().map(|v| v.0))
            .collect::<Vec<_>>();
        for remote in listen {
            let Ok(addr) = remote.with_p2p(peer) else {
                continue;
            };
            if addr.host() != primary.host()
                || addr.transport() == primary.transport()
                || addr.transport() == device::PathKind::Relay
                || endpoint(&addr.to_string()).is_err()
                || known
                    .iter()
                    .any(|a| a.host() == addr.host() && a.transport() == addr.transport())
            {
                continue;
            }
            paired.alternatives.push(addr.to_string());
            db.pair(&paired)?;
            break;
        }
        Ok(())
    }

    fn handle(&mut self, h: &mut Hub, event: SwarmEvent<ProtocolsEvent>) -> Result<()> {
        match event {
            SwarmEvent::NewListenAddr { address, .. } => {
                if !address.iter().any(|p| p == Protocol::P2pCircuit) {
                    for p in address.iter() {
                        match p {
                            Protocol::Tcp(port) => h.remember_port("tcp", port)?,
                            Protocol::Udp(port) => h.remember_port("udp", port)?,
                            _ => {}
                        }
                    }
                }
                let full = address
                    .with(Protocol::P2p(*self.swarm.local_peer_id()))
                    .to_string();
                if !h.addresses.contains(&full) {
                    h.addresses.push(full);
                }
                h.addresses
                    .sort_by_key(|a| (a.starts_with("/ip4/127."), a.contains("/udp/")));
            }
            SwarmEvent::ExpiredListenAddr { address, .. } => {
                let full = address
                    .with(Protocol::P2p(*self.swarm.local_peer_id()))
                    .to_string();
                h.addresses.retain(|a| a != &full);
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Local(mdns::Event::Discovered(found))) => {
                for (id, addr) in found {
                    self.routes.discovered(id, addr)
                }
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Local(mdns::Event::Expired(expired))) => {
                for (id, addr) in expired {
                    self.routes.expired(id, addr)
                }
            }
            SwarmEvent::ConnectionEstablished {
                peer_id,
                connection_id,
                endpoint,
                ..
            } => {
                self.routes.established(
                    connection_id,
                    peer_id,
                    endpoint.get_remote_address().clone(),
                    !endpoint.is_dialer(),
                );
            }
            SwarmEvent::OutgoingConnectionError { connection_id, .. } => {
                self.routes.failed(connection_id, Instant::now());
            }
            SwarmEvent::ConnectionClosed {
                connection_id,
                cause,
                ..
            } => {
                self.routes
                    .closed(connection_id, Instant::now(), cause.is_some());
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Ping(ping::Event {
                connection,
                result: Err(_),
                ..
            })) => {
                self.routes.closed(connection, Instant::now(), true);
                self.swarm.close_connection(connection);
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Identify(identify::Event::Received {
                info,
                peer_id,
                ..
            })) => {
                self.swarm.add_external_address(info.observed_addr);
                Self::learn_transports(h.db()?, peer_id, info.listen_addrs)?;
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Link(rpc::Event::Message {
                peer,
                message,
                ..
            })) => match message {
                Message::Request {
                    request, channel, ..
                } => {
                    let result = h.db_mut()?.accept(&peer.to_string(), request);
                    let receipt = match result {
                        Ok(_) => Receipt::Saved,
                        Err(ledger::ReceiveError::Declined(_)) => Receipt::Declined,
                        Err(ledger::ReceiveError::Storage(_)) => Receipt::Retry,
                    };
                    let _ = self
                        .swarm
                        .behaviour_mut()
                        .link
                        .send_response(channel, receipt);
                    if result.map_err(ledger::ReceiveError::message)? {
                        h.changed()?;
                    }
                }
                Message::Response {
                    request_id,
                    response,
                } => {
                    if let Some((id, phase, expected)) = self.flight.remove(&request_id)
                        && expected == peer
                        && let Ok(mut item) = h.db()?.load(&id)
                        && item.phase == phase
                        && item.pending
                    {
                        if response == Receipt::Retry {
                            self.busy
                                .insert(peer, Instant::now() + Duration::from_secs(30));
                            h.issue = "对端暂时无法保存记录，稍后将重试".into();
                            return Ok(());
                        }
                        item.pending = false;
                        if response == Receipt::Declined {
                            if !item.incoming && matches!(phase, Phase::Waiting | Phase::Shared) {
                                item.phase = Phase::Rejected;
                            } else {
                                h.issue = "对端拒收状态更新，请核对配对和空间".into();
                            }
                        }
                        h.db()?.save(&item)?;
                    }
                }
            },
            SwarmEvent::Behaviour(ProtocolsEvent::Link(rpc::Event::OutboundFailure {
                request_id,
                ..
            })) => {
                self.flight.remove(&request_id);
            }
            SwarmEvent::ListenerError { error, .. } => h.issue = error.to_string(),
            _ => {}
        }
        Ok(())
    }

    pub async fn run(mut self, host: Weak<Workspace>, generation: u64) {
        let mut tick = interval(Duration::from_millis(650));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let event =
                tokio::select! {e=self.swarm.select_next_some()=>Some(e),_=tick.tick()=>None};
            let Some(ws) = host.upgrade() else { break };
            let Ok(mut h) = ws.devices.lock() else { break };
            if h.generation != generation {
                break;
            }
            let result = if let Some(e) = event {
                self.handle(&mut h, e)
            } else {
                self.reconcile(&mut h).and_then(|_| ws.run_approved(&mut h))
            };
            if let Err(e) = result {
                h.issue = e;
            }
        }
    }
}
