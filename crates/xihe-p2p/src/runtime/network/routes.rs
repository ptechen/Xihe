//! Choose one authenticated path per peer. mDNS records are temporary hints.
//! The configured addresses survive changes to the active interface.
use super::*;
use device::PathKind;
use libp2p::swarm::ConnectionId;
use std::net::IpAddr;

const RETRY: Duration = Duration::from_secs(8);
const UPGRADE: Duration = Duration::from_secs(30);

pub(super) trait Address {
    fn host(&self) -> Option<IpAddr>;
    fn port(&self) -> Option<u16>;
    fn transport(&self) -> PathKind;
}

impl Address for Multiaddr {
    fn host(&self) -> Option<IpAddr> {
        match self.iter().next() {
            Some(Protocol::Ip4(ip)) => Some(ip.into()),
            Some(Protocol::Ip6(ip)) => Some(ip.into()),
            _ => None,
        }
    }

    fn port(&self) -> Option<u16> {
        match self.iter().nth(1) {
            Some(Protocol::Tcp(port) | Protocol::Udp(port)) => Some(port),
            _ => None,
        }
    }

    fn transport(&self) -> PathKind {
        if self.iter().any(|p| p == Protocol::P2pCircuit) {
            PathKind::Relay
        } else if self.iter().any(|p| p == Protocol::QuicV1) {
            PathKind::Quic
        } else {
            PathKind::Tcp
        }
    }
}

struct Connection {
    peer: PeerId,
    address: Multiaddr,
    incoming: bool,
    was_lan: bool,
}

#[derive(Default)]
pub(super) struct Routes {
    // May be discovered before pairing. Only configured peers are ever dialled.
    local: HashMap<PeerId, HashSet<Multiaddr>>,
    live: HashMap<ConnectionId, Connection>,
    pending: HashMap<ConnectionId, (PeerId, Vec<Multiaddr>)>,
    cooldown: HashMap<Multiaddr, Instant>,
}

pub(super) trait Discover {
    fn discovered(&mut self, peer: PeerId, address: Multiaddr);
    fn expired(&mut self, peer: PeerId, address: Multiaddr);
}

impl Discover for Routes {
    fn discovered(&mut self, peer: PeerId, address: Multiaddr) {
        // libp2p-mdns may already include /p2p/<peer>. Never append a second ID.
        let Ok(address) = address.with_p2p(peer) else {
            return;
        };
        if address.transport() == PathKind::Relay
            || address.host().is_none_or(|ip| ip.is_loopback())
            || endpoint(&address.to_string()).is_err()
            || (self.local.len() >= 256 && !self.local.contains_key(&peer))
        {
            return;
        }
        let entries = self.local.entry(peer).or_default();
        if entries.len() < 12 && entries.insert(address.clone()) {
            self.cooldown.remove(&address);
            for conn in self.live.values_mut().filter(|c| c.peer == peer) {
                if conn.matches(&address) {
                    conn.was_lan = true
                }
            }
        }
    }
    fn expired(&mut self, peer: PeerId, address: Multiaddr) {
        if let Ok(address) = address.with_p2p(peer)
            && let Some(entries) = self.local.get_mut(&peer)
        {
            entries.remove(&address);
            if entries.is_empty() {
                self.local.remove(&peer);
            }
        }
    }
}

impl Connection {
    fn matches(&self, target: &Multiaddr) -> bool {
        // An inbound connection's source port is typically ephemeral.
        self.address == *target
            || (self.incoming
                && self.address.host() == target.host()
                && self.address.transport() == target.transport())
    }
}

pub(super) trait SelectPath {
    fn next(&self, peer: PeerId, configured: &[Multiaddr], now: Instant) -> Option<Vec<Multiaddr>>;
    fn active(&self, peer: PeerId) -> Option<PathKind>;
    fn superseded(&self, peer: PeerId) -> Vec<ConnectionId>;
}

