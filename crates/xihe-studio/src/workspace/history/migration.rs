//! Import a complete, verified archive without overwriting an existing library.
use super::*;
use sha2::{Digest, Sha256};
use xihe_sqlite::Store;
impl LibraryFile {
    pub(in crate::workspace) fn load_rooms(&mut self, db: &Store) -> Result<()> {
        if self.room_refs.is_empty() {
            return Ok(());
        }
        if !self.data.rooms.is_empty() {
            return Err("会话索引冲突".into());
        }

        for digest in &self.room_refs {
            let bytes: Vec<u8> = db
                .history_body(xihe_sqlite::params![digest])
                .map_err(|_| "会话库不完整，请恢复配套的 dispatch.sqlite")?;
            if format!("{:x}", Sha256::digest(&bytes)) != *digest {
                return Err("会话校验失败".into());
            }
            self.data
                .rooms
                .push(serde_json::from_slice(&bytes).map_err(|_| "会话数据损坏")?);
        }
        self.room_refs.clear();
        Ok(())
    }
}
pub(in crate::workspace) fn read_existing(
    root: &Path,
) -> Result<Option<(LibraryStore, LibraryFile)>> {
    let path = root.join(DATABASE);
    if path.is_symlink() || root.join(MARKER).is_symlink() {
        return Err("资料库路径无效".into());
    }
    if !path.try_exists().map_err(message)? {
        if root.join(MARKER).try_exists().map_err(message)? {
            return Err("资料库缺失，请从备份恢复".into());
        }
        return Ok(None);
    }
    let db = LibraryStore::open(&path).map_err(message)?;
    let data = LibraryFile::read(&db, false)?;
    mark(root)?;
    Ok(Some((db, data)))
}

fn mark(root: &Path) -> Result<()> {
    let path = root.join(MARKER);
    if !path.try_exists().map_err(message)? {
        let marker = fs::File::create_new(path).map_err(message)?;
        marker.sync_all().map_err(message)?;
    }
    Ok(())
}

pub(in crate::workspace) fn backup_legacy(root: &Path, saved: &LibraryFile) -> Result<()> {
    let dest = root.join("library.pre-sqlite.json");
    if dest.is_symlink() {
        return Err("资料库备份路径无效".into());
    }
    if dest.try_exists().map_err(message)? {
        let backup = LibraryFile::decode(&fs::read(&dest).map_err(message)?).map_err(message)?;
        if serde_json::to_value(&backup).map_err(message)?
            == serde_json::to_value(saved).map_err(message)?
        {
            return Ok(());
        }
        // A failed import may be retried with corrected legacy data.
    }
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(message)?;
    {
        let mut writer = std::io::BufWriter::new(&mut file);
        serde_json::to_writer(&mut writer, saved).map_err(message)?;
        writer.flush().map_err(message)?;
    }
    file.as_file().sync_all().map_err(message)?;
    let target = if dest.exists() {
        root.join(format!("library.pre-sqlite-{}.json", Uuid::new_v4()))
    } else {
        dest
    };
    file.persist_noclobber(target).map_err(message)?;
    Ok(())
}

pub(in crate::workspace) fn install(root: &Path, saved: &LibraryFile) -> Result<LibraryStore> {
    let temp = tempfile::NamedTempFile::new_in(root).map_err(message)?;
    {
        let mut db = LibraryStore::create(temp.path()).map_err(message)?;
        saved.write(&mut db, None, None, None, true)?;
    }
    {
        let db = LibraryStore::read_only(temp.path()).map_err(message)?;
        db.verify().map_err(message)?;
        let restored = LibraryFile::read(&db, true)?;
        if restored.data.rooms != saved.data.rooms
            || restored.configuration(false)? != saved.configuration(false)?
        {
            return Err("资料库转换校验失败，原文件已保留".into());
        }
    }
    temp.as_file().sync_all().map_err(message)?;
    let path = root.join(DATABASE);
    temp.persist_noclobber(&path).map_err(message)?;
    mark(root)?;
    LibraryStore::open(&path).map_err(message)
}

pub(in crate::workspace) fn export(root: &Path) -> Result<LibraryFile> {
    let path = root.join(DATABASE);
    if path.is_symlink() {
        return Err("资料库路径无效".into());
    }
    let db = LibraryStore::read_only(&path).map_err(message)?;
    db.verify().map_err(message)?;
    LibraryFile::read(&db, true)
}
