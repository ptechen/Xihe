//! Offline, portable workspace snapshots. Never open a second board connection while Xihe owns it.
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};
use xihe_sqlite::MaintenanceStore as _;
type Files = BTreeMap<PathBuf, String>;
type Outcome<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Older v1 readers reject unknown tool states but ignore extra library fields.
// Keep the exact outcomes for newer readers without duplicating transcripts.
#[derive(Serialize, Deserialize)]
struct Backup {
    #[serde(flatten)]
    library: LibraryFile,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    delegation_states: Vec<DelegationState>,
}

#[derive(Serialize, Deserialize)]
struct DelegationState {
    room: usize,
    turn: usize,
    event: usize,
    state: ToolState,
}

fn v1_tool_state(state: ToolState) -> Option<ToolState> {
    match state {
        // An interrupted branch may already have written files. Only a
        // blocked repeat is known to have done no work.
        ToolState::Interrupted => Some(ToolState::Unknown),
        ToolState::Skipped => Some(ToolState::Refused),
        _ => None,
    }
}

impl Backup {
    fn new(mut library: LibraryFile) -> Self {
        let mut delegation_states = vec![];
        for (room, r) in library.data.rooms.iter_mut().enumerate() {
            for (turn, t) in r.turns.iter_mut().enumerate() {
                for (event, entry) in t.trace.iter_mut().enumerate() {
                    if let RunEvent::Tool { state, .. } = entry
                        && let Some(legacy) = v1_tool_state(*state)
                    {
                        delegation_states.push(DelegationState {
                            room,
                            turn,
                            event,
                            state: *state,
                        });
                        *state = legacy;
                    }
                }
            }
        }
        Self {
            library,
            delegation_states,
        }
    }

    fn into_library(mut self) -> LibraryFile {
        for saved in self.delegation_states {
            if let Some(RunEvent::Tool { state, .. }) = self
                .library
                .data
                .rooms
                .get_mut(saved.room)
                .and_then(|r| r.turns.get_mut(saved.turn))
                .and_then(|t| t.trace.get_mut(saved.event))
                && v1_tool_state(saved.state) == Some(*state)
            {
                *state = saved.state;
            }
        }
        self.library
    }
}

impl LibraryFile {
    pub(super) fn decode(raw: &[u8]) -> serde_json::Result<Self> {
        if let Ok(backup) = serde_json::from_slice::<Backup>(raw) {
            return Ok(backup.into_library());
        }
        // Only the old layout needs conversion. Leave its samples and releases
        // in the original directory, outside the current model's LoRA store.
        let mut doc: Value = serde_json::from_slice(raw)?;
        if let Some(configs) = doc.get_mut("evolution").and_then(Value::as_object_mut) {
            configs.retain(|_, config| {
                !(config["teacher"].is_string()
                    && (config["student"].is_string() || config["target"].is_string()))
            });
        }
        serde_json::from_value::<Backup>(doc).map(Backup::into_library)
    }
}

fn copy_tree(
    root: &Path,
    target: &Path,
    name: &Path,
    files: &mut Files,
    restore: bool,
) -> Outcome<()> {
    let from = root.join(name);
    let to = target.join(name);
    let info = fs::symlink_metadata(&from)?;
    if info.is_dir() {
        fs::create_dir(to)?;
        for child in fs::read_dir(from)? {
            copy_tree(root, target, &name.join(child?.file_name()), files, restore)?;
        }
    } else if info.is_file() {
        if !restore
            && name.parent() == Some(Path::new("boards"))
            && name.extension().is_some_and(|v| v == "sqlite")
        {
            xihe_sqlite::Store::read_only(&from)?.backup_to(&to)?;
        } else if !restore
            && name.parent() == Some(Path::new("boards"))
            && name.extension().is_some_and(|v| {
                matches!(
                    v.to_str(),
                    Some("sqlite-wal" | "sqlite-shm" | "sqlite-journal")
                )
            })
        {
            // The snapshot includes committed changes. Never replay its source journal.
            return Ok(());
        } else {
            fs::copy(&from, &to)?;
        }
        files.insert(name.into(), digest(&to)?);
    } else {
        return Err("不支持符号链接和特殊文件".into());
    }
    Ok(())
}

