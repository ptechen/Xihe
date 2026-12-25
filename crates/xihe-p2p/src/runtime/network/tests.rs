use super::*;
use device::PathKind;
use libp2p::swarm::ConnectionId;
use serde_json::json;

fn address(ip: &str, transport: &str, peer: PeerId) -> Multiaddr {
    format!("/ip4/{ip}/{transport}/p2p/{peer}").parse().unwrap()
}

#[test]
fn prefer_lan_then_quic_then_tcp_and_recover_without_a_gap() {
    let now = Instant::now();
    let id = PeerId::random();
    let local = address("192.168.4.2", "tcp/1729", id);
    let quic = address("203.0.113.1", "udp/32000/quic-v1", id);
    let tcp = address("203.0.113.1", "tcp/8443", id);
    let configured = vec![tcp.clone(), quic.clone()];
    let mut paths = Routes::default();
    let c = ConnectionId::new_unchecked;
    paths.discovered(id, local.clone());
    assert_eq!(paths.next(id, &configured, now), Some(vec![local.clone()]));
    paths.established(c(1), id, local.clone(), false);
    assert_eq!(paths.active(id), Some(PathKind::LanTcp));
    assert_eq!(paths.next(id, &configured, now), None);

    paths.expired(id, local.clone());
    assert_eq!(
        paths.next(id, &configured, now),
        Some(vec![quic.clone(), tcp.clone()])
    );
    paths.dialing(c(2), id, vec![quic.clone(), tcp.clone()]);
    assert!(paths.superseded(id).is_empty());
    assert!(paths.next(id, &configured, now).is_none());
    paths.established(c(2), id, tcp, false);
    assert_eq!(paths.active(id), Some(PathKind::Tcp));
    assert_eq!(paths.superseded(id), [c(1)]);
    paths.closed(c(1), now, false);
    assert_eq!(paths.next(id, &configured, now), None);
    let later = now + Duration::from_secs(31);
    assert_eq!(paths.next(id, &configured, later), Some(vec![quic.clone()]));
    paths.established(c(4), id, quic, false);
    assert_eq!(paths.superseded(id), [c(2)]);
    paths.closed(c(2), later, false);
    paths.discovered(id, local.clone());
    assert_eq!(
        paths.next(id, &configured, later),
        Some(vec![local.clone()])
    );
    assert_eq!(paths.active(id), Some(PathKind::Quic));
    paths.established(c(5), id, local, false);
    assert_eq!(paths.superseded(id), [c(4)]);
    assert_eq!(paths.active(id), Some(PathKind::LanTcp));
}

#[test]
fn discovery_checks_identity_and_expires_addresses_individually() {
    let id = PeerId::random();
    let tcp = address("192.168.3.3", "tcp/1000", id);
    let quic = address("192.168.3.3", "udp/8000/quic-v1", id);
    let mut routes = Routes::default();
    let other = PeerId::random();
    routes.discovered(other, tcp.clone());
    let now = Instant::now();
    assert!(routes.next(other, &[], now).is_none());
    routes.discovered(id, tcp.clone());
    routes.discovered(id, quic.clone());
    assert_eq!(
        routes.next(id, &[], now),
        Some(vec![quic.clone(), tcp.clone()])
    );
    let cid = ConnectionId::new_unchecked(5);
    routes.established(cid, id, quic.clone(), false);
    assert_eq!(routes.active(id), Some(PathKind::LanQuic));
    routes.closed(cid, now, true);
    assert_eq!(routes.next(id, &[], now), Some(vec![tcp.clone()]));
    routes.expired(id, quic);
    assert_eq!(routes.next(id, &[], now), Some(vec![tcp]));
}

