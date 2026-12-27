use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use xihe_video_protocol::{Action, Draft, Project, Reply, Summary};

/// Local project actions. A caller never chooses a filesystem path.
pub trait Projects {
    /// Apply one request; mutations require the version the editor actually read.
    fn execute(&self, action: Action) -> Result<Reply, String>;
}

/// One JSON file per project, atomically replaced under a per-studio writer lock.
pub struct Catalog {
    dir: PathBuf,
}

const LIMIT: u64 = 1024 * 1024;

impl Catalog {
    /// Studio is the trusted workspace root, not a model's file-tool directory.
    pub fn new(studio: &Path) -> Self {
        Self {
            dir: studio.join("video-projects"),
        }
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        let uuid = Uuid::parse_str(id).map_err(|_| "无效的视频工程 ID")?;
        if uuid.to_string() != id {
            return Err("无效的视频工程 ID".into());
        }
        Ok(self.dir.join(format!("{uuid}.json")))
    }

    fn read(&self, id: &str) -> Result<Project, String> {
        let path = self.path(id)?;
        let meta = path.symlink_metadata().map_err(|_| "找不到视频工程")?;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err("视频工程文件无效".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let p: Project = serde_json::from_reader(file.take(LIMIT + 1))
            .map_err(|e| format!("工程 {id} 无法读取，{e}"))?;
        if p.summary.id != id {
            return Err("视频工程 ID 不匹配".into());
        }
        Ok(p)
    }

    fn current(&self, id: &str, revision: u64) -> Result<Project, String> {
        let project = self.read(id)?;
        if project.summary.revision != revision {
            return Err("工程已在其他窗口修改，请重新打开".into());
        }
        Ok(project)
    }

    fn persist(&self, mut summary: Summary, mut draft: Draft) -> Result<Reply, String> {
        draft.title = draft.title.trim().into();
        if draft.title.is_empty()
            || draft.title.chars().count() > 100
            || draft.title.contains(char::is_control)
        {
            return Err("请输入 1 到 100 字的工程名称".into());
        }
        if !(1..=3600).contains(&draft.seconds) || draft.brief.chars().count() > 4000 {
            return Err("时长应为 1 到 3600 秒，创意说明最多 4000 字".into());
        }
        summary.revision = summary.revision.checked_add(1).ok_or("版本号溢出")?;
        summary.updated = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        summary.title.clone_from(&draft.title);
        summary.aspect = draft.aspect;
        summary.seconds = draft.seconds;
        let path = self.path(&summary.id)?;
        let project = Project { summary, draft };
        let bytes = serde_json::to_vec(&project).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("工程描述超过 1 MiB".into());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(|e| e.to_string())?;
        tmp.write_all(&bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.to_string())?;
        Ok(Reply::Project(project))
    }
}

impl Projects for Catalog {
    fn execute(&self, action: Action) -> Result<Reply, String> {
        fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        if self.dir.is_symlink() {
            return Err("工程目录不能是符号链接".into());
        }
        let lock_path = self.dir.join(".lock");
        if lock_path.is_symlink() {
            return Err("工程锁文件无效".into());
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        match action {
            Action::List => {
                let mut items = Vec::new();
                let mut unreadable = Vec::new();
                for entry in fs::read_dir(&self.dir).map_err(|e| e.to_string())? {
                    let path = entry.map_err(|e| e.to_string())?.path();
                    if path.extension().is_some_and(|s| s == "json")
                        && let Some(id) = path.file_stem().and_then(|s| s.to_str())
                        && Uuid::parse_str(id).is_ok()
                    {
                        match self.read(id) {
                            Ok(project) => items.push(project.summary),
                            Err(_) => unreadable.push(id.to_owned()),
                        }
                    }
                }
                items.sort_by_key(|s| std::cmp::Reverse(s.updated));
                if unreadable.is_empty() {
                    Ok(Reply::Library(items))
                } else {
                    Ok(Reply::PartialLibrary { items, unreadable })
                }
            }
            Action::Create { draft } => self.persist(
                Summary {
                    id: Uuid::new_v4().to_string(),
                    ..Default::default()
                },
                draft,
            ),
            Action::Open { id } => self.read(&id).map(Reply::Project),
            Action::Save {
                id,
                revision,
                draft,
            } => {
                let old = self.current(&id, revision)?;
                if old.summary.archived {
                    return Err("请先恢复已归档的工程".into());
                }
                self.persist(old.summary, draft)
            }
            Action::Archive {
                id,
                revision,
                archived,
            } => {
                let mut p = self.current(&id, revision)?;
                p.summary.archived = archived;
                self.persist(p.summary, p.draft)
            }
        }
    }
}
