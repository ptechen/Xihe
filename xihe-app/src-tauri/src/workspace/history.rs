//! Commit immutable room bodies first. The atomically replaced manifest selects a complete generation.
use super::*;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

impl LibraryFile {
    pub(super) fn load_rooms(&mut self, db: &Connection) -> Result<()> {
        if self.room_refs.is_empty() {
            return Ok(());
        }
        if !self.data.rooms.is_empty() {
            return Err("会话索引冲突".into());
        }
        let mut q = db
            .prepare("SELECT data FROM history WHERE digest=?")
            .map_err(|e| e.to_string())?;
        for digest in &self.room_refs {
            let bytes: Vec<u8> = q
                .query_row([digest], |r| r.get(0))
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

impl Workspace {
    pub(super) fn stage_rooms(&self, library: &LibraryFile) -> Result<Option<LibraryFile>> {
        let rooms = &library.data.rooms;
        if rooms.len() <= 50 && rooms.iter().map(|r| r.turns.len()).sum::<usize>() <= 256 {
            return Ok(None);
        }
        // Retain the last self-contained legacy file before the first migration.
        let legacy = self.root.join("library.json");
        let backup = self.root.join("library.pre-history.json");
        if !backup.exists()
            && legacy.is_file()
            && self.query(|db| {
                db.query_row("SELECT NOT EXISTS(SELECT 1 FROM history)", [], |r| {
                    r.get::<_, bool>(0)
                })
            })?
        {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
            std::io::copy(
                &mut fs::File::open(legacy).map_err(|e| e.to_string())?,
                &mut tmp,
            )
            .map_err(|e| e.to_string())?;
            tmp.as_file().sync_all().map_err(|e| e.to_string())?;
            tmp.persist_noclobber(backup).map_err(|e| e.to_string())?;
        }
        let mut manifest = library.clone();
        let refs = &mut manifest.room_refs;
        self.query(|db| {
            let tx = db.unchecked_transaction()?;
            let mut exists = tx.prepare("SELECT EXISTS(SELECT 1 FROM history WHERE digest=?)")?;
            let mut insert = tx.prepare("INSERT INTO history VALUES(?,?)")?;
            for room in manifest.data.rooms.drain(..) {
                let bytes = serde_json::to_vec(&room)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                let digest = format!("{:x}", Sha256::digest(&bytes));
                if !exists.query_row([&digest], |r| r.get::<_, bool>(0))? {
                    insert.execute(params![digest, bytes])?;
                }
                refs.push(digest);
            }
            drop(exists);
            drop(insert);
            tx.commit()
        })?;
        Ok(Some(manifest))
    }
    pub(super) fn prune_rooms(&self, refs: &[String]) {
        // Recovery always uses the manifest. Failed garbage collection can safely wait.
        if let Err(e) = self.query(|db| {
            db.execute(
                "DELETE FROM history WHERE digest NOT IN (SELECT value FROM json_each(?))",
                [json!(refs).to_string()],
            )
        }) {
            eprintln!("{e}")
        }
    }
}
#[test]
fn rooms_roundtrip_and_prune() {
    let dir = tempfile::tempdir().unwrap();
    let host = Workspace::open(dir.path().into()).unwrap();
    let mut lib = LibraryFile::default();
    lib.data.rooms = (0..80)
        .map(|i| Room {
            id: i.to_string(),
            turns: vec![Turn {
                answer: format!("answer {i}"),
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    host.store(&lib).unwrap();
    let count = || {
        host.query(|db| db.query_row("SELECT count(*) FROM history", [], |r| r.get::<_, usize>(0)))
            .unwrap()
    };
    assert_eq!(count(), 80);
    lib.data.rooms.remove(3);
    host.store(&lib).unwrap();
    assert_eq!(count(), 79);
    drop(host);
    let again = Workspace::open(dir.path().into()).unwrap();
    assert_eq!(again.lock().unwrap().saved.data.rooms, lib.data.rooms);
}