#[test]
fn paired_transports_survive_restart_without_accepting_other_hosts_or_peers() {
    let dir = tempfile::tempdir().unwrap();
    let id = PeerId::random();
    let tcp = address("192.168.1.9", "tcp/4001", id);
    let quic = address("192.168.1.9", "udp/5001/quic-v1", id);
    let other = address("10.0.0.11", "udp/2000/quic-v1", id);
    let mut invite = json!({"protocol":device::Invitation::PROTOCOL,"platform":"ios",
        "address":tcp.to_string(),"alternatives":[quic.to_string()]});
    let db = Ledger::open(dir.path()).unwrap();
    let me = db.key.public().to_peer_id();
    let mut peer = inspect(&invite.to_string(), me).unwrap();
    assert_eq!(peer.alternatives, [quic.to_string()]);
    invite["alternatives"] = json!([address("10.0.0.1", "tcp/8888", me).to_string()]);
    assert!(inspect(&invite.to_string(), me).is_err());
    peer.alternatives.clear();
    db.pair(&peer).unwrap();
    Network::learn_transports(&db, id, vec![other, quic.clone()]).unwrap();
    drop(db);
    let mut db = Ledger::open(dir.path()).unwrap();
    assert_eq!(db.peers().unwrap()[0].alternatives, [quic.to_string()]);
    db.revoke(&id.to_string()).unwrap();
    db.pair(&peer).unwrap();
    assert!(db.peers().unwrap()[0].alternatives.is_empty());
}

// Two real Swarms, with mDNS disabled only here so the host's network interfaces
// cannot provide a shortcut around the unreachable UDP endpoint.
fn isolated(path: &std::path::Path) -> (Network, Node) {
    let db = Ledger::open(path).unwrap();
    let mut net = Network::start(&db).unwrap();
    net.swarm.behaviour_mut().local = Toggle::from(None);
    let hub = Node {
        store: Some(db),
        ..Default::default()
    };
    (net, hub)
}

#[tokio::test]
async fn smart_dial_uses_same_port_tcp_while_udp_is_silent_then_upgrades_to_quic() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (mut client, mut h) = isolated(a.path());
    let (mut server, mut target) = isolated(b.path());
    let id = *server.swarm.local_peer_id();
    server
        .swarm
        .behaviour_mut()
        .allow
        .allow_peer(*client.swarm.local_peer_id());
    let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // A real TCP listener and a silent UDP socket emulate a UDP-blocking firewall.
    let port = silent.local_addr().unwrap().port();
    let dead = address("127.0.0.1", &format!("udp/{port}/quic-v1"), id);
    let fallback = address("127.0.0.1", &format!("tcp/{port}"), id);
    server
        .swarm
        .listen_on(format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15),async {
        let mut tick=interval(Duration::from_millis(60));
        let mut started=Option::<Instant>::None;
        let mut recovered=false;
        loop {
            tokio::select!{
                e=client.swarm.select_next_some()=>client.handle(&mut h,e).unwrap(),
                e=server.swarm.select_next_some()=>server.handle(&mut target,e).unwrap(),
                _=tick.tick()=>{
                    if !target.addresses.contains(&fallback.to_string()){continue;}
                    let Some(quic)=target.addresses.iter().find(|a|a.starts_with("/ip4/127.0.0.1/udp/")) else{continue};
                    if started.is_none() {
                        h.db().unwrap().pair(&Peer{id:id.to_string(),name:"remote".into(),
                            address:fallback.to_string(),alternatives:vec![dead.to_string()],..Peer::default()}).unwrap();
                        started=Some(Instant::now());
                    }
                    client.reconcile(&mut h).unwrap();
                    match client.routes.active(id) {
                        Some(PathKind::Tcp) if !recovered=>{
                            // The configured QUIC timeout is 3s. TCP must overlap that attempt.
                            assert!(started.unwrap().elapsed() < Duration::from_secs(3));
                            let mut bytes=[0;2048];
                            assert!(silent.try_recv(&mut bytes).unwrap()>0);
                            let mut peer=h.db().unwrap().peers().unwrap().remove(0);
                            peer.alternatives=vec![quic.clone()];
                            h.db().unwrap().pair(&peer).unwrap();
                            recovered=true;
                        }
                        Some(PathKind::Quic) if client.routes.superseded(id).is_empty()=>{
                            assert!(recovered);
                            assert_eq!(h.online[&id.to_string()],PathKind::Quic);
                            break
                        }
                        _=>{}
                    }
                }
            }
        }
    }).await.expect("transport handoff");
}