fn digest(path: &Path) -> Outcome<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn transfer(source: &Path, target: &Path, restore: bool) -> Outcome<()> {
    if !target.is_absolute() || target.try_exists()? || target.is_symlink() {
        return Err("目标必须是一个不存在的绝对路径".into());
    }
    let root = source.canonicalize()?;
    let parent = target.parent().ok_or("目标路径无效")?.canonicalize()?;
    if parent.starts_with(&root) {
        return Err("请将目标放在源目录之外".into());
    }
    let lock = if restore {
        None
    } else {
        let file = fs::File::options()
            .read(true)
            .write(true)
            .open(root.join(".workspace.lock"))?;
        file.try_lock().map_err(|_| "请先退出桌面和后台")?;
        Some(file)
    };
    let stage = tempfile::tempdir_in(parent)?;
    let out = stage.path();
    let mut files = Files::new();
    for folder in [
        "agents",
        "packages",
        "boards",
        "artifacts",
        "video-projects",
    ] {
        if root.join(folder).try_exists()? {
            copy_tree(&root, out, Path::new(folder), &mut files, restore)?;
        }
    }
    let name = Path::new("library.json");
    let mut snapshot = if !restore
        && (root.join("library.sqlite").try_exists()?
            || root.join(".library-sqlite-v1").try_exists()?)
    {
        history::export(&root)?
    } else {
        if !fs::symlink_metadata(root.join(name))?.is_file() {
            return Err("资料库无效".into());
        }
        let raw = fs::read(root.join(name))?;
        if restore {
            files.insert(name.into(), format!("{:x}", Sha256::digest(&raw)));
            let expected: Files =
                serde_json::from_slice(&fs::read(root.join("xihe-backup-v1.json"))?)?;
            if files != expected {
                return Err("备份内容与清单不一致".into());
            }
        }
        let mut snapshot = LibraryFile::decode(&raw)?;
        if !snapshot.room_refs.is_empty() {
            if restore {
                return Err("备份缺少会话正文".into());
            }
            let db = xihe_sqlite::Store::read_only(root.join("dispatch.sqlite"))?;
            snapshot.load_rooms(&db)?;
        }
        snapshot
    };
    if restore {
        let data = &mut snapshot.data;
        data.background = false;
        for agent in &mut data.agents {
            agent.addons.clear()
        }
        skills::pause_restored(out)?;
        for config in data.evolution.values_mut() {
            config.enabled = false
        }
        for desk in &mut data.desks {
            desk.connections = Connections::default();
            for task in &mut desk.schedules {
                task.enabled = false;
                task.destination.clear();
                task.plan.deliver = false;
                task.status = "已暂停".into();
            }
        }
    }
    for file in files.keys().filter(|p| {
        p.parent() == Some(Path::new("boards")) && p.extension().is_some_and(|v| v == "sqlite")
    }) {
        let board = xihe_sqlite::Store::open(out.join(file))?;
        let state: String = board.integrity_check([])?;
        if state != "ok" {
            return Err("看板校验失败".into());
        }
        if restore {
            board.pause_restored_board()?;
        }
    }
    let bytes = if restore {
        serde_json::to_vec(&snapshot)?
    } else {
        serde_json::to_vec(&Backup::new(snapshot))?
    };
    fs::write(out.join(name), bytes)?;
    if !restore {
        files.insert(name.into(), digest(&out.join(name))?);
        fs::write(
            out.join("xihe-backup-v1.json"),
            serde_json::to_vec_pretty(&files)?,
        )?;
    }
    if target.try_exists()? {
        return Err("目标已存在".into());
    }
    fs::rename(out, target)?;
    drop(lock);
    Ok(())
}

/// Export or restore a studio into a new directory, without serving concurrent requests.
pub fn maintain(source: PathBuf, target: PathBuf, restore: bool) -> Result<()> {
    transfer(&source, &target, restore).map_err(|e| e.to_string())
}

