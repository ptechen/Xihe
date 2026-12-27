//! All filesystem operations after root selection are relative to a directory
//! handle. Never use a path returned by the model with ambient filesystem APIs.
use super::{Dir, Value, allowed_name, json};
use cap_std::fs::{Metadata, OpenOptions};
use std::io::{self, Error, ErrorKind, Read, Result, Write};
use uuid::Uuid;
use xihe_ecs_agent::agent_workspace::WorkspaceFile;

const MAX_TEXT: u64 = 64 * 1024;
const TRASH: &str = ".xihe-trash";

/// Directory capability selected by a trusted host. Tool requests supply relative paths only.
pub struct Files {
    dir: Dir,
    agent: bool,
}

/// A bounded change to a UTF-8 document.
pub enum Change {
    /// Create a new file without overwriting.
    Create(String),
    /// Write or append content.
    Write {
        /// Text to write.
        content: String,
        /// Preserve the old prefix when set.
        append: bool,
    },
    /// Replace one matching span.
    Edit {
        /// Exactly one match is required.
        old_text: String,
        /// Replacement text.
        content: String,
    },
}

impl Change {
    /// Calculate the updated text without changing the filesystem.
    pub fn apply(self, before: Option<&str>) -> Result<String> {
        Ok(match self {
            Change::Create(content) if before.is_none() => content,
            Change::Create(_) => return Err(Error::new(ErrorKind::AlreadyExists, "文件已存在")),
            Change::Write {
                content,
                append: true,
            } => format!("{}{content}", before.unwrap_or_default()),
            Change::Write {
                content,
                append: false,
            } => content,
            Change::Edit { old_text, content } => {
                let text = before.ok_or_else(|| Error::new(ErrorKind::NotFound, "文件不存在"))?;
                if old_text.is_empty()
                    || text.find(&old_text).is_none()
                    || text.find(&old_text) != text.rfind(&old_text)
                {
                    return Err(Error::other("原文必须在文件中恰好出现一次"));
                }
                text.replacen(&old_text, &content, 1)
            }
        })
    }
}

/// File operations scoped to a single directory handle.
pub trait FileOperations {
    /// List entries or search for a query recursively.
    fn list(&self, path: &str, query: Option<&str>) -> Result<Value>;
    /// Read a bounded UTF-8 file.
    fn read(&self, path: &str) -> Result<Value>;
    /// Create a directory without creating its parents.
    fn create_dir(&self, path: &str) -> Result<Value>;
    /// Validate and apply an edit to a relative path.
    fn save(&self, path: &str, change: Change) -> Result<Value>;
    /// Move within the root or send to trash when destination is absent.
    fn relocate(&self, path: &str, destination: Option<&str>) -> Result<Value>;
}

fn checked(meta: &Metadata) -> Result<()> {
    if meta.is_dir() {
        return Ok(());
    }
    if !meta.is_file() {
        return Err(Error::other("不允许链接或特殊文件"));
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(Error::other("不允许硬链接"));
        }
    }
    Ok(())
}

fn inspect(dir: &Dir, name: &str) -> Result<Option<Metadata>> {
    match dir.symlink_metadata(name) {
        Ok(meta) => {
            checked(&meta)?;
            Ok(Some(meta))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn subdir(dir: &Dir, name: &str) -> Result<Dir> {
    if !inspect(dir, name)?.is_some_and(|m| m.is_dir()) {
        return Err(Error::new(ErrorKind::NotFound, "目录不存在或路径无效"));
    }
    dir.open_dir(name)
}

// A folder rename also relocates its descendants. Do not let a parent operation
// bypass the restrictions applied to individual files.
fn check_tree(dir: &Dir, remaining: &mut usize, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(Error::other("目录层级过深，请分批操作"));
    }
    for item in dir.entries()? {
        *remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| Error::other("目录条目过多，请分批操作"))?;
        let name = item?
            .file_name()
            .into_string()
            .map_err(|_| Error::other("文件名必须为 UTF-8"))?;
        if !allowed_name(&name) {
            return Err(Error::other("目录中包含受保护的文件，无法整体移动或删除"));
        }
        if inspect(dir, &name)?.is_some_and(|m| m.is_dir()) {
            check_tree(&subdir(dir, &name)?, remaining, depth + 1)?;
        }
    }
    Ok(())
}

fn relative(path: &str) -> Result<()> {
    if path.len() > 1024 || path.split('/').count() > 32 || !path.split('/').all(allowed_name) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "请使用授权目录内的相对路径，不能访问隐藏文件或敏感文件",
        ));
    }
    Ok(())
}

