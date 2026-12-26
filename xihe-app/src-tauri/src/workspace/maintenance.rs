//! Offline, portable workspace snapshots. Never open a second board connection while Xihe owns it.
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};
type Files = BTreeMap<PathBuf, String>;
type Outcome<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn copy_tree(root: &Path, target: &Path, name: &Path, files: &mut Files) -> Outcome<()> {
    let from = root.join(name);
    let to = target.join(name);
    let info = fs::symlink_metadata(&from)?;
    if info.is_dir() {
        fs::create_dir(to)?;
        for child in fs::read_dir(from)? {
            copy_tree(root, target, &name.join(child?.file_name()), files)?;
        }
    } else if info.is_file() {
        fs::copy(&from, &to)?;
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
    for folder in ["agents", "packages", "boards"] {
        if root.join(folder).try_exists()? {
            copy_tree(&root, out, Path::new(folder), &mut files)?;
        }
    }
    let name = Path::new("library.json");
    if !fs::symlink_metadata(root.join(name))?.is_file() {
        return Err("资料库无效".into());
    }
    let raw = fs::read(root.join(name))?;
    if restore {
        files.insert(name.into(), format!("{:x}", Sha256::digest(&raw)));
        let expected: Files = serde_json::from_slice(&fs::read(root.join("xihe-backup-v1.json"))?)?;
        if files != expected {
            return Err("备份内容与清单不一致".into());
        }
    }
    let mut snapshot = LibraryFile::decode(&raw)?;
    if !snapshot.room_refs.is_empty() {
        if restore {
            return Err("备份缺少会话正文".into());
        }
        let db = rusqlite::Connection::open_with_flags(
            root.join("dispatch.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        snapshot.load_rooms(&db)?;
    }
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
        let mut board = rusqlite::Connection::open(out.join(file))?;
        let state: String = board.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if state != "ok" {
            return Err("看板校验失败".into());
        }
        if restore {
            let tx = board.transaction()?;
            tx.execute_batch(
                "UPDATE goals SET paused=1;
                UPDATE tasks SET state='blocked',revision=revision+1 WHERE state='waiting';",
            )?;
            // Older backups predate private acceptance criteria. Do not require a
            // model credential or a later board open to discard blocked answers.
            let has_quality: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='quality')",
                [],
                |r| r.get(0),
            )?;
            if has_quality {
                tx.execute("DELETE FROM quality WHERE task IN (SELECT id FROM tasks WHERE state='blocked')",[])?;
            }
            tx.commit()?;
        }
    }
    fs::write(out.join(name), serde_json::to_vec(&snapshot)?)?;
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

pub fn maintain(source: PathBuf, target: PathBuf, restore: bool) -> Result<()> {
    transfer(&source, &target, restore).map_err(|e| e.to_string())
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
        let db = rusqlite::Connection::open(boards.join(name)).unwrap();
        db.execute_batch(
            "CREATE TABLE goals(paused INTEGER);
            CREATE TABLE tasks(id TEXT,state TEXT,revision INTEGER);
            INSERT INTO tasks VALUES ('child','waiting',1),('parent','suspended',2);",
        )
        .unwrap();
        if name == "new.sqlite" {
            db.execute_batch(
                "CREATE TABLE quality(task TEXT,answer TEXT);
                INSERT INTO quality VALUES ('child','secret'),('parent','needed');",
            )
            .unwrap();
        }
    }
    let backup = dir.path().join("backup");
    let dest = dir.path().join("dest");
    transfer(&source, &backup, false).unwrap();
    transfer(&backup, &dest, true).unwrap();
    let db = rusqlite::Connection::open(dest.join("boards/new.sqlite")).unwrap();
    let state: String = db
        .query_row("SELECT state FROM tasks WHERE id='child'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "blocked");
    let remaining: String = db
        .query_row("SELECT group_concat(answer) FROM quality", [], |r| r.get(0))
        .unwrap();
    assert_eq!(remaining, "needed");
}
