//! The transport allowlist and the inbox check both use the authenticated peer,
//! never an ID supplied in an application message. Relays are transport only.
#![allow(
    unreachable_code,
    reason = "NetworkBehaviour derives conversions for the infallible allowlist and connection limits events"
)]
mod bootstrap;
mod gate;
mod hosting;
mod listeners;
#[cfg(desktop)]
mod probe;
mod routes;
pub(super) use bootstrap::Session;
#[cfg(desktop)]
pub(super) use probe::Probe;
#[cfg(test)]
mod tests;
use super::*;
use futures::StreamExt;
pub use libp2p::PeerId;
use libp2p::{
    Multiaddr, StreamProtocol, Swarm, SwarmBuilder, autonat, connection_limits, dcutr, identify,
    mdns,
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
use listeners::Listen;
use routes::{Address, Discover, Routes, SelectPath};
use std::{collections::HashSet, time::Duration};
use tokio::time::{Instant, interval};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
enum Receipt {
    Saved,
    Declined,
    Retry,
}

#[derive(NetworkBehaviour)]
struct Protocols {
    allow: gate::Gate,
    bootstrap: bootstrap::Bootstrap,
    autonat: autonat::v2::client::Behaviour,
    #[cfg(desktop)]
    probe: Toggle<autonat::v2::server::Behaviour>,
    #[cfg(desktop)]
    server: Toggle<relay::Behaviour>,
    #[cfg(desktop)]
    mapping: Toggle<libp2p::upnp::tokio::Behaviour>,
    limits: connection_limits::Behaviour,
    link: rpc::json::Behaviour<Packet, Receipt>,
    local: Toggle<mdns::tokio::Behaviour>,
    relay: relay::client::Behaviour,
    identify: identify::Behaviour,
    hole: dcutr::Behaviour,
    ping: ping::Behaviour,
}

/// Parse an IPv4 or IPv6 TCP, QUIC or circuit endpoint and its authenticated destination.
pub fn endpoint(text: &str) -> Result<(Multiaddr, PeerId)> {
    if text.len() > 512 {
        return Err("设备地址过长".into());
    }
    let address = text
        .parse::<Multiaddr>()
        .map_err(|_| "请输入完整设备地址")?;
    let mut parts = address.iter();
    let valid_ip = match parts.next() {
        Some(Protocol::Ip4(ip)) => !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast(),
        // A link-local IPv6 address needs a zone identifier, which cannot be
        // transferred between devices with a pairing code.
        Some(Protocol::Ip6(ip)) => {
            !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_unicast_link_local()
                && ip.to_ipv4().is_none_or(|_| ip.is_loopback())
        }
        _ => false,
    };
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
    Err("请输入包含设备身份的 IPv4 或 IPv6 TCP、QUIC 地址".into())
}

// Desktop approvals can receive connections and use mDNS without learning
// a phone's private IP or dialing an address supplied by an untrusted caller.
pub(super) fn paired_endpoint(text: &str) -> Result<(Option<Multiaddr>, PeerId)> {
    if let Some(id) = text.strip_prefix("/p2p/") {
        return Ok((None, id.parse().map_err(|_| "设备身份无效")?));
    }
    endpoint(text).map(|(a, id)| (Some(a), id))
}

fn platform_name(platform: &str) -> Option<&'static str> {
    Some(match platform {
        "macos" => "Mac",
        "ios" => "iOS",
        "android" => "Android",
        "windows" => "Windows",
        "linux" => "Linux",
        _ => return None,
    })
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

/// Validate a QR code without granting access or contacting a host.
pub fn inspect(code: &str, local: PeerId) -> Result<Peer> {
    const INVALID: &str = "配对码无效，请扫描其他羲和设备的配对码。";
    if code.len() > 1024 {
        return Err(INVALID.into());
    }
    let invite: device::Invitation = serde_json::from_str(code).map_err(|_| INVALID)?;
    let desktop = matches!(invite.platform.as_str(), "macos" | "windows" | "linux");
    match invite.protocol.as_str() {
        device::Invitation::PROTOCOL if invite.token.is_empty() => {}
        device::Invitation::BOOTSTRAP
            if desktop
                && Uuid::parse_str(&invite.token).is_ok_and(|u| u.get_version_num() == 4) => {}
        _ => return Err(INVALID.into()),
    }
    if invite.address.is_empty() {
        return Err(INVALID.into());
    }
    let (address, id) = endpoint(&invite.address).map_err(|_| INVALID)?;
    if id == local || address.host().is_none_or(|ip| ip.is_loopback()) {
        return Err(INVALID.into());
    }
    let platform = platform_name(&invite.platform).ok_or(INVALID)?;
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

/// An opaque transport event. No application lock is needed while waiting.
pub struct Event(Option<SwarmEvent<ProtocolsEvent>>);

/// Work for the host after a transport event.
pub enum Update {
    /// No application work due.
    Progress,
    /// Run the application scheduler and optionally wake offline devices.
    Tick {
        /// Peer identities with a newly pending delivery.
        wake: Vec<String>,
    },
}

/// One active network driver per local device.
pub struct Network {
    tick: tokio::time::Interval,
    bind_deadline: Option<Instant>,
    notifications: Vec<String>,
    refresh: HashMap<PeerId, Instant>,
    swarm: Swarm<Protocols>,
    relays: HashSet<PeerId>,
    reservation: Option<(
        Multiaddr,
        Option<libp2p::core::transport::ListenerId>,
        Instant,
    )>,
    hosting: device::Hosting,
    observed: HashMap<PeerId, Multiaddr>,
    #[cfg(desktop)]
    reservations: hosting::Reservations,
    flight: HashMap<OutboundRequestId, (String, Phase, PeerId)>,
    routes: Routes,
    wakes: HashMap<PeerId, (String, Instant)>,
    busy: HashMap<PeerId, Instant>,
}

impl Network {
    /// Start listening with a persistent local identity inside a Tokio runtime.
    pub fn start(db: &Ledger) -> Result<Self> {
        let id = db.key.public().to_peer_id();
        let hosting = device::Hosting::load(db)?;
        #[cfg(desktop)]
        let reservations = hosting::Reservations::default();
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
                    bootstrap: bootstrap::protocol(),
                    autonat: Default::default(),
                    #[cfg(desktop)]
                    probe: Toggle::from(hosting.serve_relay.then(Default::default)),
                    #[cfg(desktop)]
                    server: Toggle::from(hosting.serve_relay.then(|| reservations.server(id))),
                    #[cfg(desktop)]
                    mapping: Toggle::from(hosting.auto_map.then(Default::default)),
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
            .with_swarm_config(|cfg| {
                cfg.with_smart_dial()
                    .with_idle_connection_timeout(Duration::from_secs(90))
            })
            .with_connection_timeout(Duration::from_secs(5))
            .build();
        let mut relays = HashSet::new();
        let mut reservation = None;
        let relay = db.get("relay")?;
        if !relay.is_empty() {
            let (addr, r) = endpoint(&relay)?;
            swarm.behaviour_mut().allow.allow_peer(r);
            relays.insert(r);
            reservation = Some((addr.with(Protocol::P2pCircuit), None, Instant::now()));
        }
        let bind_deadline = swarm.listen_devices(db, Instant::now() + Duration::from_secs(3))?;
        let mut tick = interval(Duration::from_millis(650));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Ok(Self {
            tick,
            bind_deadline,
            notifications: Vec::new(),
            refresh: HashMap::new(),
            swarm,
            relays,
            hosting,
            observed: HashMap::new(),
            reservation,
            #[cfg(desktop)]
            reservations,
            flight: HashMap::new(),
            routes: Routes::default(),
            wakes: HashMap::new(),
            busy: HashMap::new(),
        })
    }

    fn reconcile(&mut self, h: &mut Node) -> Result<()> {
        let now = Instant::now();
        h.pairing.expire(now);
        if let Some(deadline) = self.bind_deadline {
            self.bind_deadline = self.swarm.listen_devices(h.db()?, deadline)?;
            if self.bind_deadline.is_some() {
                return Ok(());
            }
        }
        #[cfg(desktop)]
        if h.probe.collect(&mut h.diagnostics)
            || (!h.diagnostics.checked && !h.diagnostics.candidates.is_empty())
        {
            self.sync_exit_ports(h);
        }
        if let Some((addr, listener, retry)) = &mut self.reservation
            && listener.is_none()
            && *retry <= now
        {
            *retry = now + Duration::from_secs(15);
            match self.swarm.listen_on(addr.clone()) {
                Ok(id) => *listener = Some(id),
                Err(e) => h.issue = e.to_string(),
            }
        }
        let peers = h.db()?.peers()?;
        let paired = peers
            .iter()
            .filter_map(|p| p.id.parse::<PeerId>().ok())
            .collect::<HashSet<_>>();
        #[cfg(desktop)]
        self.reservations.update(&paired);
        let mut wanted = self.relays.clone();
        wanted.extend(h.pairing.claimant());
        let mut targets = vec![];
        let joining = h.pairing.target();
        for peer in peers
            .iter()
            .filter(|p| !joining.is_some_and(|j| j.id == p.id))
            .chain(joining)
        {
            let (addr, id) = paired_endpoint(&peer.address)?;
            wanted.insert(id);
            let mut configured = addr.into_iter().collect::<Vec<_>>();
            for extra in &peer.alternatives {
                let (address, target) = endpoint(extra)?;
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
        let accepting = h.pairing.accepting() || self.hosting.serve_relay;
        let gate = &mut self.swarm.behaviour_mut().allow;
        gate.accepting = accepting;
        let previous = std::mem::replace(&mut gate.known, wanted.clone());
        for old in previous.difference(&wanted) {
            self.refresh.remove(old);
            self.observed.remove(old);
            self.wakes.remove(old);
            self.busy.remove(old);
            let _ = self.swarm.disconnect_peer_id(*old);
        }
        if !accepting {
            for id in self.swarm.connected_peers().copied().collect::<Vec<_>>() {
                if !wanted.contains(&id) {
                    let _ = self.swarm.disconnect_peer_id(id);
                }
            }
        }
        self.request_pairing(&mut h.pairing, now)?;
        let db = h.db()?;
        self.routes.maintain(now);
        let mut online = HashMap::new();
        for (configured, peer) in targets {
            // Replace a working path only once its successor has authenticated.
            for old in self.routes.superseded(peer) {
                self.swarm.close_connection(old);
            }
            if paired.contains(&peer)
                && let Some(kind) = self.routes.active(peer)
            {
                online.insert(peer.to_string(), kind);
                if !configured.is_empty() && self.refresh.get(&peer).is_none_or(|at| now >= *at) {
                    self.swarm
                        .behaviour_mut()
                        .bootstrap
                        .send_request(&peer, bootstrap::Query::Routes);
                    self.refresh.insert(peer, now + Duration::from_secs(60));
                }
            }
            if let Some(addresses) = self.routes.next(peer, &configured, now) {
                let opts = DialOpts::peer_id(peer)
                    .condition(PeerCondition::Always)
                    .addresses(addresses.clone())
                    .build();
                let id = opts.connection_id();
                self.routes.dialing(id, peer, addresses);
                if self.swarm.dial(opts).is_err() {
                    self.routes.failed(id, now);
                }
            }
        }
        let notify = db.get("notify")? == "1";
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
                self.notifications.push(target);
                self.wakes
                    .insert(peer, (id.clone(), now + Duration::from_secs(60)));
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
        let (Some(primary), _) = paired_endpoint(&paired.address)? else {
            return Ok(());
        };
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

    fn handle(&mut self, h: &mut Node, event: SwarmEvent<ProtocolsEvent>) -> Result<()> {
        match event {
            SwarmEvent::NewListenAddr { address, .. } => self.listener(h, address, true),
            SwarmEvent::ExpiredListenAddr { address, .. } => self.listener(h, address, false),
            SwarmEvent::ListenerClosed {
                listener_id,
                addresses,
                ..
            } => {
                for address in addresses {
                    self.listener(h, address, false);
                }
                if let Some((_, current, retry)) = &mut self.reservation
                    && *current == Some(listener_id)
                {
                    *current = None;
                    *retry = Instant::now() + Duration::from_secs(10);
                }
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Bootstrap(event)) => {
                self.handle_bootstrap(h, event)?
            }
            SwarmEvent::Behaviour(ProtocolsEvent::Autonat(event)) => {
                self.reachability(h, event.tested_addr, event.result.is_ok());
            }
            #[cfg(desktop)]
            SwarmEvent::Behaviour(ProtocolsEvent::Mapping(event)) => {
                use crate::address::Gateway;
                use libp2p::upnp::Event;
                match event {
                    Event::NewExternalAddr { external_addr, .. } => {
                        self.mapping(h, external_addr, true)
                    }
                    Event::ExpiredExternalAddr { external_addr, .. } => {
                        self.mapping(h, external_addr, false)
                    }
                    Event::GatewayNotFound => h.diagnostics.gateway = Gateway::Missing,
                    Event::NonRoutableGateway => h.diagnostics.gateway = Gateway::Private,
                }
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
                // Incoming relay connections have only /p2p/<caller> as
                // their return address. The circuit marker is on the listener.
                let route = match &endpoint {
                    libp2p::core::ConnectedPoint::Listener { local_addr, .. }
                        if endpoint.is_relayed() =>
                    {
                        local_addr
                    }
                    _ => endpoint.get_remote_address(),
                };
                self.routes.established(
                    connection_id,
                    peer_id,
                    route.clone(),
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
                if !self.swarm.behaviour().allow.known.contains(&peer_id) {
                    return Ok(());
                }
                // Observations are candidates only. AutoNAT validates them before
                // we advertise them to the scanner or a relay client.
                if info.observed_addr.host().is_some_and(hosting::public) {
                    self.probe_endpoint(&info.observed_addr);
                    self.observed.insert(peer_id, info.observed_addr);
                }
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

    /// Wait for transport I/O or a maintenance tick without holding a node lock.
    pub async fn next_event(&mut self) -> Event {
        Event(tokio::select! {e=self.swarm.select_next_some()=>Some(e),_=self.tick.tick()=>None})
    }

    /// Apply an event to the same node that owns this driver's identity.
    pub fn process(&mut self, node: &mut Node, event: Event) -> Result<Update> {
        if let Some(event) = event.0 {
            self.handle(node, event)?;
            Ok(Update::Progress)
        } else {
            self.reconcile(node)?;
            Ok(Update::Tick {
                wake: std::mem::take(&mut self.notifications),
            })
        }
    }
}
