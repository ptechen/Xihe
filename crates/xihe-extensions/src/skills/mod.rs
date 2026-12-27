//! Installation pins and read-only access to the selected skill.
mod execution;
mod local;
mod scripts;
mod sequence;
pub use sequence::SkillSequence;
mod workflow;
use super::*;
use crate::shared::SkillInfo;
pub(super) use scripts::FixedScript;
pub(crate) use scripts::ParseRequirements;
pub use scripts::{AddonScripts, SkillScripts};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;

type Files = BTreeMap<String, String>;

/// Validate a bounded list of distinct tool names.
pub fn validate_tools(names: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    if names.len() > 64
        || names.iter().any(|n| {
            n.is_empty()
                || n.len() > 64
                || !seen.insert(n)
                || !n
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Err("最多 64 个不重复的工具名，仅支持英文字母、数字、下划线和连字符".into());
    }
    Ok(())
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn inventory(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    let mut remaining = 32 * 1024 * 1024;
    for (i, entry) in WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "node_modules" | "target" | ".env")
            )
        })
        .enumerate()
    {
        let entry = entry.map_err(|e| e.to_string())?;
        if i > 2048 {
            return Err("扩展文件过多".into());
        }
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            return Err("扩展中有链接或特殊文件".into());
        }
        let name = entry
            .path()
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .ok_or("无效的文件名")?;
        let bytes = read_limited(entry.path(), remaining)?;
        remaining -= bytes.len();
        files.insert(name.to_owned(), hash(&bytes));
    }
    Ok(files)
}

fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>> {
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= limit as u64)
    {
        return Err("技能文件缺失、过大或类型不支持".into());
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut data))
        .map_err(|e| e.to_string())?;
    if data.len() > limit {
        return Err("技能文件过大".into());
    }
    Ok(data)
}

/// Inspect, compare and export installed skill packages.
pub trait InstalledSkills {
    /// Refresh the package index and verify pinned resources.
    fn refresh_index(&self, addon: &mut Addon) -> Result<()>;
    /// List differences before the user accepts an update.
    fn diff(&self, old: &Addon, new: &Addon) -> Result<Vec<String>>;
    /// Export a selected skill to the requested destination.
    fn export(&self, addon: &Addon, name: &str, target: &Path) -> Result<()>;
}

fn configured(config: &Value, key: &str) -> bool {
    let value = key
        .split('.')
        .try_fold(config, |value, part| value.get(part));
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.),
        Some(Value::Object(_) | Value::Array(_)) => true,
        _ => false,
    }
}

impl Market {
    fn openclaw_config(&self) -> Value {
        let path = self.home.join(".openclaw/openclaw.json");
        read_limited(&path, 2 * 1024 * 1024)
            .ok()
            .and_then(|bytes| manifest::object(std::str::from_utf8(&bytes).ok()?))
            .unwrap_or_default()
    }
    fn inventory_path(&self, id: &str) -> Result<PathBuf> {
        Uuid::parse_str(id).map_err(|_| "扩展 ID 无效")?;
        Ok(self.root.join("packages").join(id).join("inventory.json"))
    }

    fn files(&self, addon: &Addon) -> Result<Files> {
        let raw = read_limited(&self.inventory_path(addon.version_id())?, 12 * 1024 * 1024)?;
        if hash(&raw) != addon.digest {
            return Err("扩展索引已变更，请重新检查版本".into());
        }
        serde_json::from_slice(&raw).map_err(|_| "扩展索引损坏".into())
    }

    pub(super) fn index_package(&self, addon: &mut Addon, pkg: Package) -> Result<()> {
        let root = self.package_root(addon.version_id())?;
        let files = inventory(&root)?;
        let raw = serde_json::to_vec(&files).map_err(|e| e.to_string())?;
        let digest = hash(&raw);
        if !addon.digest.is_empty() && digest != addon.digest {
            return Err("安装目录已变更，请检查更新或重新安装".into());
        }
        let mut index = Vec::new();
        let mut seen = HashSet::new();
        let config = std::cell::OnceCell::new();
        for mut skill in pkg.skills {
            if !skill.config.is_empty() {
                let value = config.get_or_init(|| self.openclaw_config());
                skill.missing.extend(
                    skill
                        .config
                        .into_iter()
                        .filter(|key| !configured(value, key))
                        .map(|key| format!("OpenClaw 配置 {key}")),
                );
            }
            if !seen.insert(skill.name.clone()) {
                return Err(format!("扩展中存在同名技能 /{}", skill.name));
            }
            let resolved = skill.root.canonicalize().map_err(|e| e.to_string())?;
            let folder = resolved
                .strip_prefix(&root)
                .ok()
                .and_then(Path::to_str)
                .ok_or("技能目录不在安装包内")?;
            let mut info = SkillInfo {
                requirements: skill.requirements,
                name: skill.name,
                description: skill.description,
                folder: folder.into(),
                manual: skill.manual,
                hidden: skill.hidden,
                dispatch: skill.dispatch,
                dispatch_only: skill.dispatch_only,
                options: skill.options,
                tags: skill.tags,
                requires_toolsets: skill.requires_toolsets,
                fallback_for_toolsets: skill.fallback_for_toolsets,
                missing: skill.missing,
                allowed: skill.allowed,
                ..Default::default()
            };
            info.index_scripts(&files)?;
            // A synchronous re-index (e.g. reopening the app) must not erase a
            // failed interpreter probe. Only a new sandboxed probe can clear it.
            if let Some(prior) = addon.index.iter().find(|i| i.name == info.name)
                && let Some(issue) = &prior.module_issue
            {
                info.module_issue = Some(issue.clone());
                info.missing.push(issue.clone());
            }
            index.push(info);
        }
        index.sort_by(|a, b| a.name.cmp(&b.name));
        let mut missing = pkg.missing;
        if !pkg.entries.is_empty() && self.node.is_none() {
            missing.push("Node.js".into())
        }
        let path = self.inventory_path(addon.version_id())?;
        if self.files(addon).is_err() {
            use std::io::Write;
            let mut staging = tempfile::NamedTempFile::new_in(path.parent().unwrap())
                .map_err(|e| e.to_string())?;
            staging.write_all(&raw).map_err(|e| e.to_string())?;
            staging.persist(path).map_err(|e| e.to_string())?;
        }
        addon.executable = !pkg.entries.is_empty();
        addon.digest = digest;
        addon.skills = index.iter().map(|s| s.name.clone()).collect();
        addon.index = index;
        addon.missing = missing;
        addon.summarize_missing();
        Ok(())
    }

