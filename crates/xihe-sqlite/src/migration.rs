//! A database may contain multiple independent modules, e.g. checkpoints
//! alongside the operation ledger. Migrations are serialized per file.
use crate::{Error, OptionalExtension, Result, Store, params};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

type Layout = HashMap<String, String>;

trait SchemaDigest {
    fn digest_lf(&self) -> Vec<u8>;
    fn matches_digest(&self, saved: &[u8]) -> bool;
}

impl SchemaDigest for str {
    fn digest_lf(&self) -> Vec<u8> {
        Sha256::digest(self.replace("\r\n", "\n")).to_vec()
    }

    fn matches_digest(&self, saved: &[u8]) -> bool {
        // Older builds hashed the literal checkout, including CRLF on Windows.
        // Accept that spelling when opening backups without modifying them.
        self.digest_lf() == saved
            || Sha256::digest(self.replace("\r\n", "\n").replace('\n', "\r\n")).as_slice() == saved
    }
}

// Ask SQLite itself for the expected column order, affinities and primary
// keys. Legacy schemas may lack newer tables or NOT NULL annotations.
fn layout(db: &Store) -> Result<Layout> {
    let query="SELECT m.name, group_concat(p.name || ':' || upper(p.type) || ':' || p.pk, ',' ORDER BY p.cid)
        FROM sqlite_schema m JOIN pragma_table_info(m.name) p
        WHERE m.type='table' AND m.name NOT LIKE 'sqlite_%' AND m.name!='xihe_schema'
        GROUP BY m.name";
    db.read(query, &[])?
        .into_iter()
        .map(|r| Ok((r.get(0)?, r.get(1)?)))
        .collect()
}

fn reference(schema: &'static str) -> Result<Arc<Layout>> {
    static LAYOUTS: OnceLock<Mutex<HashMap<&'static str, Arc<Layout>>>> = OnceLock::new();
    let mut layouts = LAYOUTS
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| Error::Closed)?;
    if let Some(cached) = layouts.get(schema) {
        return Ok(cached.clone());
    }
    let sample = Store::open_in_memory()?;
    sample.script(schema)?;
    let expected = Arc::new(layout(&sample)?);
    layouts.insert(schema, expected.clone());
    Ok(expected)
}

fn validate(db: &Store, schema: &'static str, registered: bool) -> Result<()> {
    let actual = layout(db)?;
    let expected = reference(schema)?;
    let mut matched = false;
    for (name, columns) in expected.iter() {
        match actual.get(name) {
            Some(found) if found == columns => matched = true,
            None if !registered => (),
            _ => return Err(Error::Schema),
        }
    }
    if !matched && !actual.is_empty() {
        // A physical ECS database can be shared by independent stores.
        let shared: bool = db.one("SELECT EXISTS(SELECT 1 FROM xihe_schema)", &[], |r| {
            r.get(0)
        })?;
        if !shared
            && !actual.keys().any(|name| {
                matches!(
                    name.as_str(),
                    "xihe_checkpoints" | "xihe_jobs" | "operations" | "recall_items"
                )
            })
        {
            return Err(Error::Schema);
        }
    }
    Ok(())
}

impl Store {
    pub(crate) fn migrate(
        &self,
        module: &'static str,
        options: &'static str,
        schema: &'static str,
        recovery: &'static str,
    ) -> Result<()> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        if !options.is_empty() {
            self.script(options)?;
        }
        let tx = if options.contains("locking_mode=EXCLUSIVE") {
            self.begin("BEGIN EXCLUSIVE")?
        } else {
            self.immediate()?
        };
        tx.script(
            "CREATE TABLE IF NOT EXISTS xihe_schema (
            module TEXT PRIMARY KEY, version INTEGER NOT NULL, digest BLOB NOT NULL
        )",
        )?;
        let previous: Option<(i64, Vec<u8>)> = tx
            .one(
                "SELECT version,digest FROM xihe_schema WHERE module=?",
                &params![module],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        validate(&tx, schema, previous.is_some())?;
        match previous {
            None => {
                tx.script(schema)?;
                tx.write(
                    "INSERT INTO xihe_schema VALUES(?,1,?)",
                    &params![module, schema.digest_lf()],
                )?;
            }
            Some((1, saved)) if schema.matches_digest(&saved) => {}
            _ => return Err(Error::Schema),
        }
        if !recovery.is_empty() {
            tx.script(recovery)?;
        }
        tx.commit()
    }
}

