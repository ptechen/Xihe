use super::*;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, time::sleep};

fn open(dir: &tempfile::TempDir) -> Arc<Workspace> {
    Arc::new(Workspace::open(dir.path().into()).unwrap())
}
fn act(ws: &Arc<Workspace>, action: Action) -> Devices {
    serde_json::from_value(ws.devices(action).unwrap()).unwrap()
}
async fn until(ws: &Arc<Workspace>, ok: impl Fn(&Devices) -> bool) -> Devices {
    for _ in 0..200 {
        let view = act(ws, Action::List);
        if ok(&view) {
            return view;
        }
        sleep(Duration::from_millis(80)).await;
    }
    panic!("device state timed out: {:?}", act(ws, Action::List))
}
async fn start(ws: &Arc<Workspace>, protocol: &str) -> (String, String) {
    act(ws, Action::Enable { enabled: true });
    let state = until(ws, |s| s.addresses.iter().any(|a| a.starts_with(protocol))).await;
    (
        state.identity,
        state
            .addresses
            .into_iter()
            .find(|a| a.starts_with(protocol))
            .unwrap(),
    )
}
fn send(peer: &str, kind: Kind, text: &str) -> Action {
    Action::Send {
        peers: vec![peer.into()],
        content: Content {
            kind,
            text: text.into(),
            ..Default::default()
        },
        agent: "main".into(),
        model: "demo".into(),
        delay: 0,
    }
}
fn decide(id: &str, allow: bool) -> Action {
    Action::Decide {
        id: id.into(),
        allow,
        agent: "main".into(),
        model: "demo".into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_studios_offline_delivery_approval_model_and_revocation() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(b.path().join("library.json"),json!({
        "agents":[{"id":"main","model":"demo","name":"Peer"}],
        "models":[{"id":"demo","name":"vision","base":format!("http://{}/v1",listener.local_addr().unwrap())}]}).to_string()).unwrap();
    let phone = open(&a);
    let mac = open(&b);
    assert_eq!(act(&phone, Action::List), Devices::default());
    assert!(!a.path().join(".device-key").exists());
    let (p, pa) = start(&phone, "/ip4/127.0.0.1/tcp/").await;
    let (m, ma) = start(&mac, "/ip4/127.0.0.1/tcp/").await;
    act(
        &phone,
        Action::Pair {
            alternatives: Vec::new(),
            name: "Mac".into(),
            address: ma,
            tasks: true,
        },
    );
    let queued = act(&phone, send(&m, Kind::Ask, "report"));
    assert!(queued.items[0].pending);
    sleep(Duration::from_millis(850)).await;
    assert!(act(&mac, Action::List).items.is_empty());
    act(
        &mac,
        Action::Pair {
            alternatives: Vec::new(),
            name: "Phone".into(),
            address: pa,
            tasks: true,
        },
    );
    let r = until(&mac, |s| !s.items.is_empty()).await;
    let id = &r.items[0].id;
    assert_eq!(r.items[0].phase, Phase::Waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    act(&mac, decide(id, true));
    assert!(mac.devices(decide(id, true)).is_err());
    let (mut conn, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let request = crate::tests::read_request(&mut conn).await;
    let offered = request["tools"].as_array().unwrap();
    assert_eq!(offered.len(), 8);
    assert!(offered.iter().any(|t| t["function"]["name"] == "read"));
    assert_eq!(request["messages"][1]["content"], "report");
    let body=json!({"model":"vision","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}).to_string();
    conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
    until(&phone, |s| {
        s.items[0].phase == Phase::Completed && s.items[0].answer == "ok"
    })
    .await;
    let approval = act(&mac, send(&p, Kind::Review, "do not run"));
    until(&phone, |s| s.items.len() == 2).await;
    act(&phone, decide(&approval.items[0].id, false));
    until(&mac, |s| s.items[0].phase == Phase::Rejected).await;
    act(&phone, Action::Enable { enabled: false });
    drop(phone);
    act(&mac, send(&p, Kind::Memory, "version A"));
    let phone = open(&a);
    assert_eq!(start(&phone, "/ip4/127.0.0.1/tcp/").await.0, p);
    until(&phone, |s| {
        s.items.len() == 3 && s.items[0].content.text == "version A"
    })
    .await;
    let view = act(&phone, Action::Revoke { peer: m.clone() });
    assert!(view.peers.is_empty() && view.items.is_empty());
    assert!(phone.devices(send(&m, Kind::Ask, "test")).is_err());
}

#[tokio::test]
async fn pins_quic_and_deduplicates_after_deleting_a_received_item() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let one = open(&a);
    let two = open(&b);
    let (_, a_addr) = start(&one, "/ip4/127.0.0.1/udp/").await;
    let (id, b_addr) = start(&two, "/ip4/127.0.0.1/udp/").await;
    for (ws, address) in [(&one, b_addr), (&two, a_addr)] {
        act(
            ws,
            Action::Pair {
                alternatives: Vec::new(),
                name: "peer".into(),
                address,
                tasks: false,
            },
        );
    }
    let item = act(&one, send(&id, Kind::Skill, "check")).items.remove(0);
    until(&two, |s| s.items.len() == 1).await;
    act(
        &two,
        Action::Dismiss {
            id: item.id.clone(),
        },
    );
    let mut hub = two.devices.lock().unwrap();
    let db = hub.node.db_mut().unwrap();
    let peer = &db.peers().unwrap()[0].id;
    assert!(!db.accept(peer, item.packet()).unwrap());
    assert!(db.list().unwrap().is_empty());
    assert!(db.accept("unpaired", item.packet()).is_err());
    let mut job = item;
    job.content.kind = Kind::Ask;
    job.id = Uuid::new_v4().to_string();
    assert!(db.accept(peer, job.packet()).is_err());
}

#[test]
fn changes_polling_does_not_rebuild_an_unchanged_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let ws = open(&dir);
    let poll = |version: String| ws.devices(Action::Changes { version }).unwrap();
    assert!(poll(String::new()).is_null());
    assert!(!dir.path().join(".device-key").exists());
    ws.devices.lock().unwrap().node = Node::open(dir.path()).unwrap();
    let v = act(&ws, Action::List).version;
    assert!(poll(v.clone()).is_null());
    act(&ws, Action::Notifications { enabled: true });
    let changed: Devices = serde_json::from_value(poll(v.clone())).unwrap();
    assert!(changed.notifications);
    assert_ne!(changed.version, v);
    assert!(poll(changed.version).is_null());
}

#[tokio::test]
async fn scheduled_items_can_be_cancelled_and_do_not_block_the_outbox() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let one = open(&a);
    let two = open(&b);
    let (_, addr) = start(&one, "/ip4/127.0.0.1/tcp/").await;
    let (peer, remote) = start(&two, "/ip4/127.0.0.1/tcp/").await;
    act(
        &one,
        Action::Pair {
            alternatives: Vec::new(),
            name: "b".into(),
            address: remote,
            tasks: false,
        },
    );
    let mut deferred = send(&peer, Kind::Chat, "later");
    if let Action::Send { delay, .. } = &mut deferred {
        *delay = 10;
    }
    let later = act(&one, deferred).items.remove(0);
    let now = act(&one, send(&peer, Kind::Chat, "now")).items.remove(0);
    let _another = act(&one, send(&peer, Kind::Memory, "second"));
    assert_eq!(
        one.devices
            .lock()
            .unwrap()
            .node
            .db()
            .unwrap()
            .due()
            .unwrap(),
        [(now.id, peer)]
    );
    act(&one, Action::Dismiss { id: later.id });
    act(
        &two,
        Action::Pair {
            alternatives: Vec::new(),
            name: "a".into(),
            address: addr,
            tasks: false,
        },
    );
    let received = until(&two, |s| s.items.len() == 2).await;
    assert_eq!(received.items[1].content.text, "now");
    assert_eq!(received.items[0].content.text, "second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a multicast-capable LAN interface"]
async fn live_mdns_finds_paired_studios_with_unusable_saved_addresses() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let one = open(&a);
    let two = open(&b);
    let (a_id, _) = start(&one, "/ip4/127.0.0.1/tcp/").await;
    let (b_id, _) = start(&two, "/ip4/127.0.0.1/tcp/").await;
    let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for (host, id) in [(&one, &b_id), (&two, &a_id)] {
        act(
            host,
            Action::Pair {
                name: "paired".into(),
                address: format!(
                    "/ip4/127.0.0.1/udp/{}/quic-v1/p2p/{id}",
                    silent.local_addr().unwrap().port()
                ),
                tasks: false,
                alternatives: Vec::new(),
            },
        );
    }
    let lan = |s: &Devices| {
        matches!(
            s.peers[0].path,
            Some(device::PathKind::LanQuic | device::PathKind::LanTcp)
        )
    };
    until(&one, lan).await;
    until(&two, lan).await;
    act(&one, send(&b_id, Kind::Memory, "lan only"));
    until(&two, |s| {
        s.items.iter().any(|i| i.content.text == "lan only")
    })
    .await;
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_hosting_settings_keeps_port_forwarding_valid() {
    let dir = tempfile::tempdir().unwrap();
    let ws = open(&dir);
    let (_, before) = start(&ws, "/ip4/127.0.0.1/tcp/").await;
    let port = before.split('/').nth(4).unwrap();
    let config = device::Hosting {
        public_ip: "11.12.13.14".into(),
        ..Default::default()
    };
    act(&ws, Action::Hosting { config });
    let state = until(&ws, |s| {
        s.addresses
            .iter()
            .any(|a| a.starts_with("/ip4/127.0.0.1/udp/"))
    })
    .await;
    assert!(
        state
            .addresses
            .iter()
            .all(|a| a.split('/').nth(4) == Some(port)),
        "{:?}",
        state.addresses
    );
}
