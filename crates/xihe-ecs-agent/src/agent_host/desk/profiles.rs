use super::*;
use crate::agent_tasks::{SkillDirectory, Target, TaskProfile};
use sha2::{Digest, Sha256};
use std::fs;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    profile: Value,
    target: Option<Value>,
    #[serde(default, rename = "match")]
    terms: Vec<String>,
    #[serde(default)]
    auto_review: bool,
    #[serde(default, rename = "family")]
    _family: Option<String>,
    #[serde(default)]
    transfer: Vec<String>,
}

pub(super) struct Resolved {
    pub name: String,
    pub scope: String,
    pub config: Value,
    pub auto: bool,
    pub transfer: Vec<String>,
}

pub(super) struct Profiles {
    entries: BTreeMap<String, (Profile, String)>,
}

impl Profiles {
    pub(super) fn new(values: Option<Value>, args: &[String]) -> Result<Self> {
        let values = values.unwrap_or_else(
            || json!({"default":{"profile":{"allow":["read_file","search_files","write_file"]}}}),
        );
        let values = values.as_object().ok_or("invalid profiles")?;
        if !values.contains_key("default") {
            return Err("missing default profile".into());
        }
        let mut entries = BTreeMap::new();
        for (name, value) in values {
            let config: Profile = serde_json::from_value(value.clone())?;
            if name.is_empty()
                || name.len() > 64
                || name == "auto"
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                || (config.auto_review && config.target.is_none())
                || config.terms.iter().any(|t| t.trim().is_empty())
                || config.transfer.len() > 4
                || config
                    .transfer
                    .iter()
                    .any(|s| s == name || !values.contains_key(s))
            {
                return Err("invalid profile or transfer".into());
            }
            if let Some(target) = &config.target {
                serde_json::from_value::<Target>(target.clone())?;
            }
            entries.insert(
                name.clone(),
                (config, fingerprint(&json!([name, value, args]), false)),
            );
        }
        let profiles = Self { entries };
        for name in profiles.entries.keys() {
            profiles.resolve(name, "")?;
        }
        Ok(profiles)
    }

    pub(super) fn public(&self) -> Vec<Value> {
        self.entries
            .iter()
            .map(|(name, (config, _))| {
                json!({
                    "name": name,
                    "tools": config.profile["allow"],
                    "checked": config.target.is_some(),
                })
            })
            .collect()
    }

    pub(super) fn resolve(&self, name: &str, question: &str) -> Result<Resolved> {
        let name = if matches!(name, "" | "auto") {
            let folded = unicase::UniCase::new(question).to_folded_case();
            let mut hits = self.entries.iter().filter(|(_, (config, _))| {
                config
                    .terms
                    .iter()
                    .any(|t| folded.contains(&unicase::UniCase::new(t).to_folded_case()))
            });
            match (hits.next(), hits.next()) {
                (Some((key, _)), None) => key.as_str(),
                _ => "default",
            }
        } else {
            name
        };
        let (entry, scope) = self.entries.get(name).ok_or("unknown profile")?;
        let mut profile = entry.profile.clone();
        if let Some(skill) = profile.get_mut("skill") {
            let pin = skill
                .as_object_mut()
                .and_then(|m| m.remove("bundle"))
                .ok_or("missing bundle")?;
            let path = Path::new(skill["path"].as_str().ok_or("invalid skill path")?);
            if pin != bundle(path, None)?
                || skill["version"] != SkillDirectory::open(path)?.version()
            {
                return Err("skill version changed".into());
            }
        }
        serde_json::from_value::<TaskProfile>(profile.clone())?;
        Ok(Resolved {
            name: name.into(),
            scope: scope.clone(),
            config: json!({"profile":profile,"target":entry.target}),
            auto: entry.auto_review,
            transfer: entry.transfer.clone(),
        })
    }
}

// 校验和复制使用相同的字节。暂存目录发布前再次检查元数据和整个包。
fn bundle(root: &Path, copy: Option<&Path>) -> Result<String> {
    if !root.symlink_metadata()?.is_dir() {
        return Err("expected a skill directory".into());
    }
    let mut files = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root)?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if let Some(dest) = copy {
                    fs::create_dir(dest.join(relative))?;
                }
                dirs.push(path);
            } else if kind.is_file() && files.len() < 256 && entry.metadata()?.len() <= 65536 {
                let bytes = fs::read(&path)?;
                if bytes.len() > 65536 {
                    return Err("oversize skill file".into());
                }
                if let Some(dest) = copy {
                    fs::write(dest.join(relative), &bytes)?;
                }
                files.insert(
                    relative.to_str().ok_or("invalid utf8 path")?.to_owned(),
                    format!("{:x}", Sha256::digest(bytes)),
                );
            } else {
                return Err("linked, special or oversize skill resource".into());
            }
        }
    }
    Ok(fingerprint(&json!(files), false))
}

/// 在受信目录安装固定版本。不会启用技能或执行安装脚本。
pub fn install_skill(source: &Path, store: &Path) -> Result<Value> {
    if !source.symlink_metadata()?.is_dir() {
        return Err("invalid skill directory".into());
    }
    let info = SkillDirectory::open(source)?;
    let parent = store.join(info.name());
    private_dir(&parent)?;
    if !parent.symlink_metadata()?.is_dir() {
        return Err("linked destination".into());
    }
    let temp = tempfile::tempdir_in(&parent)?;
    let staged = temp.path().join("version").join(info.name());
    private_dir(&staged)?;
    let digest = bundle(source, Some(&staged))?;
    if bundle(&staged, None)? != digest
        || SkillDirectory::open(&staged)?.version() != info.version()
    {
        return Err("skill changed while copying".into());
    }
    let version = parent.join(&digest);
    if !version.try_exists()? {
        fs::rename(staged.parent().unwrap(), &version)?;
    }
    if !version.symlink_metadata()?.is_dir() {
        return Err("invalid destination".into());
    }
    let installed = version.join(info.name());
    if bundle(&installed, None)? != digest {
        return Err("installed skill modified".into());
    }
    Ok(json!({"path":installed.canonicalize()?,"version":info.version(),"bundle":digest}))
}