#[test]
fn slow_failed_lan_attempts_do_not_starve_remote_paths() {
    let peer = PeerId::random();
    let mut paths = Routes::default();
    let now = Instant::now();
    let quic = address("192.168.1.9", "udp/1000/quic-v1", peer);
    let tcp = address("192.168.1.9", "tcp/2000", peer);
    paths.discovered(peer, quic.clone());
    paths.discovered(peer, tcp.clone());
    let remote = address("203.0.113.5", "udp/3000/quic-v1", peer);
    let saved = [tcp.clone(), quic.clone(), remote.clone()];
    let selected = paths.next(peer, &saved, now).unwrap();
    assert_eq!(selected, [quic, tcp]);
    let id = ConnectionId::new_unchecked(6);
    paths.dialing(id, peer, selected);
    paths.failed(id, now);
    for delay in [0, 20] {
        assert_eq!(
            paths.next(peer, &saved, now + Duration::from_secs(delay)),
            Some(vec![remote.clone()])
        );
    }
}

#[cfg(desktop)]
#[tokio::test]
async fn desktop_relay_and_scanner_bootstrap_without_reverse_address() {
    use device::PairStatus;
    let dirs = [(); 3].map(|_| tempfile::tempdir().unwrap());
    let (mut pc, mut desktop) = isolated(dirs[0].path());
    let (mut scanner, mut phone) = isolated(dirs[1].path());
    let pc_id = *pc.swarm.local_peer_id();
    let phone_id = *scanner.swarm.local_peer_id();
    let db = Ledger::open(dirs[2].path()).unwrap();
    db.set(
        "hosting",
        r#"{"public_ip":"","auto_map":false,"serve_relay":true}"#,
    )
    .unwrap();
    db.pair(&Peer {
        id: pc_id.to_string(),
        name: "desktop".into(),
        address: format!("/p2p/{pc_id}"),
        ..Default::default()
    })
    .unwrap();
    let mut relay = Network::start(&db).unwrap();
    relay.swarm.behaviour_mut().local = Toggle::from(None);
    let mut host = Node {
        store: Some(db),
        ..Default::default()
    };
    let relay_id = *relay.swarm.local_peer_id();
    let mut invited = false;
    let mut confirmed = false;
    let mut tested_circuit = false;
    let mut received_circuit = false;
    tokio::time::timeout(Duration::from_secs(28),async {
        let mut tick = interval(Duration::from_millis(70));
        loop {
            tokio::select! {
                e=relay.swarm.select_next_some()=>{
                    // DCUtR may already have replaced the circuit by the next tick.
                    if let SwarmEvent::Behaviour(ProtocolsEvent::Server(relay::Event::CircuitReqAccepted {
                        src_peer_id,dst_peer_id,
                    })) = &e {
                        assert_eq!((*src_peer_id,*dst_peer_id),(phone_id,pc_id));
                        tested_circuit=true;
                    }
                    relay.handle(&mut host,e).unwrap()
                },
                e=pc.swarm.select_next_some()=>{
                    let incoming = matches!(&e, SwarmEvent::ConnectionEstablished {peer_id,endpoint,..}
                        if *peer_id==phone_id && endpoint.is_relayed());
                    pc.handle(&mut desktop,e).unwrap();
                    if incoming {
                        assert_eq!(pc.routes.active(phone_id),Some(PathKind::Relay));
                        received_circuit=true;
                    }
                },
                e=scanner.swarm.select_next_some()=>scanner.handle(&mut phone,e).unwrap(),
                _=tick.tick()=>{
                    relay.reconcile(&mut host).unwrap();
                    if pc.reservation.is_none() {
                        let Some(address)=host.addresses.iter().find(|a|a.starts_with("/ip4/127.0.0.1/tcp/")) else {continue};
                        let (addr,_) = endpoint(address).unwrap();
                        relay.swarm.add_external_address(addr.clone());
                        pc.relays.insert(relay_id);
                        pc.reservation=Some((addr.with(Protocol::P2pCircuit),None,Instant::now()));
                    }
                    pc.reconcile(&mut desktop).unwrap();
                    scanner.reconcile(&mut phone).unwrap();
                    if !invited {
                        let Some(address)=desktop.addresses.iter().find(|a|a.contains("p2p-circuit")) else {continue};
                        assert_eq!(endpoint(address).unwrap().1,pc_id);
                        let fake=address.replace("127.0.0.1","192.0.2.10");
                        desktop.pairing.invite(fake.clone(), &[fake]).unwrap();
                        phone.pairing.join(&desktop.pairing.view.code,phone_id).unwrap();
                        phone.pairing.use_loopback();
                        invited=true;
                    }
                    if desktop.pairing.view.status == PairStatus::Confirm && phone.pairing.view.status == PairStatus::Waiting {
                        assert!(phone.db().unwrap().peers().unwrap().is_empty());
                        assert!(desktop.db().unwrap().peers().unwrap().is_empty());
                        assert_eq!(desktop.pairing.view.remote,phone_id.to_string());
                        desktop.pairing.answer(desktop.store.as_ref().unwrap(),phone_id.to_string(),true).unwrap();
                        confirmed=true;
                    }
                    if phone.pairing.view.status == PairStatus::Approved && !phone.online.is_empty() {
                        assert!(confirmed && tested_circuit && received_circuit);
                        assert_eq!(desktop.db().unwrap().peers().unwrap()[0].address,format!("/p2p/{phone_id}"));
                        let paired=phone.db().unwrap().peers().unwrap().remove(0);
                        assert_eq!(paired.id,pc_id.to_string());
                        assert!(!paired.tasks);
                        break;
                    }
                }
            }
        }
    }).await.unwrap_or_else(|_|panic!("relay timeout: invited={invited}, confirmed={confirmed}, circuit={tested_circuit}, pc={:?}, scanner={:?}, issue={:?}",desktop.pairing.view.status,phone.pairing.view.status,desktop.issue));
}

