//! Persistence, stale edits and request validation.
use xihe_video::{Catalog, Projects};
use xihe_video_protocol::{Action, Draft, Project, Reply};

fn project(reply: Reply) -> Project {
    let Reply::Project(p) = reply else {
        panic!("expected project")
    };
    p
}

#[test]
fn persists_after_reopen_and_prevents_lost_updates() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Catalog::new(tmp.path());
    let draft = Draft {
        title: "  晨雾  ".into(),
        seconds: 30,
        ..Default::default()
    };
    let first = project(db.execute(Action::Create { draft }).unwrap());
    assert_eq!(first.draft.title, "晨雾");
    let id = first.summary.id;
    let save = Action::Save {
        id: id.clone(),
        revision: 1,
        draft: Draft {
            brief: "海边灯塔".into(),
            ..first.draft
        },
    };
    let edited = project(db.execute(save.clone()).unwrap());
    assert!(db.execute(save).is_err());
    let db = Catalog::new(tmp.path());
    assert_eq!(
        project(db.execute(Action::Open { id: id.clone() }).unwrap()),
        edited
    );
    let toggle = |revision, archived| Action::Archive {
        id: id.clone(),
        revision,
        archived,
    };
    assert!(
        project(db.execute(toggle(2, true)).unwrap())
            .summary
            .archived
    );
    assert!(
        db.execute(Action::Save {
            id: id.clone(),
            revision: 3,
            draft: edited.draft.clone()
        })
        .is_err()
    );
    assert_eq!(
        project(db.execute(toggle(3, false)).unwrap()).draft,
        edited.draft
    );
    let Reply::Library(list) = db.execute(Action::List).unwrap() else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].revision, 4);
}

#[test]
fn a_corrupt_project_does_not_hide_other_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Catalog::new(tmp.path());
    let create = |title: &str| {
        project(
            db.execute(Action::Create {
                draft: Draft {
                    title: title.into(),
                    seconds: 30,
                    ..Default::default()
                },
            })
            .unwrap(),
        )
    };
    let valid = create("正常工程");
    let id = create("损坏工程").summary.id;
    let path = tmp.path().join("video-projects").join(format!("{id}.json"));
    std::fs::write(&path, "{").unwrap();
    let Reply::PartialLibrary { items, unreadable } = db.execute(Action::List).unwrap() else {
        panic!("expected a warning about the unreadable project");
    };
    assert_eq!(items, std::slice::from_ref(&valid.summary));
    assert_eq!(unreadable, std::slice::from_ref(&id));
    assert_eq!(
        project(
            db.execute(Action::Open {
                id: valid.summary.id.clone()
            })
            .unwrap()
        ),
        valid
    );
    assert!(db.execute(Action::Open { id }).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{");
}

#[test]
fn rejects_paths_and_invalid_input() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Catalog::new(tmp.path());
    assert!(
        db.execute(Action::Open {
            id: "../library".into()
        })
        .is_err()
    );
    for (title, seconds) in [(" ", 30), ("ok", 0), ("ok", 3601)] {
        assert!(
            db.execute(Action::Create {
                draft: Draft {
                    title: title.into(),
                    seconds,
                    ..Default::default()
                }
            })
            .is_err()
        );
    }
}