impl Routes {
    fn rank(&self, conn: &Connection) -> (bool, PathKind) {
        let local = self
            .local
            .get(&conn.peer)
            .is_some_and(|s| s.iter().any(|a| conn.matches(a)));
        (conn.was_lan && !local, Self::kind(&conn.address, local))
    }
    fn kind(address: &Multiaddr, local: bool) -> PathKind {
        match (local, address.transport()) {
            (true, PathKind::Quic) => PathKind::LanQuic,
            (true, PathKind::Tcp) => PathKind::LanTcp,
            (_, path) => path,
        }
    }
    fn best(&self, peer: PeerId) -> Option<(bool, PathKind)> {
        self.live
            .values()
            .filter(|c| c.peer == peer)
            .map(|c| self.rank(c))
            .min()
    }
    pub fn dialing(&mut self, id: ConnectionId, peer: PeerId, addresses: Vec<Multiaddr>) {
        self.pending.insert(id, (peer, addresses));
    }
    pub fn established(&mut self, id: ConnectionId, peer: PeerId, addr: Multiaddr, incoming: bool) {
        // Smart Dial may have won on TCP even if QUIC was the first candidate.
        let address = addr.clone().with_p2p(peer).unwrap_or(addr);
        if let Some((_, candidates)) = self.pending.remove(&id) {
            for candidate in candidates {
                if candidate.transport() < address.transport() {
                    self.cooldown.insert(candidate, Instant::now() + UPGRADE);
                }
            }
        }
        self.cooldown.remove(&address);
        let mut conn = Connection {
            peer,
            address,
            incoming,
            was_lan: false,
        };
        conn.was_lan = matches!(self.rank(&conn).1, PathKind::LanQuic | PathKind::LanTcp);
        self.live.insert(id, conn);
    }
    pub fn failed(&mut self, id: ConnectionId, now: Instant) {
        if let Some((peer, addresses)) = self.pending.remove(&id) {
            let delay = if self.active(peer).is_some() {
                UPGRADE
            } else {
                RETRY
            };
            self.cooldown
                .extend(addresses.into_iter().map(|addr| (addr, now + delay)));
        }
    }
    pub fn closed(&mut self, id: ConnectionId, now: Instant, unhealthy: bool) {
        if let Some(conn) = self.live.remove(&id)
            && unhealthy
        {
            if conn.incoming {
                if let Some(local) = self.local.get(&conn.peer) {
                    for addr in local.iter().filter(|a| conn.matches(a)) {
                        self.cooldown.insert(addr.clone(), now + RETRY);
                    }
                }
            } else {
                self.cooldown.insert(conn.address, now + RETRY);
            }
        }
    }
    pub fn maintain(&mut self, now: Instant) {
        // Remember failed candidates after their cooldown so several slow or
        // unreachable LAN addresses cannot starve the remaining remote paths.
        self.cooldown
            .retain(|_, until| *until + Duration::from_secs(120) > now);
    }
}

impl SelectPath for Routes {
    fn next(&self, peer: PeerId, configured: &[Multiaddr], now: Instant) -> Option<Vec<Multiaddr>> {
        if self.pending.values().any(|(target, _)| *target == peer) {
            return None;
        }
        let best = self.best(peer);
        let local = self.local.get(&peer);
        let mut eligible = local
            .into_iter()
            .flatten()
            .chain(configured)
            .filter_map(|addr| {
                let path = Self::kind(addr, local.is_some_and(|s| s.contains(addr)));
                if self.cooldown.get(addr).is_some_and(|until| *until > now)
                    || best.is_some_and(|rank| rank <= (false, path))
                    || self
                        .live
                        .values()
                        .any(|c| c.peer == peer && c.matches(addr))
                {
                    return None;
                }
                let retry = self.cooldown.get(addr).copied();
                let local_only = addr.host().is_some_and(|ip| !hosting::public(ip));
                Some(((retry, path, local_only), addr))
            })
            .collect::<Vec<_>>();
        eligible.sort_by_key(|(order, _)| *order);
        let &((_, kind, _), first) = eligible.first()?;
        let mut addresses = vec![first.clone()];
        // Keep LAN, direct and relay selection separate. Let libp2p race the
        // advertised transports for one host, including legacy split ports.
        if let Some(tcp) = match kind {
            PathKind::LanQuic => Some(PathKind::LanTcp),
            PathKind::Quic => Some(PathKind::Tcp),
            _ => None,
        } && let Some((_, fallback)) = eligible
            .iter()
            .filter(|((_, path, _), addr)| *path == tcp && addr.host() == first.host())
            .min_by_key(|(_, addr)| addr.port() != first.port())
        {
            addresses.push((*fallback).clone());
        }
        Some(addresses)
    }

    fn active(&self, peer: PeerId) -> Option<PathKind> {
        self.best(peer).map(|(_, kind)| kind)
    }

    fn superseded(&self, peer: PeerId) -> Vec<ConnectionId> {
        let Some(best) = self.best(peer) else {
            return vec![];
        };
        self.live
            .iter()
            .filter(|(_, conn)| conn.peer == peer && self.rank(conn) > best)
            .map(|(id, _)| *id)
            .collect()
    }
}