#[cfg(desktop)]
#[test]
fn forwarding_and_relay_hosting_are_explicit_and_persistent() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(dir.path()).unwrap();
    assert_eq!(
        node.snapshot(0, false).unwrap().hosting,
        device::Hosting::default()
    );
    for address in [
        "127.0.0.1",
        "0.0.0.0",
        "192.168.1.2",
        "100.64.1.4",
        "224.0.0.1",
    ] {
        assert!(
            node.set_hosting(&device::Hosting {
                public_ip: address.into(),
                ..Default::default()
            })
            .is_err()
        );
    }
    let config = device::Hosting {
        public_ip: "8.8.8.8".into(),
        auto_map: false,
        serve_relay: true,
    };
    node.set_hosting(&config).unwrap();
    drop(node);
    let restored = Node::open(dir.path()).unwrap().snapshot(1, false).unwrap();
    assert_eq!(restored.hosting, config);
    assert_eq!(restored.pairing.status, device::PairStatus::Idle);
}

#[cfg(desktop)]
#[tokio::test]
async fn unpaired_device_cannot_reserve_a_desktop_relay() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (mut client, mut local) = isolated(a.path());
    let mut host = Node::open(b.path()).unwrap();
    host.set_hosting(&device::Hosting {
        serve_relay: true,
        ..Default::default()
    })
    .unwrap();
    let mut relay = Network::start(host.db().unwrap()).unwrap();
    relay.swarm.behaviour_mut().local = Toggle::from(None);
    let id = *relay.swarm.local_peer_id();
    let caller = *client.swarm.local_peer_id();
    tokio::time::timeout(Duration::from_secs(8),async {
        let mut tick=interval(Duration::from_millis(60));
        loop {
            tokio::select! {
                e=relay.swarm.select_next_some()=>{
                    if let SwarmEvent::Behaviour(ProtocolsEvent::Server(relay::Event::ReservationReqDenied{src_peer_id,..})) = &e {
                        assert_eq!(*src_peer_id,caller);
                        break;
                    }
                    relay.handle(&mut host,e).unwrap();
                }
                e=client.swarm.select_next_some()=>client.handle(&mut local,e).unwrap(),
                _=tick.tick()=>{
                    relay.reconcile(&mut host).unwrap();
                    if client.reservation.is_none() {
                        let Some(address)=host.addresses.iter().find(|a|a.starts_with("/ip4/127.0.0.1/tcp/")) else {continue};
                        let (addr,_) = endpoint(address).unwrap();
                        relay.swarm.add_external_address(addr.clone());
                        client.relays.insert(id);
                        client.reservation=Some((addr.with(Protocol::P2pCircuit),None,Instant::now()));
                    }
                    client.reconcile(&mut local).unwrap();
                    assert!(!local.addresses.iter().any(|a|a.contains("p2p-circuit")));
                }
            }
        }
    }).await.unwrap();
}