#[test]
fn v1_readers_can_decode_delegations_and_current_restores_keep_exact_outcomes() {
    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "snake_case")]
    enum V1ToolState {
        Waiting,
        Running,
        Completed,
        Failed,
        Refused,
        Unavailable,
        Disconnected,
        Expired,
        Cancelled,
        Unknown,
    }

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let backup = dir.path().join("backup");
    let dest = dir.path().join("dest");
    let host = Workspace::open(source.clone()).unwrap();
    let mut saved = host.lock().unwrap().saved.clone();
    let trace = [
        ToolState::Interrupted,
        ToolState::Completed,
        ToolState::Skipped,
        ToolState::Unknown,
        ToolState::Refused,
    ]
    .map(|state| RunEvent::Tool {
        name: "delegate_tasks".into(),
        branch: None,
        state,
        reused_approval: false,
        issue: None,
    });
    saved.data.rooms.push(Room {
        id: "team".into(),
        agent: "main".into(),
        turns: vec![
            Turn::default(),
            Turn {
                trace: trace.to_vec(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    host.store(&saved).unwrap();
    drop(host);
    transfer(&source, &backup, false).unwrap();
    let doc: Value =
        serde_json::from_slice(&fs::read(backup.join("library.json")).unwrap()).unwrap();
    let states = doc["rooms"][0]["turns"][1]["trace"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| serde_json::from_value::<V1ToolState>(e["state"].clone()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        states,
        [
            V1ToolState::Unknown,
            V1ToolState::Completed,
            V1ToolState::Refused,
            V1ToolState::Unknown,
            V1ToolState::Refused
        ]
    );
    transfer(&backup, &dest, true).unwrap();
    let restored = Workspace::open(dest).unwrap();
    assert_eq!(restored.lock().unwrap().saved.data.rooms, saved.data.rooms);
}

#[test]
fn backup_restores_video_projects_and_referenced_artifacts_and_checks_both() {
    use crate::artifacts::{ArtifactStorage, Store};
    use xihe_video::{Catalog, Projects};

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("studio");
    let backup = dir.path().join("backup");
    let dest = dir.path().join("restored");
    let host = Workspace::open(source.clone()).unwrap();
    let video::Reply::Project(project) = Catalog::new(&source)
        .execute(video::Action::Create {
            draft: video::Draft {
                title: "灯塔".into(),
                brief: "海边".into(),
                seconds: 20,
                ..Default::default()
            },
        })
        .unwrap()
    else {
        panic!("missing project")
    };
    let text = "a".repeat(70_000);
    let item = Store::new(&source, "room")
        .put("result.txt", text.as_bytes())
        .unwrap();
    let mut saved = host.lock().unwrap().saved.clone();
    saved.data.rooms.push(Room {
        id: "room".into(),
        agent: "main".into(),
        turns: vec![Turn {
            consulted: vec![
                serde_json::from_value(json!({
                    "name":"writer", "assignment":"draft", "reply":"",
                    "status":"completed", "result_ref":item
                }))
                .unwrap(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    });
    host.store(&saved).unwrap();
    drop(host);

    transfer(&source, &backup, false).unwrap();
    transfer(&backup, &dest, true).unwrap();
    let restored = Workspace::open(dest.clone()).unwrap();
    let room = &restored.lock().unwrap().saved.data.rooms[0];
    let reference = room.turns[0].consulted[0].result_ref.as_ref().unwrap();
    let (metadata, file) = Store::new(&dest, &room.id).open(&reference.id).unwrap();
    assert_eq!(metadata, item);
    assert_eq!(std::io::read_to_string(file).unwrap(), text);
    let reopened = Catalog::new(&dest)
        .execute(video::Action::Open {
            id: project.summary.id.clone(),
        })
        .unwrap();
    assert!(matches!(reopened, video::Reply::Project(p) if p == project));

    let manifest: Files =
        serde_json::from_slice(&fs::read(backup.join("xihe-backup-v1.json")).unwrap()).unwrap();
    for path in [
        PathBuf::from("video-projects").join(format!("{}.json", project.summary.id)),
        manifest
            .keys()
            .find(|p| p.ends_with("content") && p.starts_with("artifacts"))
            .unwrap()
            .clone(),
    ] {
        assert!(manifest.contains_key(&path));
        fs::write(backup.join(&path), b"changed").unwrap();
        assert!(transfer(&backup, &dir.path().join("invalid"), true).is_err());
        fs::copy(source.join(&path), backup.join(&path)).unwrap();
    }
}

#[test]
fn verifies_history_and_excludes_identity() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let backup = dir.path().join("backup");
    let dest = dir.path().join("dest");
    let host = Workspace::open(source.clone()).unwrap();
    let mut data = host.lock().unwrap().saved.clone();
    data.data.background = true;
    data.data.rooms = (0..60)
        .map(|i| Room {
            id: i.to_string(),
            ..Default::default()
        })
        .collect();
    host.store(&data).unwrap();
    assert!(transfer(&source, &backup, false).is_err());
    drop(host);
    transfer(&source, &backup, false).unwrap();
    assert!(!backup.join("dispatch.sqlite").exists());
    transfer(&backup, &dest, true).unwrap();
    let restored = Workspace::open(dest).unwrap();
    assert_eq!(restored.lock().unwrap().saved.data.rooms, data.data.rooms);
    assert!(!restored.lock().unwrap().saved.data.background);
    fs::write(backup.join("library.json"), "{}").unwrap();
    assert!(transfer(&backup, &dir.path().join("invalid"), true).is_err());
}

#[test]
fn restored_blocked_tasks_drop_references_before_the_board_opens() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    drop(Workspace::open(source.clone()).unwrap());
    let boards = source.join("boards");
    fs::create_dir_all(&boards).unwrap();
    for name in ["old.sqlite", "new.sqlite"] {
        let db = xihe_sqlite::Store::open(boards.join(name)).unwrap();
        db.legacy_board().unwrap();
        if name == "new.sqlite" {
            db.seed_quality().unwrap();
        }
    }
    let backup = dir.path().join("backup");
    let dest = dir.path().join("dest");
    transfer(&source, &backup, false).unwrap();
    transfer(&backup, &dest, true).unwrap();
    let db = xihe_sqlite::Store::open(dest.join("boards/new.sqlite")).unwrap();
    let state: String = db.child_state([], |r| r.get(0)).unwrap();
    assert_eq!(state, "blocked");
    let remaining: String = db.quality_answers([], |r| r.get(0)).unwrap();
    assert_eq!(remaining, "needed");
}