fn read_text(dir: &Dir, name: &str) -> Result<String> {
    let meta = inspect(dir, name)?.ok_or_else(|| Error::new(ErrorKind::NotFound, "文件不存在"))?;
    if !meta.is_file() || meta.len() > MAX_TEXT {
        return Err(Error::other("仅支持 64 KiB 以内的文本文件"));
    }
    let file = dir.open(name)?;
    checked(&file.metadata()?)?;
    let mut body = String::new();
    file.take(MAX_TEXT + 1).read_to_string(&mut body)?;
    validate_text(&body, MAX_TEXT as usize)?;
    Ok(body)
}

fn validate_text(text: &str, limit: usize) -> Result<()> {
    if text.len() > limit || text.contains('\0') || text.contains("PRIVATE KEY-----") {
        return Err(Error::other(format!(
            "仅支持不含空字符或私钥的 UTF-8 文本，最大 {limit} 字节"
        )));
    }
    Ok(())
}

fn role(path: &str) -> Option<WorkspaceFile> {
    let upper = path.to_ascii_uppercase();
    if let Some(day) = upper.strip_prefix("MEMORY/") {
        return format!("memory/{}", day.to_ascii_lowercase()).parse().ok();
    }
    upper
        .strip_suffix(".MD")
        .and_then(|stem| format!("{stem}.md").parse().ok())
}

fn mkdir(dir: &Dir, name: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        dir.create_dir_with(name, cap_std::fs::DirBuilder::new().mode(0o700))
    }
    #[cfg(not(unix))]
    dir.create_dir(name)
}

impl Files {
    fn open(path: &std::path::Path, agent: bool) -> Result<Self> {
        let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        Ok(Self { dir, agent })
    }

    /// Open the agent directory already selected and authorized by the host.
    pub fn workspace(path: &std::path::Path) -> Result<Self> {
        Self::open(path, true)
    }

    /// Open an existing output under workspace/ or an explicit external grant.
    pub fn artifact_source(&self, path: &str) -> Result<impl Read + use<>> {
        if self.agent && !path.starts_with("workspace/") {
            return Err(Error::other("产物只能来自自己的 workspace/"));
        }
        let (dir, name) = self.parent(path)?;
        if !inspect(&dir, name)?.is_some_and(|meta| meta.is_file()) {
            return Err(Error::other("产物文件不存在"));
        }
        let file = dir.open(name)?;
        checked(&file.metadata()?)?;
        Ok(file)
    }

    /// Atomically create a workspace copy. Never replace a user file.
    pub fn save_artifact(&self, path: &str, mut input: impl Read) -> Result<u64> {
        if !self.agent || !path.starts_with("workspace/") {
            return Err(Error::other("产物只能保存到自己的 workspace/"));
        }
        let (dir, name) = self.parent(path)?;
        if inspect(&dir, name)?.is_some() {
            return Err(Error::other("文件已存在"));
        }
        let temp = format!(".xihe-{}", Uuid::new_v4());
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = dir.open_with(&temp, &options)?;
        let result = (|| {
            let size = io::copy(&mut input, &mut output)?;
            output.sync_all()?;
            drop(output);
            dir.hard_link(&temp, &dir, name)?;
            Ok(size)
        })();
        let _ = dir.remove_file(temp);
        result
    }

