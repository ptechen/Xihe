//! One stable port number for TCP and QUIC on every available address family.
use super::*;
use libp2p::core::transport::ListenerId;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};

const PORT_KEY: &str = "listen_port";

pub(super) trait Listen {
    /// Return a retry deadline while the previous network is releasing its sockets.
    fn listen_devices(&mut self, db: &Ledger, deadline: Instant) -> Result<Option<Instant>>;
}

struct Bindings {
    families: Vec<IpAddr>,
}

impl Bindings {
    fn available() -> Self {
        let mut families = vec![IpAddr::V4(Ipv4Addr::UNSPECIFIED)];
        let v6 = (Ipv6Addr::UNSPECIFIED, 0);
        if TcpListener::bind(v6).is_ok() && UdpSocket::bind(v6).is_ok() {
            families.push(IpAddr::V6(v6.0));
        }
        Self { families }
    }

    fn bind(&self, swarm: &mut Swarm<Protocols>, port: u16) -> Result<()> {
        let mut opened: Vec<ListenerId> = Vec::new();
        for &ip in &self.families {
            let host = Multiaddr::from(ip);
            for addr in [
                host.clone()
                    .with(Protocol::Udp(port))
                    .with(Protocol::QuicV1),
                host.with(Protocol::Tcp(port)),
            ] {
                match swarm.listen_on(addr) {
                    Ok(id) => opened.push(id),
                    Err(error) => {
                        // Never fall back to different port numbers on a partial bind.
                        for id in opened {
                            swarm.remove_listener(id);
                        }
                        return Err(error.to_string());
                    }
                }
            }
        }
        Ok(())
    }
}

impl Listen for Swarm<Protocols> {
    fn listen_devices(&mut self, db: &Ledger, deadline: Instant) -> Result<Option<Instant>> {
        let bindings = Bindings::available();
        let saved = db.get(PORT_KEY)?;
        if let Ok(port) = saved.parse::<u16>()
            && port != 0
        {
            if bindings.bind(self, port).is_ok() {
                return Ok(None);
            }
            // Dropping the old Swarm does not synchronously stop Quinn's UDP
            // driver. Retry on maintenance ticks without blocking the host lock.
            if Instant::now() < deadline {
                return Ok(Some(deadline));
            }
        } else {
            // Older installations advertised TCP first. Preserve that address
            // when migrating, or try the previous QUIC port if it is busy.
            for key in ["tcp", "udp"] {
                if let Ok(port) = db.get(key)?.parse::<u16>()
                    && port != 0
                    && bindings.bind(self, port).is_ok()
                {
                    db.set(PORT_KEY, &port.to_string())?;
                    return Ok(None);
                }
            }
        }
        let mut retries = 8;
        loop {
            // Only the actual libp2p binds decide whether the OS-selected
            // ephemeral number is available for all sockets.
            let port = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
                .and_then(|s| s.local_addr())
                .map_err(|e| e.to_string())?
                .port();
            match bindings.bind(self, port) {
                Ok(()) => {
                    db.set(PORT_KEY, &port.to_string())?;
                    return Ok(None);
                }
                Err(e) if retries == 0 => return Err(e),
                Err(_) => retries -= 1,
            }
        }
    }
}
