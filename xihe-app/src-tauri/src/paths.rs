//! Desktop defaults only. Explicit runtime, backup and smoke-test roots are independent.
use crate::Result;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(format!("工作室路径必须是普通目录，{}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn create_private(path: &Path) -> Result<()> {
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && directory(path)? => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn studio(home: &Path, app_data: &Path) -> Result<PathBuf> {
    // A previous attached runtime releases its lease after six idle seconds.
    resolve_studio(home, app_data, Duration::from_secs(8))
}

fn resolve_studio(home: &Path, app_data: &Path, wait: Duration) -> Result<PathBuf> {
    let base = home.join(".xihe");
    let root = base.join("studio");
    let old = app_data.join("studio");
    create_private(&base)?;
    // Concurrent first launches must not initialize an empty studio during a move.
    let guard = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(base.join(".migration.lock"))
        .map_err(|e| e.to_string())?;
    guard.lock().map_err(|e| e.to_string())?;
    if old == root || !directory(&old)? {
        create_private(&root)?;
        return Ok(root);
    }
    if directory(&root)? {
        return Err(format!(
            "新旧工作室同时存在，已停止自动迁移。请核对 {} 和 {}",
            root.display(),
            old.display()
        ));
    }
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(old.join(".workspace.lock"))
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err("请先退出旧版 Xihe 和后台服务，再重新打开以迁移工作室".into());
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.to_string()),
        }
    }
    // Windows cannot rename a directory containing our open lease file.
    // The outer migration guard still serializes launches. If an old runtime
    // reopens the lease first, Windows will refuse the move and we can retry.
    #[cfg(windows)]
    drop(lock);
    // Keep databases, WAL files, device identity and workspaces together. Never
    // fall back to a new, empty studio if the filesystem refuses an atomic move.
    fs::rename(&old, &root)
        .map_err(|e| format!("工作室迁移失败，原数据保留在 {}，{e}", old.display()))?;
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_workspace_stays_in_place_until_the_legacy_owner_exits() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let app = home.join("old");
        let old = app.join("studio");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("library.sqlite-wal"), b"pending").unwrap();
        let owner = fs::File::create(old.join(".workspace.lock")).unwrap();
        owner.lock().unwrap();
        let error = resolve_studio(home, &app, Duration::ZERO).unwrap_err();
        assert!(error.contains("请先退出旧版"), "{error}");
        assert!(!home.join(".xihe/studio").exists());
        assert_eq!(
            fs::read(old.join("library.sqlite-wal")).unwrap(),
            b"pending"
        );

        drop(owner);
        let root = studio(home, &app).unwrap();
        assert!(!old.exists());
        assert_eq!(
            fs::read(root.join("library.sqlite-wal")).unwrap(),
            b"pending"
        );
    }

    #[test]
    fn concurrent_launches_resolve_the_same_migrated_studio() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let app = home.join("old");
        let old = app.join("studio");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("library.json"), b"original").unwrap();
        let ready = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let launch = || {
                ready.wait();
                studio(home, &app).unwrap()
            };
            let first = scope.spawn(launch);
            let root = launch();
            assert_eq!(root, first.join().unwrap());
            assert_eq!(fs::read(root.join("library.json")).unwrap(), b"original");
        });
    }

    #[test]
    fn migration_moves_the_entire_studio_once_and_never_merges() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let app = home.join("old");
        let old = app.join("studio");
        fs::create_dir_all(old.join("agents/main")).unwrap();
        for file in [
            "library.json",
            "agents/main/AGENTS.md",
            "dispatch.sqlite",
            ".device-key",
        ] {
            fs::write(old.join(file), file).unwrap();
        }
        let root = studio(home, &app).unwrap();
        assert_eq!(root, home.join(".xihe/studio"));
        assert!(!old.exists());
        assert_eq!(studio(home, &app).unwrap(), root);
        for file in [
            "library.json",
            "agents/main/AGENTS.md",
            "dispatch.sqlite",
            ".device-key",
        ] {
            assert_eq!(fs::read_to_string(root.join(file)).unwrap(), file);
        }
        fs::create_dir(&old).unwrap();
        fs::write(old.join("library.json"), "unrelated").unwrap();
        assert!(studio(home, &app).is_err());
        assert_eq!(
            fs::read_to_string(root.join("library.json")).unwrap(),
            "library.json"
        );
        assert_eq!(
            fs::read_to_string(old.join("library.json")).unwrap(),
            "unrelated"
        );
    }

    #[test]
    fn clean_install_creates_private_studio() {
        let temp = tempfile::tempdir().unwrap();
        let root = studio(temp.path(), &temp.path().join("app")).unwrap();
        assert!(root.is_dir());
        #[cfg(unix)]
        for dir in [root.as_path(), root.parent().unwrap()] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir).unwrap().permissions().mode() & 0o077, 0);
        }
    }
}
