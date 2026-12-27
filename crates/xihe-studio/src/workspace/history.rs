//! Read legacy archives once and install a verified SQLite workspace.

use super::*;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};
use xihe_sqlite::{
    Store,
    library::{Delivery, LibraryStore, RoomChange, RoomHeader},
};

impl LibraryFile {
    pub(super) fn load_rooms(&mut self, db: &Store) -> Result<()> {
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

const DATABASE: &str = "library.sqlite";
const MARKER: &str = ".library-sqlite-v1";

fn message(e: impl std::fmt::Display) -> String {
    format!("资料库操作失败，{e}")
}

pub(super) trait LibraryConfig {
    fn configuration(&self) -> Self;
}

impl LibraryConfig for Library {
    // Configuration writes and snapshots must not copy hidden transcripts.
    fn configuration(&self) -> Self {
        Self {
            background: self.background,
            agents: self.agents.clone(),
            models: self.models.clone(),
            desks: self.desks.clone(),
            addons: self.addons.clone(),
            versions: self.versions.clone(),
            evolution: self.evolution.clone(),
            rooms: vec![],
        }
    }
}

pub(super) trait ConversationEdit {
    fn draft(&self, request: &Request) -> Self;
    fn reuse_transcripts(&mut self, previous: &mut Self);
}

impl ConversationEdit for Library {
    // Prepare only the transcripts an edit can change. Keep the remaining
    // rooms as headers until the transaction commits.
    fn draft(&self, request: &Request) -> Self {
        let mut data = self.configuration();
        for room in &self.rooms {
            let edited = match request {
                Request::RateSkill { room: id, .. } | Request::Review { room: id, .. } => {
                    room.id == *id
                }
                Request::Learning {
                    agent,
                    action: LearningAction::Clear | LearningAction::Rollback,
                } => room.agent == *agent,
                _ => false,
            };
            data.rooms
                .push(if edited { room.clone() } else { summary(room) });
        }
        data
    }

    fn reuse_transcripts(&mut self, previous: &mut Self) {
        // The only possible change to the list here is deletion. Retained
        // rooms keep their relative order.
        let mut previous = previous.rooms.iter_mut();
        for room in &mut self.rooms {
            if let Some(old) = previous.find(|r| r.id == room.id)
                && room.turns.is_empty()
            {
                room.turns = std::mem::take(&mut old.turns);
                room.last_sent_at = old.last_sent_at;
                room.last_mode = old.last_mode;
            }
        }
    }
}

fn summary(room: &Room) -> Room {
    Room {
        id: room.id.clone(),
        agent: room.agent.clone(),
        title: room.title.clone(),
        last_sent_at: room.last_sent_at(),
        last_mode: room.last_mode(),
        task: room.task.clone(),
        turns: vec![],
    }
}

impl LibraryFile {
    fn configuration(&self, separate: bool) -> Result<Value> {
        let mut manifest = Self {
            data: self.data.configuration(),
            learning: self.learning.clone(),
            extension_grants: self.extension_grants.clone(),
            pinned_schedules: self.pinned_schedules,
            previous_addons: self.previous_addons.clone(),
            room_refs: vec![],
        };
        if separate {
            manifest.separate_grants();
        }
        serde_json::to_value(manifest).map_err(message)
    }

    fn write(
        &self,
        db: &mut LibraryStore,
        previous: Option<&Library>,
        edit: Option<(&str, usize)>,
        delivery: Option<&Delivery<'_>>,
        importing: bool,
    ) -> Result<()> {
        let counts = db.counts();
        let mut retained = HashSet::new();
        let old: HashMap<_, _> = previous
            .into_iter()
            .flat_map(|data| &data.rooms)
            .map(|r| (r.id.as_str(), r))
            .collect();
        let mut changes = Vec::new();
        for room in &self.data.rooms {
            let id = room.id.as_str();
            if !retained.insert(id) || id.is_empty() {
                return Err("会话 ID 冲突".into());
            }
            let count = counts.get(id).copied();
            let header = if count.is_none() {
                Some(RoomHeader {
                    agent: &room.agent,
                    title: &room.title,
                    task: room.task.as_ref().map(|t| json!(t)),
                })
            } else {
                None
            };
            let mut turns = Vec::new();
            let start = count.unwrap_or(0);
            // An unloaded room has no in-memory turns. Only explicit deletion
            // can remove a persisted transcript.
            if !room.turns.is_empty() {
                if room.turns.len() < start {
                    return Err("会话版本不匹配".into());
                }
                if let Some(before) = old.get(id) {
                    for (i, (a, b)) in before.turns.iter().zip(&room.turns).take(start).enumerate()
                    {
                        if a != b {
                            turns.push((i, serde_json::to_value(b).map_err(message)?));
                        }
                    }
                } else if let Some((key, i)) = edit
                    && key == id
                    && i < start
                {
                    turns.push((i, serde_json::to_value(&room.turns[i]).map_err(message)?));
                }
                for (i, t) in room.turns.iter().enumerate().skip(start) {
                    turns.push((i, serde_json::to_value(t).map_err(message)?));
                }
            }
            if header.is_some() || !turns.is_empty() {
                changes.push(RoomChange { id, header, turns });
            }
        }
        let removed = counts
            .keys()
            .map(String::as_str)
            .filter(|id| !retained.contains(id))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        db.save(
            self.configuration(!importing)?,
            &changes,
            &removed.iter().map(String::as_str).collect::<Vec<_>>(),
            delivery,
        )
        .map_err(message)
    }

    fn read(db: &LibraryStore, full: bool) -> Result<Self> {
        let mut saved: Self =
            serde_json::from_value(db.configuration().map_err(message)?).map_err(message)?;
        saved.data.rooms = db
            .summaries()
            .map_err(message)?
            .into_iter()
            .map(|v| serde_json::from_value(v).map_err(message))
            .collect::<Result<_>>()?;
        load(db, &mut saved.data.rooms, |i, r| {
            full || i < 50 || r.task.is_some()
        })?;
        Ok(saved)
    }
}

fn load(
    db: &LibraryStore,
    rooms: &mut [Room],
    include: impl Fn(usize, &Room) -> bool,
) -> Result<()> {
    let indices = rooms
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            r.turns.is_empty() && include(*i, r) && db.counts().get(&r.id).is_some_and(|n| *n > 0)
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    for batch in indices.chunks(50) {
        let ids = batch
            .iter()
            .map(|i| rooms[*i].id.as_str())
            .collect::<Vec<_>>();
        let mut turns = db.transcripts(&ids).map_err(message)?;
        for &i in batch.iter() {
            let row = &mut rooms[i];
            row.turns = turns
                .remove(&row.id)
                .ok_or("会话正文缺失")?
                .into_iter()
                .map(|v| serde_json::from_value(v).map_err(message))
                .collect::<Result<_>>()?;
            row.last_sent_at = None;
            row.last_mode = None;
        }
    }
    Ok(())
}

pub(super) fn read_existing(root: &Path) -> Result<Option<(LibraryStore, LibraryFile)>> {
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

pub(super) fn backup_legacy(root: &Path, saved: &LibraryFile) -> Result<()> {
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

pub(super) fn install(root: &Path, saved: &LibraryFile) -> Result<LibraryStore> {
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

pub(super) fn export(root: &Path) -> Result<LibraryFile> {
    let path = root.join(DATABASE);
    if path.is_symlink() {
        return Err("资料库路径无效".into());
    }
    let db = LibraryStore::read_only(&path).map_err(message)?;
    db.verify().map_err(message)?;
    LibraryFile::read(&db, true)
}

impl Workspace {
    pub(super) fn library(&self) -> Result<MutexGuard<'_, LibraryStore>> {
        self.library.lock().map_err(|_| "资料库不可用".into())
    }

    pub(super) fn store(&self, saved: &LibraryFile) -> Result<()> {
        self.persist(saved, None, None, None)
    }

    pub(super) fn persist(
        &self,
        saved: &LibraryFile,
        old: Option<&Library>,
        edit: Option<(&str, usize)>,
        delivery: Option<&Delivery<'_>>,
    ) -> Result<()> {
        if !self.root.join(DATABASE).is_file() {
            return Err("资料库已移除".into());
        }
        let mut db = self.library()?;
        saved.write(&mut db, old, edit, delivery, false)?;
        self.changed();
        Ok(())
    }

    pub(super) fn hydrate(&self, state: &mut State, id: &str) -> Result<()> {
        let db = self.library()?;
        load(&db, &mut state.saved.data.rooms, |_, r| r.id == id)
    }

    pub(super) fn hydrate_agent(&self, state: &mut State, agent: &str) -> Result<()> {
        let db = self.library()?;
        load(&db, &mut state.saved.data.rooms, |_, r| r.agent == agent)
    }

    pub(super) fn page(&self, rooms: &[Room], ids: &[String]) -> Result<Vec<Room>> {
        let mut page = rooms
            .iter()
            .filter(|r| ids.contains(&r.id))
            .cloned()
            .collect::<Vec<_>>();
        let db = self.library()?;
        load(&db, &mut page, |_, _| true)?;
        Ok(page)
    }

    pub(super) fn visible(&self, saved: &Library) -> Result<(Library, Vec<String>)> {
        let db = self.library()?;
        let mut data = saved.configuration();
        let mut archived = Vec::new();
        for (i, room) in saved.rooms.iter().enumerate() {
            if i < 50 || room.task.is_some() {
                data.rooms.push(room.clone());
            } else {
                if db.counts().get(&room.id).is_some_and(|n| *n > 0) {
                    archived.push(room.id.clone());
                }
                data.rooms.push(summary(room));
            }
        }
        load(&db, &mut data.rooms, |i, r| i < 50 || r.task.is_some())?;
        Ok((data, archived))
    }

    pub(super) fn first_turn(&self, id: &str) -> Result<Option<Turn>> {
        self.library()?
            .first_turn(id)
            .map_err(message)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(message)
    }
}

#[cfg(test)]
impl Workspace {
    pub(crate) fn persisted(&self) -> Value {
        serde_json::to_value(export(&self.root).unwrap()).unwrap()
    }
    // Simulate upgrading an installation that only has a v1 manifest.
    pub(crate) fn stage_legacy(root: &Path) {
        for name in [DATABASE, MARKER] {
            fs::rename(root.join(name), root.join(format!("fixture-{name}"))).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
