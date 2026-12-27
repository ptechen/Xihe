//! OpenClaw packages are staged in individual Xihe-owned directories.
//! Discovery and preview never import the package entry point.
mod connections;
mod discovery;
mod icons;
mod manifest;
mod mcp;
mod nodes;
mod registry;
mod sandbox;
pub mod skills;
mod tools;
pub use mcp::{McpConnections, McpTool, Route as McpRoute};
use sandbox::Isolate;
use skills::ParseRequirements;
pub use skills::{AddonScripts, SkillScripts};
pub use tools::{AgentTool, Toolbox};

use shared::{Addon, CatalogPage, Listing};
use xihe_protocol as shared;
type Result<T> = std::result::Result<T, String>;
use manifest::Package;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::process::Command;
use uuid::Uuid;
use walkdir::WalkDir;

#[derive(Clone)]
/// Package catalog and per-studio installation paths and temporary MCP credentials.
pub struct Market {
    /// Discovered OpenClaw executable.
    pub cli: Option<PathBuf>,
    /// Node executable for approved JavaScript extensions.
    pub node: Option<PathBuf>,
    mcp: mcp::Credentials,
    root: PathBuf,
    home: PathBuf,
    icon_roots: Arc<Mutex<HashMap<String, PathBuf>>>,
}

pub use discovery::LocalPackages;
pub use icons::ExtensionIcons;

/// Search and stage packages without changing agent bindings.
pub trait Packages {
    /// Read one catalog page.
    fn search(
        &self,
        plugin: bool,
        query: &str,
        cursor: Option<&str>,
    ) -> impl Future<Output = Result<CatalogPage>> + Send;
    /// Stage an installation after checking its source and trust requirements.
    fn install(
        &self,
        source: &str,
        plugin: bool,
        trusted: bool,
    ) -> impl Future<Output = Result<Installation>> + Send;
}
/// Staged files, removed on drop until the host commits the installation.
pub struct Installation {
    /// Indexed metadata to validate before assigning the package.
    pub addon: Addon,
    dir: tempfile::TempDir,
}
impl Installation {
    /// Retain the staged directory after the host has committed its metadata.
    pub fn keep(self) {
        let _ = self.dir.keep();
    }
}

// Finder launches apps with a minimal PATH, often without Homebrew.
fn search_path() -> std::ffi::OsString {
    let paths = env::var_os("PATH").unwrap_or_default();
    let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
    env::join_paths(
        env::split_paths(&paths)
            .chain([
                home.join(".openclaw/bin"),
                "/opt/homebrew/bin".into(),
                "/usr/local/bin".into(),
                "/usr/bin".into(),
                "/bin".into(),
            ])
            .filter(|p| p.is_absolute()),
    )
    .unwrap_or(paths)
}
/// Look up an executable name on the desktop search path.
pub fn binary(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return None;
    }
    env::split_paths(&search_path())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}
impl Market {
    /// Use a host-owned studio root, without starting any extension.
    pub fn new(root: PathBuf) -> Self {
        Self {
            mcp: Default::default(),
            root,
            home: env::var_os("HOME")
                .or_else(|| env::var_os("USERPROFILE"))
                .unwrap_or_default()
                .into(),
            cli: binary("openclaw"),
            node: binary(if cfg!(windows) { "node.exe" } else { "node" }),
            icon_roots: Default::default(),
        }
    }
    fn package_root(&self, id: &str) -> Result<PathBuf> {
        Uuid::parse_str(id).map_err(|_| "扩展 ID 无效")?;
        let base = self.root.join("packages").join(id);
        let relative = fs::read_to_string(base.join("location")).map_err(|_| "扩展目录缺失")?;
        inside(&base, &relative)
    }
    fn sdk(&self) -> PathBuf {
        self.home
            .join(".openclaw/runtime/current/lib/node_modules/openclaw")
    }
    fn builtin(dir: &Path, source: &str) -> Result<()> {
        let write =
            |name: &str, body: &str| fs::write(dir.join(name), body).map_err(|e| e.to_string());
        match source {
            "xihe:review" => write("SKILL.md", include_str!("../builtins/review.md")),
            "xihe:minutes" => write("SKILL.md", include_str!("../builtins/minutes.md")),
            "xihe:clock" => {
                write(
                    "openclaw.plugin.json",
                    r#"{"id":"xihe-clock","version":"1.0.0","name":"世界时钟","description":"让智能体查询本地时间和全球城市时区。","configSchema":{"type":"object","properties":{}},"contracts":{"tools":["world_clock"]}}"#,
                )?;
                write(
                    "package.json",
                    r#"{"openclaw":{"extensions":["./clock.mjs"]}}"#,
                )?;
                write("clock.mjs", include_str!("../builtins/clock.mjs"))
            }
            _ => Err("未知的内置扩展".into()),
        }
    }
    fn copy_local(&self, source: &str, target: &Path) -> Result<()> {
        let src = Path::new(source);
        if !src.is_absolute() {
            return Err("请填写本地绝对路径".into());
        }
        let src = if src
            .file_name()
            .is_some_and(|s| s == "SKILL.md" || s == "openclaw.plugin.json")
        {
            src.parent().unwrap()
        } else {
            src
        };
        let src = src.canonicalize().map_err(|_| "请检查目录是否存在")?;
        if target.starts_with(&src) || !src.is_dir() {
            return Err("不支持该目录".into());
        }
        let _ = Package::load(&src)?;
        let mut bytes = 0;
        let files = WalkDir::new(&src).into_iter().filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | ".env" | "node_modules" | "target")
            )
        });
        for (i, item) in files.enumerate() {
            let item = item.map_err(|e| e.to_string())?;
            let name = item.path().strip_prefix(&src).map_err(|_| "无效路径")?;
            let dst = target.join(name);
            if item.file_type().is_symlink() {
                return Err("请移除扩展中的符号链接".into());
            }
            if item.file_type().is_dir() {
                fs::create_dir_all(dst).map_err(|e| e.to_string())?;
                continue;
            }
            bytes += item.metadata().map_err(|e| e.to_string())?.len();
            if !item.file_type().is_file() || bytes > 32 * 1024 * 1024 || i > 2048 {
                return Err("本地扩展包含特殊文件或超过大小限制".into());
            }
            fs::copy(item.path(), dst).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn inside(dir: &Path, name: &str) -> Result<PathBuf> {
    let path = dir
        .join(name)
        .canonicalize()
        .map_err(|_| format!("扩展文件不存在，{name}"))?;
    if !path.starts_with(dir.canonicalize().map_err(|e| e.to_string())?) {
        return Err("扩展引用的文件超出安装目录".into());
    }
    Ok(path)
}
