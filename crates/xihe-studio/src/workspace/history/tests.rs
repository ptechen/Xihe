use super::*;
use sha2::{Digest, Sha256};
use xihe_sqlite::params;

fn fixture(n: usize) -> LibraryFile {
    let mut lib = LibraryFile::default();
    lib.data.agents.push(Agent {
        id: "main".into(),
        name: "羲和".into(),
        ..Default::default()
    });
    lib.data.rooms = (0..n)
        .map(|i| Room {
            id: i.to_string(),
            title: format!("标题 {i}"),
            agent: "main".into(),
            turns: (0..5)
                .map(|j| Turn {
                    question: format!("问题 {j}"),
                    answer: format!("Answer {i}/{j}"),
                    model: "m".into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .collect();
    lib
}

#[tokio::test]
async fn archived_feedback_dates_and_modes_survive_reopening_and_paging() {
    let dir = tempfile::tempdir().unwrap();
    let mut saved = fixture(51);
    let profile = saved.learning.entry("main".into()).or_default();
    let turn = &mut saved.data.rooms[50].turns[4];
    turn.sent_at = Some(1_800_000_000);
    turn.mode = PermissionMode::Plan;
    let task = profile.begin().unwrap();
    profile.finish(task, turn);
    fs::write(
        dir.path().join("library.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    let open = || Arc::new(Workspace::open(dir.path().into()).unwrap());
    let check_summary = |host: &Workspace| {
        let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
        let room = &snapshot.data.rooms[50];
        assert!(room.turns.is_empty());
        assert_eq!(room.last_sent_at(), Some(1_800_000_000));
        assert_eq!(room.last_mode(), Some(PermissionMode::Plan));
    };
    check_summary(&open());
    let host = open();
    check_summary(&host);
    let page = host
        .dispatch(Request::RoomPage {
            ids: vec!["50".into()],
        })
        .await
        .unwrap();
    assert_eq!(page, json!([saved.data.rooms[50]]));
    assert!(host.lock().unwrap().saved.data.rooms[50].turns.is_empty());
    host.dispatch(Request::Review {
        room: "50".into(),
        index: 4,
        review: Review::Helpful,
    })
    .await
    .unwrap();
    check_summary(&host);
    drop(host);
    let host = open();
    check_summary(&host);
    let page = host
        .dispatch(Request::RoomPage {
            ids: vec!["50".into()],
        })
        .await
        .unwrap();
    let page: Vec<Room> = serde_json::from_value(page).unwrap();
    assert!(page[0].turns[4].trace.iter().any(|event| matches!(
        event,
        RunEvent::Review {
            value: Review::Helpful
        }
    )));
}

#[tokio::test]
async fn legacy_archive_migrates_once_and_keeps_unloaded_rooms_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut old = fixture(80);
    let original = std::mem::take(&mut old.data.rooms);
    let archive = Workspace::open_mail(root).unwrap();
    for room in &original {
        let bytes = serde_json::to_vec(room).unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        archive.seed_archive(params![digest, bytes]).unwrap();
        old.room_refs.push(digest);
    }
    drop(archive);
    let manifest = serde_json::to_vec(&old).unwrap();
    fs::write(root.join("library.json"), &manifest).unwrap();
    let ws = Arc::new(Workspace::open(root.into()).unwrap());
    assert_eq!(fs::read(root.join("library.json")).unwrap(), manifest);
    let backup =
        LibraryFile::decode(&fs::read(root.join("library.pre-sqlite.json")).unwrap()).unwrap();
    assert_eq!(backup.data.rooms, original);
    drop(ws);
    let ws = Arc::new(Workspace::open(root.into()).unwrap());
    assert!(ws.lock().unwrap().saved.data.rooms[50].turns.is_empty());
    let snapshot: Snapshot = serde_json::from_value(ws.snapshot().unwrap()).unwrap();
    assert_eq!(snapshot.archived.len(), 30);
    assert_eq!(snapshot.data.rooms[49], original[49]);
    let ids = ws
        .dispatch(Request::SearchRooms {
            query: "aNSwer 79/4".into(),
        })
        .await
        .unwrap();
    assert_eq!(ids, json!(["79"]));
    let page = ws
        .dispatch(Request::RoomPage {
            ids: vec!["79".into(), "63".into()],
        })
        .await
        .unwrap();
    assert_eq!(page, json!([original[63], original[79]]));
    ws.change(Request::Delete {
        kind: "room".into(),
        id: "3".into(),
    })
    .unwrap();
    drop(ws);
    fs::write(root.join("library.json"), "invalid").unwrap();
    let again = Workspace::open(root.into()).unwrap();
    let mut retained = original;
    retained.remove(3);
    assert_eq!(export(root).unwrap().data.rooms, retained);
    assert_eq!(
        again
            .mail()
            .unwrap()
            .history_count([], |r| r.get::<usize>(0))
            .unwrap(),
        80
    );
    drop(again);
    fs::rename(root.join(DATABASE), root.join("moved")).unwrap();
    fs::write(root.join("library.json"), manifest).unwrap();
    assert!(Workspace::open(root.into()).is_err());
    assert!(!root.join(DATABASE).exists());
}

#[test]
fn incomplete_conflicting_or_tampered_input_never_installs_a_database() {
    for case in ["missing", "tampered", "both", "duplicate"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut legacy = fixture(2);
        if case == "duplicate" {
            legacy.data.rooms[1].id = "0".into();
        } else {
            if case != "both" {
                legacy.data.rooms.clear();
            }
            legacy.room_refs.push("bad".into());
            let archive = Workspace::open_mail(root).unwrap();
            if case != "missing" {
                archive.seed_archive(params!["bad", b"{}"]).unwrap();
            }
        }
        let raw = serde_json::to_vec(&legacy).unwrap();
        fs::write(root.join("library.json"), &raw).unwrap();
        assert!(Workspace::open(root.into()).is_err(), "{case}");
        assert!(!root.join(DATABASE).exists());
        assert_eq!(fs::read(root.join("library.json")).unwrap(), raw);
    }
}

#[tokio::test]
async fn focused_views_keep_task_status_and_learning_links_without_other_transcripts() {
    let dir = tempfile::tempdir().unwrap();
    let mut saved = fixture(70);
    let task = &mut saved.data.rooms[60];
    task.task = Some(TaskRun {
        model: "m".into(),
        scheduled: true,
        started: 123,
    });
    task.turns[0].error = "fixture".into();
    task.turns[0].answer = "private response".into();
    let profile = saved.learning.entry("main".into()).or_default();
    let seq = profile.begin().unwrap();
    profile.finish(seq, &mut task.turns[1]);
    fs::write(
        dir.path().join("library.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let view = |id: &str, request: Request| Request::View {
        room: id.into(),
        runtime: host.runtime.clone(),
        request: Box::new(request),
    };
    let init = host.dispatch(view("", Request::Load)).await.unwrap();
    assert!(!init.to_string().contains("private response"));
    let metadata: Snapshot = serde_json::from_value(init).unwrap();
    assert_eq!(metadata.archived.len(), 70);
    assert!(metadata.data.rooms.iter().all(|r| r.turns.is_empty()));
    let digest = &metadata.digests["60"];
    assert!(digest.attempt.as_ref().unwrap().failed);
    assert_eq!(
        Some(digest.sources[0].sequence),
        saved.data.rooms[60].turns[1].experience
    );
    assert_eq!(digest.shareable, vec!["m"]);
    assert!(
        host.dispatch(view(
            "",
            Request::Changes {
                revision: metadata.revision
            }
        ))
        .await
        .unwrap()
        .is_null()
    );
    let previous = Request::View {
        room: String::new(),
        runtime: "previous process".into(),
        request: Box::new(Request::Changes {
            revision: metadata.revision,
        }),
    };
    assert_eq!(
        host.dispatch(previous).await.unwrap()["runtime"],
        host.runtime
    );
    assert!(
        host.dispatch(view("", view("", Request::Load)))
            .await
            .is_err()
    );
    let focused: Snapshot =
        serde_json::from_value(host.dispatch(view("65", Request::Load)).await.unwrap()).unwrap();
    assert_eq!(focused.data.rooms[65].turns, saved.data.rooms[65].turns);
    assert_eq!(focused.archived.len(), 69);
    assert!(focused.data.rooms[60].turns.is_empty());
    let full = host.dispatch(Request::Load).await.unwrap();
    assert_eq!(
        full["data"]["rooms"][60]["turns"][0]["answer"],
        "private response"
    );
    let done = host
        .dispatch(Request::Observe {
            room: "60".into(),
            since: None,
        })
        .await
        .unwrap();
    assert_eq!(done, json!(Progress::Done));
}
