use super::*;
use crate::DispatchStore;

fn room(id: &str) -> RoomChange<'_> {
    RoomChange {
        id,
        header: Some(RoomHeader {
            agent: "a",
            title: "同名会话",
            task: None,
        }),
        turns: vec![(
            0,
            json!({"model":"m","question":"Question","answer":"ÄBC","error":"","experience":1}),
        )],
    }
}

#[test]
fn append_is_incremental_and_stale_writes_roll_back() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.sqlite");
    let mut db = LibraryStore::create(&path)?;
    let config = json!({"agents":[{"id":"a"}],"models":[{"id":"m"}],"background":false});
    db.save(config.clone(), &[room("first"), room("second")], &[], None)?;
    let mut stale = LibraryStore::open(&path)?;
    db.db.script("CREATE TRIGGER immutable BEFORE UPDATE ON turns BEGIN SELECT RAISE(ABORT,'unexpected rewrite'); END;")?;
    let mut changed = config.clone();
    changed["models"][0]["name"] = json!("renamed");
    db.save(changed.clone(), &[], &[], None)?;
    let turn = RoomChange {
        id: "second",
        header: None,
        turns: vec![(
            1,
            json!({"model":"m","question":"extra","answer":"response","error":""}),
        )],
    };
    db.save(changed.clone(), &[turn], &[], None)?;
    assert!(matches!(
        stale.save(config.clone(), &[], &["second"], None),
        Err(Error::Conflict)
    ));
    let bad = RoomChange {
        id: "first",
        header: None,
        turns: vec![(4, json!({}))],
    };
    assert!(matches!(
        db.save(config, &[bad], &["second"], None),
        Err(Error::Conflict)
    ));
    drop(db);
    let mut reopened = LibraryStore::open(&path)?;
    reopened.verify()?;
    assert_eq!(reopened.configuration()?, changed);
    assert_eq!(reopened.search("äbc")?, ["first", "second"]);
    assert_eq!(reopened.history("a", "m", "second")?.len(), 1);
    assert!(reopened.history("b", "m", "second")?.is_empty());
    assert_eq!(reopened.counts()["second"], 2);
    assert_eq!(
        reopened.transcripts(&["second"])?["second"][1]["question"],
        "extra"
    );
    reopened.save(changed, &[], &["second"], None)?;
    assert!(reopened.search("extra")?.is_empty());
    Ok(())
}

#[test]
fn failed_handoff_prevents_cascade_until_dispatch_accepts_the_reply() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let mut db = LibraryStore::create(&dir.path().join("library.sqlite"))?;
    let dispatch = Store::open_in_memory()?;
    dispatch.init_dispatch()?;
    let intent = Delivery {
        id: "first",
        route: "channel",
        room: "first",
        service: "service",
        event: None,
        body: "response",
        created: 1,
    };
    dispatch.prepare_delivery(params!["first", "channel", "first", "service", 1])?;
    db.save(
        json!({}),
        &[room("first"), room("second")],
        &[],
        Some(&intent),
    )?;
    dispatch.script(
        "CREATE TRIGGER fail BEFORE UPDATE ON outbox BEGIN SELECT RAISE(ABORT,'busy'); END",
    )?;
    assert!(db.transfer_room_deliveries(&dispatch, "first").is_err());
    assert!(matches!(
        db.save(json!({}), &[], &["first"], None),
        Err(Error::Conflict)
    ));
    assert!(db.first_turn("first")?.is_some());
    db.transfer_room_deliveries(&dispatch, "second")?;
    db.save(json!({}), &[], &["second"], None)?;
    dispatch.script("DROP TRIGGER fail")?;
    db.transfer_room_deliveries(&dispatch, "first")?;
    db.save(json!({}), &[], &["first"], None)?;
    assert_eq!(
        dispatch.take_delivery("channel")?,
        Some(("first".into(), "response".into()))
    );
    Ok(())
}

#[test]
fn replay_after_dispatch_commit_does_not_reset_an_ambiguous_send() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.sqlite");
    let mut db = LibraryStore::create(&path)?;
    let intent = Delivery {
        id: "notice",
        route: "channel",
        room: "first",
        service: "service",
        event: None,
        body: "response",
        created: 1,
    };
    db.save(json!({}), &[room("first")], &[], Some(&intent))?;
    drop(db);
    let dispatch = Store::open_in_memory()?;
    dispatch.init_dispatch()?;
    dispatch.accept_delivery(&intent)?;
    assert!(dispatch.take_delivery("channel")?.is_some());
    dispatch.init_dispatch()?;
    let recovered = LibraryStore::open(&path)?;
    recovered.transfer_deliveries(&dispatch)?;
    recovered.transfer_deliveries(&dispatch)?;
    assert!(dispatch.take_delivery("channel")?.is_none());
    let status: String = dispatch.one("SELECT status FROM outbox", &[], |r| r.get(0))?;
    assert_eq!(status, "unknown");
    assert!(
        recovered
            .db
            .read("SELECT id FROM pending_deliveries", &[])?
            .is_empty()
    );
    Ok(())
}

#[test]
#[ignore = "local storage timing, creates a temporary 100,000-turn library"]
fn measure_library_operations() -> Result<()> {
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    for count in [10, 10_000] {
        let path = dir.path().join(format!("library-{count}.sqlite"));
        let mut db = LibraryStore::create(&path)?;
        let mut config = json!({"agents":[{"id":"a"}],"models":[{"id":"m"}]});
        let ids: Vec<_> = (0..count).map(|i| format!("room{i}")).collect();
        let turn = json!({"model":"m","question":"Question","answer":"Answer","error":""});
        for batch in ids.chunks(100).rev() {
            let changes: Vec<_> = batch
                .iter()
                .map(|id| RoomChange {
                    turns: (0..10).map(|i| (i, turn.clone())).collect(),
                    ..room(id)
                })
                .collect();
            db.save(config.clone(), &changes, &[], None)?;
        }
        drop(db);
        let page: Vec<_> = ids.iter().take(50).map(String::as_str).collect();
        let mut samples = [const { Vec::new() }; 4];
        for i in 0..20 {
            let started = Instant::now();
            let mut reopened = LibraryStore::open(&path)?;
            assert_eq!(reopened.summaries()?.len(), count);
            samples[0].push(started.elapsed());
            let start = Instant::now();
            assert_eq!(reopened.transcripts(&page)?.len(), page.len());
            samples[1].push(start.elapsed());
            let start = Instant::now();
            let update = RoomChange {
                id: &ids[0],
                header: None,
                turns: vec![(10 + i, turn.clone())],
            };
            reopened.save(config.clone(), &[update], &[], None)?;
            samples[2].push(start.elapsed());
            let start = Instant::now();
            config["models"][0]["name"] = json!(format!("model-{i}"));
            reopened.save(config.clone(), &[], &[], None)?;
            samples[3].push(start.elapsed());
        }
        for (label, mut times) in ["open+summaries", "page", "append", "model"]
            .into_iter()
            .zip(samples)
        {
            times.sort();
            println!(
                "{count} rooms {label} p50 {:?} p95 {:?}",
                times[9], times[18]
            );
        }
    }
    Ok(())
}
