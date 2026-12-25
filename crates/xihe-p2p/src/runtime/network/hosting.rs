//! Only desktops can advertise public endpoints, map router ports or host a relay.
use super::*;
pub(super) use crate::address::public;
use std::net::{IpAddr, Ipv4Addr};

impl device::Hosting {
    /// Check desktop support and manual forwarding settings.
    pub fn validate(&self) -> Result<()> {
        if !cfg!(desktop) {
            return Err("仅电脑端可以提供互联服务".into());
        }
        if !self.public_ip.is_empty()
            && !self
                .public_ip
                .parse::<Ipv4Addr>()
                .is_ok_and(|ip| public(ip.into()))
        {
            return Err("请填写公网 IPv4 地址，或留空".into());
        }
        Ok(())
    }

    pub(in crate::runtime) fn load(db: &Ledger) -> Result<Self> {
        let value = db.get("hosting")?;
        if !cfg!(desktop) || value.is_empty() {
            return Ok(Self::default());
        }
        let config: Self = serde_json::from_str(&value).map_err(|_| "互联配置无效")?;
        config.validate()?;
        Ok(config)
    }
}

#[cfg(desktop)]
#[derive(Default, Clone)]
pub(super) struct Reservations(std::sync::Arc<std::sync::RwLock<HashSet<PeerId>>>);

#[cfg(desktop)]
impl Reservations {
    pub fn update(&self, paired: &HashSet<PeerId>) {
        if let Ok(mut active) = self.0.write() {
            active.clone_from(paired);
        }
    }
    pub fn server(&self, id: PeerId) -> relay::Behaviour {
        let permitted = self.0.clone();
        let mut config = relay::Config {
            max_reservations: 16,
            max_reservations_per_peer: 1,
            max_circuits: 12,
            max_circuits_per_peer: 3,
            max_circuit_duration: Duration::from_secs(600),
            max_circuit_bytes: 8 * 1024 * 1024,
            ..Default::default()
        };
        // Callers can reach a reserved endpoint but only paired devices can
        // reserve one. Keep the library's per-IP and per-peer rate limits.
        config.reservation_rate_limiters.insert(
            0,
            Box::new(move |peer: PeerId, _: &Multiaddr, _| {
                permitted.read().is_ok_and(|ids| ids.contains(&peer))
            }),
        );
        relay::Behaviour::new(id, config)
    }
}

impl Network {
    pub(super) fn probe_endpoint(&mut self, addr: &Multiaddr) {
        use libp2p::swarm::behaviour::{FromSwarm, NewExternalAddrCandidate};
        // AutoNAT schedules untested candidates when a compatible peer connects.
        // The hidden validate_addr test hook would mark a callback as received.
        let client = &mut self.swarm.behaviour_mut().autonat;
        client.on_swarm_event(FromSwarm::NewExternalAddrCandidate(
            NewExternalAddrCandidate { addr },
        ));
    }

    pub(super) fn reachability(&mut self, h: &mut Node, addr: Multiaddr, ok: bool) {
        if addr.transport() == device::PathKind::Relay || !addr.host().is_some_and(public) {
            return;
        }
        let observed = self.observed.values().any(|a| a == &addr);
        let Ok(addr) = addr.with_p2p(*self.swarm.local_peer_id()) else {
            return;
        };
        let text = addr.to_string();
        if !h.addresses.contains(&text) && !h.diagnostics.candidates.contains(&text) && !observed {
            // The interface, mapping or observed public IP changed during the probe.
            let mut stale = addr;
            stale.pop();
            self.swarm.remove_external_address(&stale);
            return;
        }
        if ok {
            self.publish(h, addr, true);
        } else if !h.addresses.contains(&text) && !h.diagnostics.candidates.contains(&text) {
            return;
        }
        h.verified.retain(|s| s != &text);
        h.diagnostics.failed.retain(|s| s != &text);
        if ok {
            h.verified.push(text)
        } else {
            h.diagnostics.failed.push(text)
        }
    }

    #[cfg(desktop)]
    pub(super) fn mapping(&mut self, h: &mut Node, addr: Multiaddr, add: bool) {
        use crate::address::Gateway;
        let Ok(full) = addr.clone().with_p2p(*self.swarm.local_peer_id()) else {
            return;
        };
        let text = full.to_string();
        if !addr.host().is_some_and(public) || endpoint(&text).is_err() {
            h.diagnostics.gateway = Gateway::Private;
            return;
        }
        h.diagnostics.mapped.retain(|s| s != &text);
        if add {
            h.diagnostics.mapped.push(text);
            self.probe_endpoint(&addr);
        }
        h.diagnostics.gateway = if h.diagnostics.mapped.is_empty() {
            Gateway::Expired
        } else {
            Gateway::Mapped
        };
        if add || !self.swarm.listeners().any(|a| a == &addr) {
            self.publish(h, addr, add);
        }
    }

    pub(super) fn publish(&mut self, h: &mut Node, addr: Multiaddr, add: bool) {
        let Ok(full) = addr.with_p2p(*self.swarm.local_peer_id()) else {
            return;
        };
        let text = full.to_string();
        if endpoint(&text).is_err() {
            return;
        }
        if !add {
            h.addresses.retain(|s| s != &text);
            h.verified.retain(|s| s != &text);
            h.diagnostics.failed.retain(|s| s != &text);
        } else if !h.addresses.contains(&text) {
            h.addresses.push(text);
            h.addresses.sort_by_key(|s| {
                let (a, _) = endpoint(s).expect("validated listen address");
                let ip = a.host().unwrap_or(Ipv4Addr::LOCALHOST.into());
                (
                    ip.is_loopback(),
                    a.transport() == device::PathKind::Relay,
                    !public(ip),
                    ip.is_ipv6(),
                    s.contains("/tcp/"),
                )
            });
        }
    }

    pub(super) fn listener(&mut self, h: &mut Node, addr: Multiaddr, add: bool) {
        self.publish(h, addr.clone(), add);
        if addr.transport() == device::PathKind::Relay {
            return;
        }
        let v6 = matches!(addr.host(), Some(IpAddr::V6(_)));
        #[cfg(desktop)]
        if addr.host().is_some_and(|ip| !ip.is_loopback()) {
            h.probe.invalidate(&mut h.diagnostics);
            self.observed.clear();
            self.sync_exit_ports(h);
        }
        if !cfg!(desktop) || addr.host().is_none_or(|ip| ip.is_loopback()) {
            return;
        }
        let external = match self.hosting.public_ip.parse::<Ipv4Addr>() {
            Ok(ip) if !v6 => addr.replace(0, |_| Some(Protocol::Ip4(ip))),
            _ if addr.host().is_some_and(public) => Some(addr),
            _ => None,
        };
        if let Some(public) = external {
            if add {
                self.swarm.add_external_address(public.clone());
                self.probe_endpoint(&public);
                self.publish(h, public, true);
            } else if !self.swarm.listeners().any(|a| {
                a.host()
                    .is_some_and(|ip| !ip.is_loopback() && ip.is_ipv6() == v6)
                    && a.iter().nth(1) == public.iter().nth(1)
                    && (*a == public || (!v6 && !self.hosting.public_ip.is_empty()))
            }) {
                self.swarm.remove_external_address(&public);
                self.publish(h, public, false);
            }
        }
    }
}
