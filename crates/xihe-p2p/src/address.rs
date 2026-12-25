//! Address scope and diagnostics shared with clients that do not link libp2p.
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Classification of a validated multiaddress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// A local network or private VPN address.
    Local,
    /// Candidate for IPv4 connectivity across networks.
    PublicV4,
    /// Globally scoped IPv6 unicast candidate.
    PublicV6,
    /// A reserved Circuit Relay v2 path.
    Relay,
    /// A listener usable only by this host.
    Loopback,
}

impl Scope {
    /// Split validated address strings for display only. The native driver
    /// validates transport, scope, port and destination before use.
    pub fn of(text: &str) -> Self {
        if text.contains("/p2p-circuit/") {
            return Self::Relay;
        }
        match text
            .split('/')
            .nth(2)
            .and_then(|s| s.parse::<IpAddr>().ok())
        {
            Some(ip) if ip.is_loopback() => Self::Loopback,
            Some(ip) if public(ip) && ip.is_ipv4() => Self::PublicV4,
            Some(ip) if public(ip) => Self::PublicV6,
            _ => Self::Local,
        }
    }
}

/// Whether an IP is a candidate for global unicast. This does not imply a
/// reachable listener. Reachability is tracked per full multiaddress.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19))
                || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !(a == 0x2001 && (b == 0xdb8 || b < 0x200))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

/// IPv4 mapping observations from one UDP socket, independent of inbound filtering.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Hash, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Nat {
    /// Insufficient evidence about UDP mapping.
    #[default]
    Unknown,
    /// Local address and port matched the observed endpoint.
    Direct,
    /// Only a single translated endpoint was observed.
    Translated,
    /// Two independent destinations saw the same translated endpoint.
    Stable,
    /// Different destinations observed different endpoints.
    Varies,
}

/// Gateway state as reported by the UPnP backend.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Hash, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Gateway {
    /// Disabled or the initial discovery has not completed.
    #[default]
    Unknown,
    /// No compatible gateway responded.
    Missing,
    /// The gateway reported a non-global external address.
    Private,
    /// A previous port mapping has expired.
    Expired,
    /// At least one mapping is active.
    Mapped,
}

/// Temporary observations, never written to the peer store or pairing code.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Hash, Eq, PartialEq)]
pub struct Diagnostics {
    /// Desktop automatic discovery preference.
    pub automatic: bool,
    /// A lookup is in progress.
    pub checking: bool,
    /// An attempt has finished, potentially without a result.
    pub checked: bool,
    /// Public IPv4 observed from outside the network.
    pub ipv4: Option<Ipv4Addr>,
    /// Public IPv6 observed from outside the network.
    pub ipv6: Option<Ipv6Addr>,
    /// UDP mapping behavior, when known.
    pub nat: Nat,
    /// Current IGD discovery result.
    pub gateway: Gateway,
    /// Concrete addresses reported by UPnP.
    pub mapped: Vec<String>,
    /// Exit IP combined with actual listener ports. These are not pairing routes
    /// unless independently published or confirmed by a dial-back.
    pub candidates: Vec<String>,
    /// Public endpoints where an AutoNAT callback failed.
    pub failed: Vec<String>,
}
