//! Only source.json and disabled belong to the host. Never delete a skill tree
//! on unbind, including files the user placed alongside a market reference.
use super::*;
use std::io::{ErrorKind, Read};

pub(super) fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 65536 {
        return Err("技能设置文件过大或类型不支持".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err("设置文件不能使用硬链接".into());
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(65537).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 65536 {
        return Err("技能设置文件过大".into());
    }
    Ok(bytes)
}

pub(super) fn reference(dir: &Path) -> Result<Source> {
    serde_json::from_slice(&read(&dir.join(SOURCE))?).map_err(|_| "source.json 格式无效".into())
}

pub(super) fn directory(path: &Path) -> Result<()> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("技能目录不存在或为链接".into());
    }
    Ok(())
}

fn write(path: &Path, body: Option<&[u8]>, replace: bool) -> Result<()> {
    let Some(bytes) = body else {
        return fs::remove_file(path).map_err(|e| e.to_string());
    };
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("无效的目录")?)
        .map_err(|e| e.to_string())?;
    temp.write_all(bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Default)]
pub(in crate::workspace) struct FolderChanges {
    undo: Vec<(PathBuf, Option<Vec<u8>>)>,
    created: Vec<PathBuf>,
    empty: Vec<PathBuf>,
}

impl FolderChanges {
    fn change(&mut self, path: PathBuf, content: Option<&[u8]>) -> Result<()> {
        let old = exists(&path)?.then(|| read(&path)).transpose()?;
        if old.as_deref() == content {
            return Ok(());
        }
        write(&path, content, old.is_some())?;
        self.undo.push((path, old));
        Ok(())
    }

    pub(super) fn toggle(&mut self, dir: &Path, enabled: bool) -> Result<()> {
        directory(dir)?;
        let marker = dir.join(DISABLED);
        if exists(&marker)? == enabled {
            self.change(marker, (!enabled).then_some(&b""[..]))?;
        }
        Ok(())
    }

    pub(super) fn insert(&mut self, root: &Path, addon: &Addon) -> Result<PathBuf> {
        let parent = root.join(if addon.info.plugin {
            "plugins"
        } else {
            "skills"
        });
        directories::ensure_directory(&parent)?;
        if !file_tools::allowed_name(&addon.id) {
            return Err("无效的扩展标识".into());
        }
        let base = addon.info.name.trim();
        let base = if base.len() <= 96 && file_tools::allowed_name(base) {
            base
        } else {
            &addon.id
        };
        let mut path = parent.join(base);
        if exists(&path)? {
            path = parent.join(format!("{base}-{}", addon.id));
        }
        if exists(&path)? {
            return Err("扩展目标目录已存在，请核对工作空间".into());
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path).map_err(|e| e.to_string())?;
        self.created.push(path.clone());
        Ok(path)
    }

    pub(super) fn set(&mut self, dir: &Path, source: &Source, enabled: bool) -> Result<()> {
        directory(dir)?;
        if !enabled {
            self.toggle(dir, false)?;
        }
        let bytes = serde_json::to_vec_pretty(source).map_err(|e| e.to_string())?;
        if bytes.len() > 65536 {
            return Err("扩展引用过长".into());
        }
        self.change(dir.join(SOURCE), Some(&bytes))?;
        if enabled {
            self.toggle(dir, true)?;
        }
        Ok(())
    }

    pub(super) fn remove(&mut self, dir: &Path) -> Result<()> {
        directory(dir)?;
        self.change(dir.join(SOURCE), None)?;
        self.change(dir.join(DISABLED), None)?;
        self.empty.push(dir.to_path_buf());
        Ok(())
    }

    pub(in crate::workspace) fn commit(mut self) {
        self.undo.clear();
        self.created.clear();
        for dir in self.empty.drain(..) {
            let _ = fs::remove_dir(dir);
        }
    }
}

impl Drop for FolderChanges {
    fn drop(&mut self) {
        for (path, bytes) in self.undo.drain(..).rev() {
            if let Err(e) = write(&path, bytes.as_deref(), true) {
                eprintln!("无法还原技能设置，{e}");
            }
        }
        for dir in self.created.drain(..).rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}