impl Store {
    pub(crate) fn verify_schema(&self, module: &str, schema: &'static str) -> Result<()> {
        let (version, digest): (i64, Vec<u8>) = self.one(
            "SELECT version,digest FROM xihe_schema WHERE module=?",
            &params![module],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if version != 1 || !schema.matches_digest(&digest) {
            return Err(Error::Schema);
        }
        validate(self, schema, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CheckpointStore, DeskStore, DevicesStore, HostStore, OperationsStore, WorkbenchStore,
    };

    #[test]
    fn migration_and_read_only_verification_accept_both_checkout_styles() -> Result<()> {
        const LF: &str = "CREATE TABLE sample (\n id INTEGER PRIMARY KEY\n);\n";
        const CRLF: &str = "CREATE TABLE sample (\r\n id INTEGER PRIMARY KEY\r\n);\r\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.db");
        let db = Store::open(&path)?;
        db.migrate("sample", "", CRLF, "")?;
        let saved: Vec<u8> = db.one("SELECT digest FROM xihe_schema", &[], |r| r.get(0))?;
        assert_eq!(saved, Sha256::digest(LF).to_vec());
        db.migrate("sample", "", LF, "")?;
        db.verify_schema("sample", CRLF)?;
        db.write(
            "UPDATE xihe_schema SET digest=?",
            &params![Sha256::digest(CRLF).to_vec()],
        )?;
        Store::read_only(&path)?.verify_schema("sample", LF)?;
        db.migrate("sample", "", LF, "")?;
        let modified = "CREATE TABLE sample (\n id INTEGER PRIMARY KEY\n);\n-- different";
        assert!(matches!(
            db.verify_schema("sample", modified),
            Err(Error::Schema)
        ));
        assert!(matches!(
            db.migrate("sample", "", modified, ""),
            Err(Error::Schema)
        ));
        Ok(())
    }

    #[test]
    fn old_routing_rows_survive_baselining_and_reopening() -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("routing.db");
        let db = Store::open(&path)?;
        db.script("CREATE TABLE scores(route BLOB,difficulty INTEGER,attempts INTEGER,hits INTEGER,seconds REAL,cost REAL,PRIMARY KEY(route,difficulty));
            INSERT INTO scores VALUES(x'ff',1,4,3,1.5,NULL)")?;
        db.init_routing()?;
        db.record_score(params![[255u8], 1, 1, 1.5, None::<f64>])?;
        drop(db);
        let reader = Store::read_only(&path)?;
        let (attempts, hits, _, _) = reader.route_score(params![[255u8], 1])?;
        assert_eq!((attempts, hits), (5, 4));
        assert!(reader.init_routing().is_err());
        Ok(())
    }

    #[test]
    fn bad_layout_or_future_version_is_rejected_before_recovery() -> Result<()> {
        let db = Store::open_in_memory()?;
        db.script("CREATE TABLE tasks(id TEXT)")?;
        assert!(matches!(db.init_board(), Err(Error::Schema)));
        assert_eq!(layout(&db)?.len(), 1);
        let db = Store::open_in_memory()?;
        db.init_devices()?;
        db.script("UPDATE xihe_schema SET version=99")?;
        assert!(matches!(db.init_devices(), Err(Error::Schema)));
        db.script("UPDATE xihe_schema SET version=1,digest=x'00'")?;
        assert!(matches!(db.init_devices(), Err(Error::Schema)));
        Ok(())
    }

    #[test]
    fn modules_can_share_a_file_and_rollback_failed_writes() -> Result<()> {
        let db = Store::open_in_memory()?;
        db.init_operations()?;
        db.init_checkpoint()?;
        db.init_operations()?;
        db.init_checkpoint()?;
        {
            let tx = db.immediate()?;
            tx.configure_operations(params![10, 5])?;
        }
        assert!(matches!(
            db.check_policy(params![10, 5]),
            Err(Error::NotFound)
        ));
        Ok(())
    }

    #[test]
    fn board_and_workbench_keep_their_exclusive_connections_until_drop() -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        for (file, board) in [("desk", true), ("workbench", false)] {
            let path = dir.path().join(file);
            let owner = Store::open_board(&path)?;
            if board {
                owner.init_board()?;
            } else {
                owner.init_workbench()?;
            }
            let second = Store::open_board(&path)?;
            assert!(matches!(second.immediate(), Err(Error::Busy)));
            drop(owner);
            second.immediate()?.commit()?;
        }
        Ok(())
    }
}
