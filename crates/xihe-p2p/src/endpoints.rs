//! Group transports for display without changing their wire addresses or dial policy.
use crate::{address::Scope, device::Devices};
use std::net::SocketAddr;

impl Scope {
    /// Only a successful callback authorizes a public transport for pairing.
    /// Mappings, the other transport and outbound IP observations do not count.
    pub fn allows_pairing(self, verified: bool) -> bool {
        match self {
            Self::Local | Self::Relay => true,
            Self::PublicV4 | Self::PublicV6 => verified,
            Self::Loopback => false,
        }
    }
}

/// A single transport at a local or observed endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listener {
    /// Full multiaddress, including the device identity.
    pub address: String,
    /// Whether this is QUIC over UDP, otherwise TCP.
    pub quic: bool,
    /// This specific address passed a dial-back.
    pub verified: bool,
    /// A dial-back failed for this address.
    pub failed: bool,
    /// A gateway mapping exists for this protocol.
    pub mapped: bool,
    /// The address was published and is eligible for pairing.
    pub available: bool,
}

/// A socket shared by transports with the same destination and relay chain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoint {
    /// Normalized IP and port number, including IPv6 support.
    pub socket: SocketAddr,
    /// Classifies the path independently of the transport.
    pub scope: Scope,
    /// Per-protocol state, QUIC first.
    pub listeners: Vec<Listener>,
    destination: String,
}

impl Endpoint {
    /// Stable selection key across transport upgrades and reachability changes.
    pub fn key(&self) -> String {
        format!("{}/p2p/{}", self.socket, self.destination)
    }

    /// The preferred address for copying or starting a pairing request.
    pub fn primary(&self) -> Option<&str> {
        self.listeners
            .iter()
            .find(|l| l.available)
            .map(|l| l.address.as_str())
    }

    fn parse(text: &str) -> Option<(SocketAddr, &str, bool)> {
        let (transport, destination) = text.split_once("/p2p/")?;
        let mut parts = transport.split('/').skip(2);
        let host = parts.next()?.parse().ok()?;
        let protocol = parts.next()?;
        let port = parts.next()?.parse().ok()?;
        let quic = match (protocol, parts.next()) {
            ("udp", Some("quic-v1")) => true,
            ("tcp", None) => false,
            _ => return None,
        };
        Some((SocketAddr::new(host, port), destination, quic))
    }
}

impl Devices {
    /// Build one entry per endpoint. Never mix a direct route with a circuit
    /// on the same socket, or let a duplicate observation replace a listener.
    pub fn endpoints(&self) -> Vec<Endpoint> {
        let mut grouped = std::collections::BTreeMap::new();
        let candidates = self
            .diagnostics
            .candidates
            .iter()
            .filter(|_| self.diagnostics.checked);
        for address in self.addresses.iter().chain(candidates) {
            let Some((socket, destination, quic)) = Endpoint::parse(address) else {
                continue;
            };
            let scope = Scope::of(address);
            let row = grouped
                .entry((socket, destination))
                .or_insert_with(|| Endpoint {
                    socket,
                    scope,
                    destination: destination.to_owned(),
                    listeners: Vec::new(),
                });
            if row.listeners.iter().any(|l| l.quic == quic) {
                continue;
            }
            let verified = self.verified.contains(address);
            row.listeners.push(Listener {
                address: address.clone(),
                quic,
                verified,
                failed: self.diagnostics.failed.contains(address),
                mapped: self.diagnostics.mapped.contains(address),
                available: self.addresses.contains(address) && scope.allows_pairing(verified),
            });
            row.listeners.sort_by_key(|l| !l.quic);
        }
        let mut rows = grouped.into_values().collect::<Vec<_>>();
        rows.sort_by_key(|row| match row.scope {
            Scope::Local => 0,
            Scope::PublicV4 => 1,
            Scope::PublicV6 => 2,
            Scope::Relay => 3,
            Scope::Loopback => 4,
        });
        rows
    }
}