#[test]
fn qr_accepts_ipv6_but_rejects_unroutable_and_local_addresses() {
    use crate::address::Scope;
    let remote = PeerId::random();
    let local = PeerId::random();
    for (ip, scope) in [
        ("2001:db9::1", Scope::PublicV6),
        ("fd22::2", Scope::Local),
        ("::1", Scope::Loopback),
    ] {
        let text = format!("/ip6/{ip}/udp/47200/quic-v1/p2p/{remote}");
        assert_eq!(Scope::of(&text), scope);
        let (parsed, id) = endpoint(&text).unwrap();
        assert_eq!(id, remote);
        assert_eq!(parsed.transport(), PathKind::Quic);
        let qr = json!({"address": text, "protocol":"xihe.device/1", "platform":"macos"});
        assert_eq!(
            inspect(&qr.to_string(), local).is_ok(),
            scope != Scope::Loopback
        );
    }
    for ip in [
        "::",
        "fe80::1",
        "ff02::1",
        "::ffff:127.0.0.1",
        "::127.0.0.1",
    ] {
        assert!(endpoint(&format!("/ip6/{ip}/tcp/443/p2p/{remote}")).is_err());
    }
    for ip in [
        "100.64.2.5",
        "100.127.253.4",
        "10.1.2.3",
        "198.18.1.2",
        "192.0.2.12",
        "255.255.255.255",
        "2001:db8::2",
    ] {
        assert!(!hosting::public(ip.parse().unwrap()));
    }
    assert_eq!(
        Scope::of(&format!(
            "/ip6/2001:db9::1/tcp/443/p2p/{remote}/p2p-circuit/p2p/{local}"
        )),
        Scope::Relay
    );
}