    /// Resolve a saved grant again and reject a changed target before opening.
    pub fn external(studio: &std::path::Path, roots: &[String], slot: &str) -> super::Result<Self> {
        let saved = super::directory(roots, slot).ok_or("未授权此外部目录")?;
        let path = super::grants::external(studio, saved)?;
        if path.to_str() != Some(saved) {
            return Err("授权目录已变化，请重新授权".into());
        }
        Self::open(&path, false).map_err(|_| "无法打开授权目录".into())
    }

    /// Whether workspace-specific restrictions apply.
    pub fn is_workspace(&self) -> bool {
        self.agent
    }

    /// Read the editable agent profile, distinguishing a missing file from a broken one.
    pub fn profile(&self) -> Result<Option<String>> {
        match self.dir.symlink_metadata(super::PROFILE) {
            Ok(_) => read_text(&self.dir, super::PROFILE).map(Some),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Undo the initial creation of an agent profile after a failed host transaction.
    pub fn rollback_new_profile(&self) -> Result<()> {
        if !self.agent {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "不是智能体工作空间",
            ));
        }
        self.dir.remove_file(super::PROFILE)
    }

    fn directory(&self, path: &str) -> Result<Dir> {
        let mut dir = self.dir.try_clone()?;
        if !matches!(path, "" | ".") {
            relative(path)?;
            for part in path.split('/') {
                dir = subdir(&dir, part)?;
            }
        }
        Ok(dir)
    }

    fn parent<'a>(&self, path: &'a str) -> Result<(Dir, &'a str)> {
        relative(path)?;
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        Ok((self.directory(parent)?, name))
    }

    fn check_destination(&self, path: &str, is_dir: bool) -> Result<()> {
        if self.agent
            && (is_dir && role(path).is_some()
                || !is_dir
                    && matches!(
                        path.to_ascii_lowercase().as_str(),
                        "skills" | "plugins" | "workspace" | "memory"
                    ))
        {
            return Err(Error::other("工作空间预设路径的文件类型不能更改"));
        }
        Ok(())
    }
}

impl FileOperations for Files {
    fn list(&self, path: &str, query: Option<&str>) -> Result<Value> {
        if query.is_some_and(|q| q.trim().is_empty() || q.len() > 512) {
            return Err(Error::other("搜索文字不能为空，最多 512 字节"));
        }
        let mut scan = Scan::default();
        scan.visit(
            &self.directory(path)?,
            if path == "." { "" } else { path },
            query,
            0,
        )?;
        scan.matches
            .sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
        Ok(json!({"entries":scan.matches,"truncated":scan.truncated}))
    }

    fn read(&self, path: &str) -> Result<Value> {
        let (dir, name) = self.parent(path)?;
        Ok(json!({"path":path,"content":read_text(&dir,name)?}))
    }

    fn create_dir(&self, path: &str) -> Result<Value> {
        let (dir, name) = self.parent(path)?;
        self.check_destination(path, true)?;
        mkdir(&dir, name)?;
        Ok(json!({"created":path}))
    }

    fn save(&self, path: &str, change: Change) -> Result<Value> {
        let (dir, name) = self.parent(path)?;
        self.check_destination(path, false)?;
        let old = inspect(&dir, name)?;
        let before = old.as_ref().map(|_| read_text(&dir, name)).transpose()?;
        let after = change.apply(before.as_deref())?;
        let limit = if self.agent {
            role(path).map(|f| f.limit())
        } else {
            None
        };
        validate_text(&after, limit.unwrap_or(MAX_TEXT as usize))?;
        let temp = format!(".xihe-{}", Uuid::new_v4());
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = dir.open_with(&temp, &options)?;
        let commit = || -> Result<()> {
            file.write_all(after.as_bytes())?;
            if let Some(meta) = old {
                file.set_permissions(meta.permissions())?;
            }
            file.sync_all()?;
            drop(file);
            if let Some(original) = before {
                if read_text(&dir, name)? != original {
                    return Err(Error::other("文件已改变，请重新读取"));
                }
                dir.rename(&temp, &dir, name)?;
            } else {
                // An external creator winning the race must never be overwritten.
                dir.hard_link(&temp, &dir, name)?;
                dir.remove_file(&temp)?;
            }
            Ok(())
        };
        if let Err(error) = commit() {
            let _ = dir.remove_file(&temp);
            return Err(error);
        }
        Ok(json!({"path":path,"saved":true,"bytes":after.len()}))
    }

