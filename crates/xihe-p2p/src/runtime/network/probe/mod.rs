//! Desktop-only diagnostics. Never hold the node mutex while using the network.
mod stun;
use super::*;
use crate::address::{Diagnostics, Nat, public};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use tokio::{sync::oneshot, time::timeout};

#[derive(Default)]
struct Sample {
    ipv4: Option<Ipv4Addr>,
    ipv6: Option<Ipv6Addr>,
    nat: Nat,
}

impl Sample {
    async fn lookup(v6: bool) -> Option<IpAddr> {
        let url = if v6 {
            "https://api6.ipify.org"
        } else {
            "https://api.ipify.org"
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()
            .ok()?;
        let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > 64 {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        let ip: IpAddr = std::str::from_utf8(&body).ok()?.trim().parse().ok()?;
        (ip.is_ipv6() == v6 && public(ip)).then_some(ip)
    }

    async fn measure(has_v6: bool) -> Self {
        let (v4, v6) = tokio::join!(
            async {
                if let Ok(Some((ip, nat))) = timeout(Duration::from_secs(4), stun::observe()).await
                {
                    return (Some(ip), nat);
                }
                match Self::lookup(false).await {
                    Some(IpAddr::V4(ip)) => (Some(ip), Nat::Unknown),
                    _ => (None, Nat::Unknown),
                }
            },
            async {
                if has_v6 && let Some(IpAddr::V6(ip)) = Self::lookup(true).await {
                    return Some(ip);
                }
                None
            }
        );
        Self {
            ipv4: v4.0,
            ipv6: v6,
            nat: v4.1,
        }
    }
}

#[derive(Default)]
pub(in crate::runtime) struct Probe {
    pending: Option<oneshot::Receiver<Sample>>,
    next: Option<Instant>,
}

impl Probe {
    pub(super) fn invalidate(&mut self, result: &mut Diagnostics) {
        *self = Self::default();
        result.checked = false;
        result.checking = false;
        result.ipv4 = None;
        result.ipv6 = None;
        result.nat = Nat::Unknown;
    }

    fn start(&mut self, has_v6: bool, now: Instant) {
        let (mut tx, rx) = oneshot::channel();
        self.pending = Some(rx);
        self.next = Some(now + Duration::from_secs(600));
        tokio::spawn(async move {
            tokio::select! {
                _=tx.closed()=>{},
                sample=Sample::measure(has_v6)=>{let _=tx.send(sample);}
            }
        });
    }

    pub(super) fn collect(&mut self, result: &mut Diagnostics) -> bool {
        let Some(rx) = &mut self.pending else {
            return false;
        };
        let sample = match rx.try_recv() {
            Ok(sample) => sample,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => Sample::default(),
        };
        self.pending = None;
        result.checking = false;
        result.checked = true;
        result.ipv4 = sample.ipv4;
        result.ipv6 = sample.ipv6;
        result.nat = sample.nat;
        true
    }
}

impl Network {
    /// Try the real listener ports, never the transient port of the STUN socket.
    /// Until a dial-back succeeds, these suggestions stay out of the QR code.
    pub(super) fn sync_exit_ports(&mut self, h: &mut Node) {
        let mut next = Vec::new();
        for listener in self.swarm.listeners() {
            if listener.transport() == device::PathKind::Relay {
                continue;
            }
            let Some(ip) = listener.host().filter(|ip| !ip.is_loopback()) else {
                continue;
            };
            let Some(addr) = listener.replace(0, |_| match ip {
                IpAddr::V4(_) => h.diagnostics.ipv4.map(Protocol::Ip4),
                IpAddr::V6(_) => h.diagnostics.ipv6.map(Protocol::Ip6),
            }) else {
                continue;
            };
            if !next.contains(&addr) {
                next.push(addr);
            }
        }
        let id = *self.swarm.local_peer_id();
        let previous = std::mem::take(&mut h.diagnostics.candidates);
        for addr in next {
            let Ok(full) = addr.clone().with_p2p(id) else {
                continue;
            };
            let text = full.to_string();
            if endpoint(&text).is_err() {
                continue;
            }
            if !previous.contains(&text) && !h.addresses.contains(&text) {
                self.probe_endpoint(&addr);
            }
            h.diagnostics.candidates.push(text);
        }
        for text in previous {
            if h.diagnostics.candidates.contains(&text) || h.diagnostics.mapped.contains(&text) {
                continue;
            }
            let Ok((mut addr, _)) = endpoint(&text) else {
                continue;
            };
            addr.pop();
            if self.swarm.listeners().any(|a| a == &addr)
                || addr
                    .host()
                    .is_some_and(|ip| ip.to_string() == self.hosting.public_ip)
            {
                continue;
            }
            self.swarm.remove_external_address(&addr);
            self.publish(h, addr, false);
        }
    }
}

impl Node {
    /// Called only while the desktop device page is visible. Coalesce repeated
    /// refreshes and avoid public lookups on headless or mobile nodes.
    pub fn refresh_diagnostics(&mut self, force: bool) {
        let now = Instant::now();
        if self.probe.pending.is_some()
            || (!force && (!self.diagnostics.automatic || self.probe.next.is_some_and(|t| now < t)))
        {
            return;
        }
        let has_v6 = self
            .addresses
            .iter()
            .any(|a| a.starts_with("/ip6/") && !a.starts_with("/ip6/::1/"));
        self.probe.start(has_v6, now);
        self.diagnostics.checking = true;
    }

    /// Persist the user's preference. Turning discovery off cancels in-flight I/O.
    pub fn set_discovery(&mut self, automatic: bool) -> Result<()> {
        self.db()?
            .set("auto_probe", if automatic { "1" } else { "0" })?;
        self.diagnostics.automatic = automatic;
        self.probe.invalidate(&mut self.diagnostics);
        if automatic {
            self.refresh_diagnostics(true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "queries external STUN services and ipify"]
    async fn live_exit_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Node::open(dir.path()).unwrap();
        let mut net = Network::start(h.db().unwrap()).unwrap();
        net.swarm.behaviour_mut().local = Toggle::from(None);
        timeout(Duration::from_secs(18), async {
            while !h.diagnostics.checked {
                let event = net.next_event().await;
                if matches!(net.process(&mut h, event).unwrap(), Update::Tick { .. }) {
                    h.refresh_diagnostics(false);
                }
            }
        })
        .await
        .unwrap();
        let d = &h.diagnostics;
        let has = |proto| d.candidates.iter().any(|a| a.contains(proto));
        eprintln!(
            "IPv4 observed={} IPv6 observed={} mapping={:?} TCP={} QUIC={}",
            d.ipv4.is_some(),
            d.ipv6.is_some(),
            d.nat,
            has("/tcp/"),
            has("/quic-v1/")
        );
        assert!(d.ipv4.is_some() || d.ipv6.is_some());
        assert!(!d.candidates.is_empty());
        assert!(d.candidates.iter().all(|text| {
            let (addr, _) = endpoint(text).unwrap();
            let port = addr.iter().nth(1);
            addr.host().is_some_and(public)
                && net.swarm.listeners().any(|a| a.iter().nth(1) == port)
        }));
        assert!(h.verified.is_empty());
    }
}