    pub(super) fn verified_plugin(&self, addon: &Addon) -> Result<Package> {
        let root = self.package_root(addon.version_id())?;
        if inventory(&root)? != self.files(addon)? {
            return Err(format!(
                "{} 的安装文件已变化，请先停用并检查版本",
                addon.info.name
            ));
        }
        Package::parse(&root, false)
    }

    fn selected(&self, addon: &Addon, info: &SkillInfo) -> Result<Resources> {
        if let Some(dir) = &addon.workspace_dir {
            return self.local_resources(dir, addon, info);
        }
        let root = self.package_root(addon.version_id())?;
        let dir = inside(&root, &info.folder)?;
        let files = self
            .files(addon)?
            .into_iter()
            .filter_map(|(path, pin)| {
                let relative = Path::new(&path).strip_prefix(&info.folder).ok()?;
                if relative
                    .components()
                    .any(|s| s.as_os_str().to_string_lossy().starts_with('.'))
                {
                    return None;
                }
                Some((relative.to_string_lossy().into_owned(), pin))
            })
            .collect();
        Ok(Resources {
            dir,
            files,
            name: info.name.clone(),
        })
    }
}

impl InstalledSkills for Market {
    fn refresh_index(&self, addon: &mut Addon) -> Result<()> {
        let pkg = Package::load(&self.package_root(addon.version_id())?)?;
        if pkg.info.plugin != addon.info.plugin {
            return Err("扩展类型已变更".into());
        }
        self.index_package(addon, pkg)
    }

    fn diff(&self, old: &Addon, new: &Addon) -> Result<Vec<String>> {
        let before = self.files(old)?;
        let after = self.files(new)?;
        let mut changes = vec![];
        for (name, pin) in &after {
            match before.get(name) {
                None => changes.push(format!("新增  {name}")),
                Some(old) if old != pin => changes.push(format!("修改  {name}")),
                _ => (),
            }
        }
        changes.extend(
            before
                .keys()
                .filter(|n| !after.contains_key(*n))
                .map(|name| format!("移除  {name}")),
        );
        Ok(changes)
    }

    fn export(&self, addon: &Addon, name: &str, target: &Path) -> Result<()> {
        let info = addon
            .index
            .iter()
            .find(|i| i.name == name)
            .ok_or("技能已移除")?;
        let resources = self.selected(addon, info)?;
        for path in resources.files.keys() {
            let data = resources.read(path, 32 * 1024 * 1024)?;
            let out = target.join(path);
            fs::create_dir_all(out.parent().unwrap()).map_err(|e| e.to_string())?;
            fs::write(out, data).map_err(|e| e.to_string())?;
        }
        if !target.join("SKILL.md").is_file() {
            return Err("没有可导出的技能".into());
        }
        Ok(())
    }
}

pub(super) struct Resources {
    name: String,
    dir: PathBuf,
    files: Files,
}
impl Resources {
    fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        let pin = self
            .files
            .get(name)
            .ok_or("只允许读取安装时已核对的公开文件")?;
        let path = inside(&self.dir, name)?;
        let bytes = read_limited(&path, limit)?;
        if &hash(&bytes) != pin {
            return Err(format!("技能文件 {name} 已变更，请重新检查版本"));
        }
        Ok(bytes)
    }
    fn text(&self, name: &str) -> Result<String> {
        String::from_utf8(self.read(name, 256 * 1024)?).map_err(|_| "仅支持 UTF-8 文本资料".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn openclaw_config_gates_read_only_declared_key_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for folder in [".openclaw", "packages", "source"] {
            fs::create_dir(root.join(folder)).unwrap()
        }
        let mut market = Market::new(root.into());
        market.home = root.into();
        let config = root.join(".openclaw/openclaw.json");
        fs::write(
            &config,
            "{browser: {enabled: false}, token: 'do-not-copy',}",
        )
        .unwrap();
        fs::write(root.join("source/SKILL.md"),"---\nname: example\ndescription: demo\nmetadata: {openclaw: {requires: {config: [browser.enabled]}}}\n---\nbody").unwrap();
        let mut installed = market
            .install(&root.join("source").display().to_string(), false, true)
            .await
            .unwrap();
        assert!(!installed.addon.missing.is_empty());
        assert!(installed.addon.index[0].missing[0].contains("browser.enabled"));
        fs::write(config, "{browser: {enabled: true}, token: 'do-not-copy',}").unwrap();
        market.refresh_index(&mut installed.addon).unwrap();
        assert!(installed.addon.missing.is_empty());
        assert!(!json!(installed.addon).to_string().contains("do-not-copy"));
    }
}
