use super::{AgentWorkspace, WorkspaceFile};
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

/// Read and atomically replace bounded Markdown documents.
pub trait WorkspaceFiles {
    /// A missing document reads as empty. Invalid or oversized content is an error.
    fn read(&self, file: WorkspaceFile) -> io::Result<String>;
    /// Refuse stale edits. Hosts must serialize their own concurrent writes.
    fn save(&self, file: WorkspaceFile, previous: &str, content: &str) -> io::Result<()>;
}

impl AgentWorkspace {
    /// Open or create `<studio>/agents/<id>` using a stable, single-component ID.
    pub fn open(studio: &Path, id: &str) -> io::Result<Self> {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(io::Error::new(ErrorKind::InvalidInput, "智能体 ID 无效"));
        }
        let parent = studio.join("agents");
        Self::directory(&parent)?;
        let root = parent.join(id);
        Self::directory(&root)?;
        Ok(Self { root })
    }

    /// Absolute if the host supplied an absolute studio path.
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Seed missing files without touching existing edits. Only brand new agents
    /// receive the first-run prompt. Legacy agents start with an empty bootstrap.
    pub fn initialize(&self, new_agent: bool) -> io::Result<()> {
        use WorkspaceFile::*;
        self.check_root()?;
        Self::directory(&self.root.join("memory"))?;
        Self::directory(&self.root.join("skills"))?;
        for (file, template) in [
            (Identity, "名称：{{name}}\n"),
            (Soul, ""),
            (Rules, ""),
            (User, ""),
            (Memory, ""),
            (
                Bootstrap,
                if new_agent {
                    "首次交流时先完成用户的请求。若用户没有提出具体任务，简短介绍自己，并询问用户希望如何称呼、偏好怎样的沟通方式。\n"
                } else {
                    ""
                },
            ),
        ] {
            let path = self.document(file)?;
            if !path.try_exists()? {
                let tmp = Self::stage(&path, template)?;
                if let Err(e) = tmp.persist_noclobber(path)
                    && e.error.kind() != ErrorKind::AlreadyExists
                {
                    return Err(e.error);
                }
            }
        }
        Ok(())
    }

    fn directory(path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)
        };
        #[cfg(not(unix))]
        let created = fs::create_dir(path);
        if let Err(e) = created
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        Self::check_directory(path)
    }

    fn check_directory(path: &Path) -> io::Result<()> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "智能体目录不能是链接或文件",
            ));
        }
        Ok(())
    }

    fn check_root(&self) -> io::Result<()> {
        Self::check_directory(self.root.parent().unwrap())?;
        Self::check_directory(&self.root)
    }

    fn document(&self, file: WorkspaceFile) -> io::Result<PathBuf> {
        self.check_root()?;
        if matches!(file, WorkspaceFile::Daily(_)) {
            let dir = self.root.join("memory");
            match Self::check_directory(&dir) {
                Err(e) if e.kind() == ErrorKind::NotFound => Self::directory(&dir)?,
                result => result?,
            }
        }
        let path = self.root.join(file.name());
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                #[cfg(unix)]
                let linked = std::os::unix::fs::MetadataExt::nlink(&meta) != 1;
                #[cfg(not(unix))]
                let linked = false;
                if linked || !meta.is_file() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        format!("{} 必须是普通文件且不能是链接", file.name()),
                    ));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(path)
    }

    fn stage(path: &Path, text: &str) -> io::Result<NamedTempFile> {
        let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        Ok(temp)
    }

    fn validate(file: WorkspaceFile, text: &str) -> io::Result<()> {
        if text.len() > file.limit() || text.contains('\0') || text.contains("PRIVATE KEY-----") {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "{} 限 {} KiB，不能包含空字符或私钥",
                    file.name(),
                    file.limit() / 1024
                ),
            ));
        }
        Ok(())
    }
}

impl WorkspaceFiles for AgentWorkspace {
    fn read(&self, file: WorkspaceFile) -> io::Result<String> {
        let path = self.document(file)?;
        let source = match File::open(path) {
            Ok(source) => source,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(String::new()),
            Err(e) => return Err(e),
        };
        let mut text = String::new();
        source
            .take(file.limit() as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("请检查 {} 的大小和 UTF-8 编码，{e}", file.name()),
                )
            })?;
        Self::validate(file, &text)?;
        Ok(text)
    }

    fn save(&self, file: WorkspaceFile, previous: &str, content: &str) -> io::Result<()> {
        Self::validate(file, content)?;
        let path = self.document(file)?;
        let temp = Self::stage(&path, content)?;
        if self.read(file)? != previous {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("{} 已被修改，请保留草稿并重新打开", file.name()),
            ));
        }
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}
