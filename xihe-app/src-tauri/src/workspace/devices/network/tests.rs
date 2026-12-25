use super::*;
use device::PathKind;
use libp2p::swarm::ConnectionId;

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
    assert_eq!(paths.next(id, &configured, now), Some(local.clone()));
    paths.established(c(1), id, local.clone(), false);
    assert_eq!(paths.active(id), Some(PathKind::LanTcp));
    assert_eq!(paths.next(id, &configured, now), None);

    paths.expired(id, local.clone());
    assert_eq!(paths.next(id, &configured, now), Some(quic.clone()));
    paths.dialing(c(2), id, quic.clone());
    assert!(paths.superseded(id).is_empty());
    assert!(paths.next(id, &configured, now).is_none());
    paths.failed(c(2), now);
    assert_eq!(paths.next(id, &configured, now), Some(tcp.clone()));
    paths.established(c(3), id, tcp, false);
    assert_eq!(paths.active(id), Some(PathKind::Tcp));
    assert_eq!(paths.superseded(id), [c(1)]);
    paths.closed(c(1), now, false);
    assert_eq!(paths.next(id, &configured, now), None);
    let later = now + Duration::from_secs(31);
    assert_eq!(paths.next(id, &configured, later), Some(quic.clone()));
    paths.established(c(4), id, quic, false);
    assert_eq!(paths.superseded(id), [c(3)]);
    paths.closed(c(3), later, false);
    paths.discovered(id, local.clone());
    assert_eq!(paths.next(id, &configured, later), Some(local.clone()));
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
    assert_eq!(routes.next(id, &[], now), Some(quic.clone()));
    let cid = ConnectionId::new_unchecked(5);
    routes.established(cid, id, quic.clone(), false);
    assert_eq!(routes.active(id), Some(PathKind::LanQuic));
    routes.closed(cid, now, true);
    assert_eq!(routes.next(id, &[], now), Some(tcp.clone()));
    routes.expired(id, quic);
    assert_eq!(routes.next(id, &[], now), Some(tcp));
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
fn isolated(path: &std::path::Path) -> (Network, Hub) {
    let db = Ledger::open(path).unwrap();
    let mut net = Network::start(&db).unwrap();
    net.swarm.behaviour_mut().local = Toggle::from(None);
    let mut hub = Hub::default();
    hub.store = Some(db);
    (net, hub)
}

#[tokio::test]
async fn real_quic_timeout_falls_back_to_tcp_then_upgrades_to_working_quic() {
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
    let dead = address(
        "127.0.0.1",
        &format!("udp/{}/quic-v1", silent.local_addr().unwrap().port()),
        id,
    );
    tokio::time::timeout(Duration::from_secs(15),async {
        let mut tick=interval(Duration::from_millis(60));
        let mut tried=false;
        let mut recovered=false;
        loop {
            tokio::select!{
                e=client.swarm.select_next_some()=>client.handle(&mut h,e).unwrap(),
                e=server.swarm.select_next_some()=>server.handle(&mut target,e).unwrap(),
                _=tick.tick()=>{
                    let Some(tcp)=target.addresses.iter().find(|a|a.starts_with("/ip4/127.0.0.1/tcp/")) else{continue};
                    let Some(quic)=target.addresses.iter().find(|a|a.starts_with("/ip4/127.0.0.1/udp/")) else{continue};
                    if !tried {
                        h.db().unwrap().pair(&Peer{id:id.to_string(),name:"remote".into(),
                            address:tcp.clone(),alternatives:vec![dead.to_string()],..Peer::default()}).unwrap();
                        tried=true;
                    }
                    client.reconcile(&mut h).unwrap();
                    match client.routes.active(id) {
                        Some(PathKind::Tcp) if !recovered=>{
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
    let saved = [tcp, quic, remote.clone()];
    for i in 0..2 {
        let instant = now + Duration::from_secs(i * 10);
        let selected = paths.next(peer, &saved, instant).unwrap();
        assert_ne!(selected, remote);
        let id = ConnectionId::new_unchecked(i as usize);
        paths.dialing(id, peer, selected);
        paths.failed(id, instant);
    }
    assert_eq!(
        paths.next(peer, &saved, now + Duration::from_secs(20)),
        Some(remote)
    );
}