    fn relocate(&self, path: &str, destination: Option<&str>) -> Result<Value> {
        let (dir, name) = self.parent(path)?;
        let meta = inspect(&dir, name)?.ok_or_else(|| Error::other("找不到原路径"))?;
        if self.agent
            && matches!(
                path.to_ascii_lowercase().as_str(),
                "workspace" | "memory" | "skills" | "plugins"
            )
        {
            return Err(Error::other("不能移动或删除预设目录，可操作目录内的文件"));
        }
        if meta.is_dir() {
            check_tree(&subdir(&dir, name)?, &mut 4096, 0)?;
        }
        if let Some(target) = destination {
            let (to, leaf) = self.parent(target)?;
            self.check_destination(target, meta.is_dir())?;
            if inspect(&to, leaf)?.is_some() {
                return Err(Error::other("目标已存在"));
            }
            if self.agent
                && let Some(file) = role(target)
            {
                validate_text(&read_text(&dir, name)?, file.limit())?;
            }
            dir.rename(name, &to, leaf)?;
            Ok(json!({"moved":path,"destination":target}))
        } else {
            if inspect(&self.dir, TRASH)?.is_none() {
                mkdir(&self.dir, TRASH)?;
            }
            let trash = subdir(&self.dir, TRASH)?;
            let id = Uuid::new_v4().to_string();
            mkdir(&trash, &id)?;
            let bucket = subdir(&trash, &id)?;
            dir.rename(name, &bucket, name)?;
            Ok(json!({"deleted":path,"trash":format!("{TRASH}/{id}/{name}")}))
        }
    }
}

#[derive(Default)]
struct Scan {
    matches: Vec<Value>,
    visited: usize,
    bytes: u64,
    truncated: bool,
}

impl Scan {
    fn visit(
        &mut self,
        dir: &Dir,
        parent: &str,
        query: Option<&str>,
        depth: usize,
    ) -> io::Result<()> {
        for entry in dir.entries()? {
            if self.visited >= 1024 || self.matches.len() >= 64 || self.bytes >= 2 * 1024 * 1024 {
                self.truncated = true;
                break;
            }
            self.visited += 1;
            let Ok(name) = entry?.file_name().into_string() else {
                continue;
            };
            if !allowed_name(&name) {
                continue;
            }
            let Ok(Some(meta)) = inspect(dir, &name) else {
                continue;
            };
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            if path.len() > 1024 {
                self.truncated = true;
                continue;
            }
            let mut item = json!({"path":path,"kind":if meta.is_dir(){"directory"}else{"file"}});
            if let Some(q) = query {
                if meta.is_dir() {
                    if depth < 12 {
                        self.visit(&subdir(dir, &name)?, &path, query, depth + 1)?;
                    } else {
                        self.truncated = true;
                    }
                } else if meta.len() <= MAX_TEXT {
                    self.bytes += meta.len();
                    if let Ok(text) = read_text(dir, &name)
                        && let Some((i, _)) =
                            text.lines().enumerate().find(|(_, line)| line.contains(q))
                    {
                        item["line"] = json!(i + 1);
                    }
                }
                if !name.contains(q) && item.get("line").is_none() {
                    continue;
                }
            }
            if self.matches.len() >= 64 {
                self.truncated = true;
                break;
            }
            self.matches.push(item);
        }
        Ok(())
    }
}
