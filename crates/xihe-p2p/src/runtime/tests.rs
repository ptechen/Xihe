use super::*;
use ledger::Validate;
use network::endpoint;
use serde_json::json;

#[test]
fn durable_running_claims_are_not_replayed_and_peer_cannot_forge_a_release() {
    let a = tempfile::tempdir().unwrap();
    let mut db = Ledger::open(a.path()).unwrap();
    for id in ["trusted", "other"] {
        db.pair(&Peer {
            id: id.into(),
            tasks: true,
            name: id.into(),
            ..Default::default()
        })
        .unwrap();
    }
    let id = Uuid::new_v4().to_string();
    db.insert(&[Item {
        batch: String::new(),
        id: id.clone(),
        peer: "trusted".into(),
        incoming: false,
        created: 0,
        pending: true,
        due: 0,
        content: Content {
            kind: Kind::Review,
            text: "ask".into(),
            ..Default::default()
        },
        phase: Phase::Waiting,
        answer: String::new(),
        agent: "a".into(),
        model: "m".into(),
    }])
    .unwrap();
    let grant = Packet::Status {
        id: id.clone(),
        phase: Phase::Approved,
        answer: String::new(),
    };
    assert!(db.accept("other", grant.clone()).is_err());
    assert!(db.accept("trusted", grant.clone()).unwrap());
    let mut job = db.ready().unwrap().unwrap();
    job.phase = Phase::Running;
    db.save(&job).unwrap();
    assert!(!db.accept("trusted", grant.clone()).unwrap());
    drop(db);
    let mut db = Ledger::open(a.path()).unwrap();
    assert!(db.ready().unwrap().is_none());
    assert_eq!(db.load(&id).unwrap().phase, Phase::Interrupted);
    assert!(!db.accept("trusted", grant).unwrap());
    assert_eq!(db.due().unwrap(), [(id, "trusted".to_string())]);
}

#[test]
fn validates_content_and_addresses_before_persisting() {
    assert!(endpoint("/ip4/127.0.0.1/tcp/80").is_err());
    let mut content = Content {
        text: "x".into(),
        image: "data:image/svg+xml;base64,dGVzdA==".into(),
        ..Default::default()
    };
    assert!(content.check().is_err());
    content.image.clear();
    content.text = "x".repeat(65537);
    assert!(content.check().is_err());
    assert!(serde_json::from_value::<Packet>(json!({"op":"send","text":"invalid"})).is_err());
}

#[test]
fn full_inbox_is_retryable_but_invalid_offers_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Ledger::open(dir.path()).unwrap();
    db.pair(&Peer {
        id: "friend".into(),
        name: "name".into(),
        ..Default::default()
    })
    .unwrap();
    let offer = || Packet::Offer {
        id: Uuid::new_v4().to_string(),
        content: Content {
            kind: Kind::Memory,
            text: "hello".into(),
            ..Default::default()
        },
    };
    for _ in 0..128 {
        assert!(db.accept("friend", offer()).unwrap())
    }
    let extra = offer();
    assert!(matches!(
        db.accept("friend", extra.clone()),
        Err(ledger::ReceiveError::Storage(_))
    ));
    assert!(matches!(
        db.accept("unknown", extra.clone()),
        Err(ledger::ReceiveError::Declined(_))
    ));
    db.dismiss(&db.list().unwrap()[0].id).unwrap();
    assert!(db.accept("friend", extra).unwrap());
}

#[test]
fn scan_decodes_a_public_endpoint_but_cannot_grant_permissions() {
    use network::PeerId;
    let remote = PeerId::random();
    let local = PeerId::random();
    let address = format!("/ip4/192.168.1.17/tcp/9876/p2p/{remote}");
    let mut invite =
        json!({"protocol":device::Invitation::PROTOCOL,"platform":"macos","address":address});
    let decoded = network::inspect(&invite.to_string(), local).unwrap();
    assert_eq!(decoded.address, address);
    assert_eq!(decoded.id, remote.to_string());
    assert!(decoded.name.starts_with("Mac · "));
    assert!(!decoded.tasks && !decoded.online);
    assert!(network::inspect(&invite.to_string(), remote).is_err());
    assert!(network::inspect("https://example.org", local).is_err());
    assert!(
        network::inspect(
            &invite.to_string().replace("192.168.1.17", "127.0.0.1"),
            local
        )
        .is_err()
    );
    assert!(network::inspect(&invite.to_string().replace("device/1", "device/9"), local).is_err());
    invite["tasks"] = json!(true);
    assert!(network::inspect(&invite.to_string(), local).is_err());
}