#[cfg(desktop)]
#[tokio::test]
async fn observed_exit_requires_a_callback_per_transport_and_expires() {
    let a = tempfile::tempdir().unwrap();
    let (mut net, mut h) = isolated(a.path());
    let local = *net.swarm.local_peer_id();
    let lan = address("10.0.0.7", "tcp/6001", local).to_string();
    h.addresses.push(lan.clone());
    let tcp: Multiaddr = "/ip4/11.12.13.14/tcp/6001".parse().unwrap();
    let quic: Multiaddr = "/ip4/11.12.13.14/udp/6002/quic-v1".parse().unwrap();
    let tcp_text = tcp.clone().with_p2p(local).unwrap().to_string();
    let quic_text = quic.clone().with_p2p(local).unwrap().to_string();
    h.diagnostics.candidates = vec![tcp_text.clone(), quic_text.clone()];
    assert!(h.invite(tcp_text.clone()).is_err());
    h.invite(lan.clone()).unwrap();
    assert!(!h.pairing.view.code.contains("11.12.13.14"));
    h.cancel_pairing();
    net.reachability(&mut h, tcp.clone(), true);
    net.reachability(&mut h, quic.clone(), false);
    assert_eq!(h.verified, std::slice::from_ref(&tcp_text));
    assert_eq!(h.diagnostics.failed, std::slice::from_ref(&quic_text));
    assert!(!h.addresses.contains(&quic_text));
    h.invite(tcp_text.clone()).unwrap();
    assert!(!h.pairing.view.code.contains("6002/quic-v1"));
    net.sync_exit_ports(&mut h);
    assert_eq!(h.addresses, std::slice::from_ref(&lan));
    assert!(h.verified.is_empty() && h.diagnostics.failed.is_empty());
    net.reachability(&mut h, tcp.clone(), true);
    assert!(!h.addresses.contains(&tcp_text));
    net.mapping(&mut h, tcp.clone(), true);
    assert!(h.verified.is_empty());
    assert_eq!(h.diagnostics.mapped, std::slice::from_ref(&tcp_text));
    assert!(h.addresses.contains(&tcp_text));
    assert!(h.invite(tcp_text.clone()).is_err());
    h.invite(lan).unwrap();
    assert!(!h.pairing.view.code.contains("11.12.13.14"));
    net.mapping(&mut h, tcp, false);
    assert!(h.diagnostics.mapped.is_empty());
    assert!(!h.addresses.contains(&tcp_text));
}

#[cfg(desktop)]
#[tokio::test]
async fn disabled_discovery_survives_restart_and_prevents_automatic_requests() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = Node::open(dir.path()).unwrap();
    assert!(node.diagnostics.automatic);
    node.set_discovery(false).unwrap();
    drop(node);
    let mut node = Node::open(dir.path()).unwrap();
    assert!(!node.diagnostics.automatic);
    node.refresh_diagnostics(false);
    assert!(!node.diagnostics.checking);
    node.refresh_diagnostics(true);
    assert!(node.diagnostics.checking);
    node.reset();
    assert!(!node.diagnostics.checking && !node.diagnostics.automatic);
}

