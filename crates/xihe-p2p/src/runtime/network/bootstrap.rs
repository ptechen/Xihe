//! Private bootstrap protocol. The QR pins the desktop key and supplies the
//! initial routes. The desktop binds the first valid request to its Noise/QUIC
//! identity. Retrying the same request can recover a lost decision.
use super::*;
use device::{Invitation, PairStatus as Status, Pairing};

const TTL: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_secs(2);

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Join {
    token: String,
    platform: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Query {
    Pair(Join),
    Routes,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub(super) enum Decision {
    Pending,
    Approved,
    Rejected,
    Routes(Vec<String>),
}

pub(super) type Bootstrap = rpc::json::Behaviour<Query, Decision>;

pub(super) fn protocol() -> Bootstrap {
    let support = if cfg!(desktop) {
        ProtocolSupport::Full
    } else {
        ProtocolSupport::Outbound
    };
    Bootstrap::with_codec(
        rpc::json::codec::Codec::default()
            .set_request_size_maximum(256)
            .set_response_size_maximum(2048),
        [(StreamProtocol::new("/xihe/bootstrap/1"), support)],
        rpc::Config::default()
            .with_max_concurrent_streams(8)
            .with_request_timeout(Duration::from_secs(5)),
    )
}

#[derive(Default)]
pub(in crate::runtime) struct Session {
    pub view: Pairing,
    token: String,
    until: Option<Instant>,
    target: Option<Peer>,
    next: Option<Instant>,
    request: Option<OutboundRequestId>,
}

impl Session {
    pub fn expire(&mut self, now: Instant) {
        if self.until.is_some_and(|end| end <= now) {
            let status = match self.view.status {
                Status::Approved | Status::Rejected => self.view.status,
                _ => Status::Expired,
            };
            *self = Self::default();
            self.view.status = status;
        }
    }

    pub fn accepting(&self) -> bool {
        cfg!(desktop) && self.view.status == Status::Showing
    }

    pub fn claimant(&self) -> Option<PeerId> {
        if matches!(self.view.status, Status::Confirm | Status::Rejected) && self.until.is_some() {
            self.view.remote.parse().ok()
        } else {
            None
        }
    }

    pub fn invite(&mut self, address: String, addresses: &[String]) -> Result<()> {
        if !cfg!(desktop) || !addresses.contains(&address) {
            return Err("请在电脑上选择本机连接地址".into());
        }
        let (primary, id) = endpoint(&address)?;
        if primary.host().is_none_or(|ip| ip.is_loopback()) {
            return Err("回环地址仅供本机使用".into());
        }
        let token = Uuid::new_v4().to_string();
        let mut invitation = Invitation {
            protocol: Invitation::BOOTSTRAP.into(),
            address: address.clone(),
            platform: std::env::consts::OS.into(),
            token: token.clone(),
            alternatives: Vec::new(),
        };
        // Do not disclose addresses of unrelated private interfaces.
        let mut candidates = addresses
            .iter()
            .filter_map(|a| {
                let (addr, peer) = endpoint(a).ok()?;
                let host = addr.host()?;
                if *a == address || peer != id || host.is_loopback() {
                    return None;
                }
                let relay = addr.transport() == device::PathKind::Relay;
                if !relay && primary.host() != Some(host) && !hosting::public(host) {
                    return None;
                }
                // Reserve space for the other transport even if several public
                // interfaces or a relay would otherwise fill the QR payload.
                let companion = !relay
                    && primary.transport() != device::PathKind::Relay
                    && primary.host() == Some(host)
                    && primary.port() == addr.port()
                    && primary.transport() != addr.transport();
                Some((
                    !companion,
                    !relay,
                    !hosting::public(host),
                    addr.transport(),
                    a,
                ))
            })
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        for (.., candidate) in candidates.into_iter().take(MAX_ALTERNATIVES) {
            invitation.alternatives.push(candidate.clone());
            if serde_json::to_vec(&invitation)
                .map_err(|e| e.to_string())?
                .len()
                > 1024
            {
                invitation.alternatives.pop();
            }
        }
        let code = serde_json::to_string(&invitation).map_err(|e| e.to_string())?;
        *self = Self {
            token,
            until: Some(Instant::now() + TTL),
            view: Pairing {
                code,
                status: Status::Showing,
                ..Default::default()
            },
            ..Default::default()
        };
        Ok(())
    }

    pub fn join(&mut self, code: &str, local: PeerId) -> Result<()> {
        let peer = inspect(code, local)?;
        let invite: Invitation = serde_json::from_str(code).map_err(|_| "配对码无效")?;
        if invite.protocol != Invitation::BOOTSTRAP {
            return Err("请扫描电脑上新生成的配对码".into());
        }
        let now = Instant::now();
        *self = Self {
            token: invite.token,
            view: Pairing {
                status: Status::Connecting,
                remote: peer.id.clone(),
                name: peer.name.clone(),
                ..Default::default()
            },
            until: Some(now + TTL),
            target: Some(peer),
            ..Default::default()
        };
        Ok(())
    }

    pub fn target(&self) -> Option<&Peer> {
        self.target.as_ref()
    }

    fn receive(&mut self, peer: PeerId, join: Join) -> Decision {
        self.expire(Instant::now());
        if !cfg!(desktop)
            || self.token.is_empty()
            || join.token != self.token
            || self.target.is_some()
        {
            return Decision::Rejected;
        }
        if self.view.status == Status::Showing {
            let Some(name) = platform_name(&join.platform) else {
                return Decision::Rejected;
            };
            let id = peer.to_string();
            self.view = Pairing {
                status: Status::Confirm,
                name: format!("{} · {}", name, &id[id.len().saturating_sub(6)..]),
                remote: id,
                ..Default::default()
            };
        }
        if self.view.remote != peer.to_string() {
            return Decision::Rejected;
        }
        match self.view.status {
            Status::Approved => Decision::Approved,
            Status::Confirm => Decision::Pending,
            _ => Decision::Rejected,
        }
    }

    pub fn answer(&mut self, db: &Ledger, peer: String, accept: bool) -> Result<()> {
        self.expire(Instant::now());
        if !cfg!(desktop) || self.view.status != Status::Confirm || self.view.remote != peer {
            return Err("配对请求已失效".into());
        }
        if accept {
            // The scanner dials us. Do not accept an arbitrary dial-back address
            // from it. Its authenticated identity is enough for inbound and mDNS.
            if !db.peers()?.iter().any(|p| p.id == peer) {
                db.pair(&Peer {
                    address: format!("/p2p/{peer}"),
                    id: peer,
                    name: self.view.name.clone(),
                    ..Default::default()
                })?;
            }
            self.view.status = Status::Approved;
        } else {
            // Keep only this authenticated transport alive briefly so its next
            // poll receives the refusal instead of timing out.
            self.until = Some(Instant::now() + Duration::from_secs(10));
            self.view.status = Status::Rejected;
        }
        Ok(())
    }

    fn received(
        &mut self,
        db: &Ledger,
        id: OutboundRequestId,
        peer: PeerId,
        reply: Decision,
    ) -> Result<()> {
        if self.request != Some(id) || self.view.remote != peer.to_string() {
            return Ok(());
        }
        self.request = None;
        match reply {
            Decision::Routes(_) => return Err("配对响应无效".into()),
            Decision::Pending => self.view.status = Status::Waiting,
            Decision::Rejected => {
                *self = Self::default();
                self.view.status = Status::Rejected;
            }
            Decision::Approved => {
                if let Some(mut paired) = self.target.clone() {
                    if let Some(old) = db.peers()?.into_iter().find(|p| p.id == paired.id) {
                        paired.tasks = old.tasks;
                        paired.name = old.name;
                    }
                    db.pair(&paired)?;
                    *self = Self::default();
                    self.view.status = Status::Approved;
                }
            }
        }
        Ok(())
    }
}

// Bootstrap replies contain only the answering peer's public entry points.
// Never import a private host, another destination or a task permission.
fn public_route(text: &str, peer: PeerId) -> bool {
    endpoint(text).is_ok_and(|(addr, id)| id == peer && addr.host().is_some_and(hosting::public))
}

fn learn_public_routes(db: &Ledger, peer: PeerId, routes: Vec<String>) -> Result<()> {
    let Some(mut known) = db.peers()?.into_iter().find(|p| p.id == peer.to_string()) else {
        return Ok(());
    };
    if known.address.starts_with("/p2p/") {
        return Ok(());
    }
    let before = known.alternatives.len();
    for addr in routes.into_iter().take(MAX_ALTERNATIVES) {
        if known.alternatives.len() >= MAX_ALTERNATIVES {
            break;
        }
        if public_route(&addr, peer) && addr != known.address && !known.alternatives.contains(&addr)
        {
            known.alternatives.push(addr);
        }
    }
    if known.alternatives.len() != before {
        db.pair(&known)?;
    }
    Ok(())
}

impl Network {
    pub(super) fn request_pairing(&mut self, session: &mut Session, now: Instant) -> Result<()> {
        let Some(peer) = session.target() else {
            return Ok(());
        };
        let id = peer.id.parse::<PeerId>().map_err(|_| "设备身份无效")?;
        if session.request.is_none()
            && session.next.is_none_or(|at| now >= at)
            && self.swarm.is_connected(&id)
        {
            let request = Join {
                platform: std::env::consts::OS.into(),
                token: session.token.clone(),
            };
            session.request = Some(
                self.swarm
                    .behaviour_mut()
                    .bootstrap
                    .send_request(&id, Query::Pair(request)),
            );
            session.next = Some(now + POLL);
        }
        Ok(())
    }

    pub(super) fn handle_bootstrap(
        &mut self,
        hub: &mut Node,
        event: rpc::Event<Query, Decision>,
    ) -> Result<()> {
        hub.pairing.expire(Instant::now());
        match event {
            rpc::Event::Message {
                peer,
                message:
                    Message::Request {
                        request, channel, ..
                    },
                ..
            } => {
                let response = match request {
                    Query::Pair(join) => hub.pairing.receive(peer, join),
                    Query::Routes
                        if cfg!(desktop)
                            && hub.db()?.peers()?.iter().any(|p| p.id == peer.to_string()) =>
                    {
                        let local = *self.swarm.local_peer_id();
                        Decision::Routes(
                            hub.addresses
                                .iter()
                                .filter(|a| public_route(a, local))
                                .take(MAX_ALTERNATIVES)
                                .cloned()
                                .collect(),
                        )
                    }
                    Query::Routes => Decision::Rejected,
                };
                let _ = self
                    .swarm
                    .behaviour_mut()
                    .bootstrap
                    .send_response(channel, response);
            }
            rpc::Event::Message {
                peer,
                message:
                    Message::Response {
                        request_id,
                        response,
                    },
                ..
            } => {
                let db = hub.store.as_ref().ok_or("设备互联未开启")?;
                match response {
                    Decision::Routes(routes) if hub.pairing.request != Some(request_id) => {
                        learn_public_routes(db, peer, routes)?;
                    }
                    decision => hub.pairing.received(db, request_id, peer, decision)?,
                }
            }
            rpc::Event::OutboundFailure { request_id, .. }
                if hub.pairing.request == Some(request_id) =>
            {
                hub.pairing.request = None;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn discovery_only_adds_public_addresses_for_the_authenticated_peer() {
        let dir = tempfile::tempdir().unwrap();
        let db = Ledger::open(dir.path()).unwrap();
        let id = PeerId::random();
        let host = format!("/ip4/192.168.3.17/tcp/4567/p2p/{id}");
        db.pair(&Peer {
            address: host.clone(),
            id: id.to_string(),
            name: "pc".into(),
            ..Default::default()
        })
        .unwrap();
        let remote = format!("/ip4/8.8.8.8/udp/1234/quic-v1/p2p/{id}");
        learn_public_routes(
            &db,
            id,
            vec![
                host.replace("4567", "9876"),
                remote.replace(&id.to_string(), &PeerId::random().to_string()),
                remote.clone(),
                remote.clone(),
            ],
        )
        .unwrap();
        let saved = db.peers().unwrap().remove(0);
        assert_eq!(saved.address, host);
        assert_eq!(saved.alternatives, [remote]);
        assert!(!saved.tasks);
    }

    fn invitation() -> (Session, PeerId, Join) {
        let mut session = Session::default();
        let pc = PeerId::random();
        let address = format!("/ip4/192.168.0.5/tcp/1234/p2p/{pc}");
        let relay = format!(
            "/ip4/8.8.8.8/tcp/8545/p2p/{}/p2p-circuit/p2p/{pc}",
            PeerId::random()
        );
        let other = format!("/ip4/10.0.0.6/tcp/5555/p2p/{pc}");
        let quic = format!("/ip4/192.168.0.5/udp/1234/quic-v1/p2p/{pc}");
        session
            .invite(
                address.clone(),
                &[address, other, relay.clone(), quic.clone()],
            )
            .unwrap();
        let scanned = inspect(&session.view.code, PeerId::random()).unwrap();
        assert_eq!(scanned.alternatives, [quic, relay]);
        let join = Join {
            token: session.token.clone(),
            platform: "ios".into(),
        };
        (session, PeerId::random(), join)
    }

    #[test]
    fn single_use_bound_to_authenticated_caller_until_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let db = Ledger::open(dir.path()).unwrap();
        let (mut s, phone, join) = invitation();
        let retry = || Join {
            token: join.token.clone(),
            platform: "ios".into(),
        };
        assert_eq!(
            s.receive(
                phone,
                Join {
                    token: "wrong".into(),
                    platform: "ios".into()
                }
            ),
            Decision::Rejected
        );
        assert_eq!(s.receive(phone, retry()), Decision::Pending);
        assert!(s.view.code.is_empty());
        assert!(db.peers().unwrap().is_empty());
        assert!(s.answer(&db, PeerId::random().to_string(), true).is_err());
        s.answer(&db, phone.to_string(), true).unwrap();
        assert_eq!(s.receive(phone, retry()), Decision::Approved);
        assert_eq!(s.receive(PeerId::random(), retry()), Decision::Rejected);
        assert_eq!(db.peers().unwrap().len(), 1);
        assert!(!db.peers().unwrap()[0].tasks);
        s.expire(Instant::now() + TTL);
        assert_eq!(s.receive(phone, retry()), Decision::Rejected);
    }

    #[test]
    fn denial_and_expiry_never_grant_access() {
        let dir = tempfile::tempdir().unwrap();
        let db = Ledger::open(dir.path()).unwrap();
        let (mut s, phone, join) = invitation();
        let repeat = Join {
            token: join.token.clone(),
            platform: "ios".into(),
        };
        assert_eq!(s.receive(phone, join), Decision::Pending);
        s.answer(&db, phone.to_string(), false).unwrap();
        assert_eq!(s.receive(phone, repeat), Decision::Rejected);
        assert!(s.answer(&db, phone.to_string(), true).is_err());
        let (mut s, phone, join) = invitation();
        s.expire(Instant::now() + TTL);
        assert_eq!(s.receive(phone, join), Decision::Rejected);
        assert!(db.peers().unwrap().is_empty());
    }
}

#[cfg(test)]
impl Session {
    // Test on a host without a routable interface. Production QR codes never
    // accept loopback. Only replace the IP after exercising the QR validator.
    pub(super) fn use_loopback(&mut self) {
        let target = self.target.as_mut().unwrap();
        target.address = target
            .address
            .replace("/ip4/192.0.2.10/", "/ip4/127.0.0.1/");
        target.alternatives.clear();
    }
}