#[tokio::test]
async fn one_port_across_protocols_migration_restart_and_conflicts() {
    use std::net::{TcpListener, UdpSocket};
    async fn check(db: &Ledger) -> u16 {
        let mut net = Network::start(db).unwrap();
        net.swarm.behaviour_mut().local = Toggle::from(None);
        if net.bind_deadline.is_some() {
            // Simulate expiry of the shutdown grace period for an unrelated process.
            assert!(
                net.swarm
                    .listen_devices(db, Instant::now())
                    .unwrap()
                    .is_none()
            );
        }
        let port = db.get("listen_port").unwrap().parse::<u16>().unwrap();
        let mut addresses = HashSet::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while addresses.len() < 2 {
                if let SwarmEvent::NewListenAddr { address, .. } =
                    net.swarm.select_next_some().await
                {
                    assert_eq!(
                        address.iter().nth(1),
                        Some(match address.transport() {
                            PathKind::Tcp => Protocol::Tcp(port),
                            _ => Protocol::Udp(port),
                        })
                    );
                    if address.host() == Some(std::net::Ipv4Addr::LOCALHOST.into()) {
                        addresses.insert(address.transport());
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(addresses.contains(&PathKind::Tcp) && addresses.contains(&PathKind::Quic));
        drop(net);
        // Allow the QUIC endpoint's async driver to release its UDP socket.
        tokio::time::sleep(Duration::from_millis(80)).await;
        port
    }
    let dir = tempfile::tempdir().unwrap();
    let db = Ledger::open(dir.path()).unwrap();
    let tcp = TcpListener::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    db.set("tcp", &tcp.to_string()).unwrap();
    db.set("udp", "4001").unwrap();
    assert_eq!(check(&db).await, tcp);
    drop(db);
    let db = Ledger::open(dir.path()).unwrap();
    assert_eq!(check(&db).await, tcp);
    let _udp_busy = UdpSocket::bind(("0.0.0.0", tcp)).unwrap();
    let other = check(&db).await;
    assert_ne!(other, tcp);
    let _tcp_busy = TcpListener::bind(("0.0.0.0", other)).unwrap();
    let final_port = check(&db).await;
    assert_ne!(final_port, other);
    assert_ne!(final_port, tcp);
}

#[test]
fn display_groups_same_socket_without_promoting_an_unverified_transport() {
    use crate::address::Scope;
    let peer = PeerId::random();
    let tcp = address("11.12.13.14", "tcp/61063", peer).to_string();
    let quic = address("11.12.13.14", "udp/61063/quic-v1", peer).to_string();
    let mut state = device::Devices::default();
    for ip in ["192.168.0.106", "127.0.0.1"] {
        for protocol in ["tcp/61063", "udp/61063/quic-v1"] {
            state
                .addresses
                .push(address(ip, protocol, peer).to_string());
        }
    }
    for protocol in ["tcp/61063", "udp/61063/quic-v1"] {
        state
            .addresses
            .push(format!("/ip6/::1/{protocol}/p2p/{peer}"));
    }
    state.diagnostics.checked = true;
    state.diagnostics.candidates = vec![tcp.clone(), quic.clone()];
    let groups = state.endpoints();
    assert_eq!(groups.len(), 4);
    assert_eq!(
        groups.iter().filter(|e| e.scope != Scope::Loopback).count(),
        2
    );
    assert!(groups[0].primary().unwrap().contains("/quic-v1/"));
    assert!(groups[1..].iter().all(|e| e.primary().is_none()));
    assert_eq!(groups[3].socket.to_string(), "[::1]:61063");
    let key = groups[1].key();
    state.addresses.extend([tcp.clone(), quic.clone()]);
    state.diagnostics.mapped.push(quic.clone());
    assert!(state.endpoints()[1].primary().is_none());
    state.verified.push(tcp.clone());
    let single = state.endpoints();
    assert_eq!(single[1].primary(), Some(tcp.as_str()));
    assert_eq!(single[1].listeners.len(), 2);
    assert!(!single[1].listeners[0].available);
    state.verified.push(quic.clone());
    let dual = state.endpoints();
    assert_eq!(dual[1].primary(), Some(quic.as_str()));
    assert_eq!(dual[1].key(), key);
    state
        .addresses
        .push(address("11.12.13.14", "tcp/61064", peer).to_string());
    state.addresses.push(format!(
        "/ip4/11.12.13.14/tcp/61063/p2p/{}/p2p-circuit/p2p/{peer}",
        PeerId::random()
    ));
    assert_eq!(state.endpoints().len(), 6);
}

#[cfg(desktop)]
#[tokio::test]
async fn invite_shares_only_verified_public_transports_on_the_same_port() {
    let dir = tempfile::tempdir().unwrap();
    let (mut net, mut node) = isolated(dir.path());
    let local = *net.swarm.local_peer_id();
    let tcp = address("11.12.13.14", "tcp/61063", local);
    let quic = address("11.12.13.14", "udp/61063/quic-v1", local);
    node.addresses = vec![tcp.to_string(), quic.to_string()];
    assert!(node.invite(quic.to_string()).is_err());
    net.reachability(&mut node, tcp.clone(), true);
    node.invite(tcp.to_string()).unwrap();
    let code = inspect(&node.pairing.view.code, PeerId::random()).unwrap();
    assert!(code.alternatives.is_empty());
    node.cancel_pairing();
    net.reachability(&mut node, quic.clone(), true);
    node.invite(quic.to_string()).unwrap();
    let code = inspect(&node.pairing.view.code, PeerId::random()).unwrap();
    assert_eq!(code.alternatives, [tcp.to_string()]);
}
