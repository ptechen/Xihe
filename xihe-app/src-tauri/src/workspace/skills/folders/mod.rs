//! The two directories decide membership, versions and enabled state. The
//! manifest can remember a grant, but cannot activate a missing reference.
mod storage;
#[cfg(test)]
mod tests;
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
pub(in crate::workspace) use storage::FolderChanges;
use storage::{directory, exists, reference};

const SOURCE: &str = "source.json";
const DISABLED: &str = "disabled";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Source {
    id: String,
    version: String,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    disabled_skills: BTreeSet<String>,
}

impl Source {
    fn from_binding(id: &str, binding: &AddonBinding) -> Self {
        Self {
            id: id.into(),
            version: binding.version.clone(),
            disabled_skills: binding
                .settings
                .skills
                .iter()
                .filter(|(_, s)| s.disabled)
                .map(|(k, _)| k.clone())
                .collect(),
        }
    }

    fn binding(&self, agent: &Agent) -> AddonBinding {
        let mut binding = agent
            .bindings
            .get(&self.id)
            .filter(|b| b.version == self.version)
            .cloned()
            .unwrap_or_else(|| AddonBinding {
                version: self.version.clone(),
                ..Default::default()
            });
        for access in binding.settings.skills.values_mut() {
            access.disabled = false;
        }
        for name in &self.disabled_skills {
            binding
                .settings
                .skills
                .entry(name.clone())
                .or_default()
                .disabled = true;
        }
        binding
    }
}

type Grants = HashMap<String, BTreeMap<String, AddonBinding>>;

impl LibraryFile {
    // The disk representation never stores an enabled list or per-skill switches.
    pub(in crate::workspace) fn separate_grants(&mut self) {
        let mut grants = Grants::new();
        for agent in &mut self.data.agents {
            agent.addons.clear();
            let mut settings = std::mem::take(&mut agent.bindings);
            for binding in settings.values_mut() {
                binding.settings.skills.retain(|_, skill| {
                    skill.disabled = false;
                    *skill != SkillAccess::default()
                });
            }
            settings.retain(|_, b| {
                b.registered.is_some()
                    || b.checked_at.is_some()
                    || b.settings != BindingSettings::default()
            });
            if !settings.is_empty() {
                grants.insert(agent.id.clone(), settings);
            }
        }
        self.extension_grants = Some(grants);
    }
}

pub(in crate::workspace) trait SkillFolders {
    fn init_folders(&self) -> Result<()>;
    fn skill_state(&self) -> Result<MutexGuard<'_, State>>;
    fn stage_folders(&self, old: &Library, next: &Library) -> Result<FolderChanges>;
    fn toggle_folder(&self, agent: &str, folder: &str, enable: bool) -> Result<()>;
}

fn needs_trust(addon: &Addon) -> bool {
    addon.info.plugin
        || addon.executable
        || addon.index.iter().any(|i| {
            i.dispatch.is_some()
                || !i.scripts.is_empty()
                || i.allowed.iter().any(|name| name != "read_skill_file")
        })
}

fn entries(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    for kind in ["skills", "plugins"] {
        let parent = root.join(kind);
        if !exists(&parent)? {
            continue;
        }
        directory(&parent)?;
        for item in fs::read_dir(parent).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            if item
                .file_name()
                .to_str()
                .is_some_and(file_tools::allowed_name)
                && item.file_type().map_err(|e| e.to_string())?.is_dir()
            {
                paths.push(item.path());
            }
        }
    }
    paths.sort();
    Ok(paths)
}

impl Workspace {
    fn scan_agent(&self, data: &Library, agent: &Agent) -> Agent {
        let root = self.root.join("agents").join(&agent.english_name);
        let mut next = agent.clone();
        next.skill_folders.clear();
        next.addons.clear();
        next.bindings.clear();
        let paths = directories::check_owner(&self.root, agent).and_then(|_| entries(&root));
        let paths = match paths {
            Ok(paths) => paths,
            Err(issue) => {
                // A moved or unreadable workspace must not disable other agents.
                next.skill_folders.push(SkillFolder {
                    name: agent.english_name.clone(),
                    folder: "skills/ · plugins/".into(),
                    issue,
                    ..Default::default()
                });
                return next;
            }
        };
        for path in paths {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let kind = if path.parent() == Some(root.join("plugins").as_path()) {
                "plugins"
            } else {
                "skills"
            };
            let mut folder = SkillFolder {
                folder: format!("{kind}/{name}"),
                name,
                ..Default::default()
            };
            let result = self.inspect_folder(data, agent, &path, kind, &mut folder, &mut next);
            if let Err(error) = result {
                folder.issue = error;
                folder.enabled = false;
            }
            next.skill_folders.push(folder);
        }
        next
    }

    fn inspect_folder(
        &self,
        data: &Library,
        agent: &Agent,
        path: &Path,
        kind: &str,
        folder: &mut SkillFolder,
        next: &mut Agent,
    ) -> Result<()> {
        let enabled = !exists(&path.join(DISABLED))?;
        if !exists(&path.join(SOURCE))? {
            if kind != "skills" {
                return Err("插件需通过扩展市场安装并确认信任".into());
            }
            if !exists(&path.join("SKILL.md"))? {
                return Err("缺少 SKILL.md".into());
            }
            let package = self.market.workspace_skill(path, &agent.id)?;
            folder.name = package.skills[0].clone();
            folder.description.clone_from(&package.index[0].description);
            folder.issue = package.index[0].missing.join("、");
            folder.can_toggle = true;
            folder.local = Some(package);
            folder.enabled = enabled;
            return Ok(());
        }
        if exists(&path.join("SKILL.md"))? {
            return Err("同一目录不能同时包含 SKILL.md 和 source.json".into());
        }
        let source = reference(path)?;
        let addon = data
            .version(&source.id, &source.version)
            .filter(|_| !source.version.is_empty())
            .ok_or("找不到已安装的扩展版本")?;
        if addon.info.plugin != (kind == "plugins") {
            return Err("扩展引用目录与类型不符".into());
        }
        if next.bindings.contains_key(&source.id) {
            next.addons.retain(|id| id != &source.id);
            for prior in next
                .skill_folders
                .iter_mut()
                .filter(|f| f.reference.as_ref() == Some(&source.id))
            {
                prior.issue = "同一扩展存在重复引用".into();
                prior.enabled = false;
            }
            return Err("同一扩展存在重复引用".into());
        }
        let binding = source.binding(agent);
        let trusted = !needs_trust(addon) || binding.registered.is_some();
        folder.reference = Some(source.id.clone());
        folder.name = addon.info.name.clone();
        folder.enabled = enabled && trusted;
        if enabled && !trusted {
            folder.issue = "需通过扩展市场确认启用此版本".into();
        }
        if folder.enabled {
            next.addons.push(source.id.clone());
        }
        next.bindings.insert(source.id, binding);
        Ok(())
    }

    fn refresh_folders(&self, s: &mut State) {
        let data = &s.saved.data;
        let agents = data
            .agents
            .iter()
            .map(|a| self.scan_agent(data, a))
            .collect::<Vec<_>>();
        s.config.retain(|(agent, id), _| {
            let version = |a: &Agent| a.bindings.get(id).map(|binding| binding.version.clone());
            let new = agents.iter().find(|a| &a.id == agent).and_then(version);
            new.is_some()
                && new
                    == data
                        .agents
                        .iter()
                        .find(|a| &a.id == agent)
                        .and_then(version)
        });
        if agents != data.agents {
            self.changed();
        }
        s.saved.data.agents = agents;
    }

    fn migrate_folders(&self, data: &Library, changes: &mut FolderChanges) -> Result<()> {
        for agent in &data.agents {
            directories::check_owner(&self.root, agent)?;
            let root = self.root.join("agents").join(&agent.english_name);
            // A previous interrupted migration may already have published a reference.
            let present = entries(&root)?
                .iter()
                .filter_map(|dir| reference(dir).ok().map(|r| r.id))
                .collect::<HashSet<_>>();
            for (id, binding) in &agent.bindings {
                if present.contains(id) {
                    continue;
                }
                let Some(addon) = data.version(id, &binding.version) else {
                    continue;
                };
                let dir = changes.insert(&root, addon)?;
                changes.set(
                    &dir,
                    &Source::from_binding(id, binding),
                    agent.addons.contains(id),
                )?;
            }
        }
        Ok(())
    }
}

impl SkillFolders for Workspace {
    fn init_folders(&self) -> Result<()> {
        let mut s = self.lock()?;
        let mut changes = FolderChanges::default();
        let legacy = s.saved.extension_grants.is_none();
        if let Some(mut grants) = s.saved.extension_grants.take() {
            for agent in &mut s.saved.data.agents {
                agent.bindings = grants.remove(&agent.id).unwrap_or_default();
            }
        } else {
            s.saved.data.migrate_bindings();
            self.migrate_folders(&s.saved.data, &mut changes)?;
        }
        self.refresh_folders(&mut s);
        if legacy {
            self.store(&s.saved)?;
        }
        changes.commit();
        Ok(())
    }

    fn skill_state(&self) -> Result<MutexGuard<'_, State>> {
        let mut s = self.lock()?;
        self.refresh_folders(&mut s);
        Ok(s)
    }

    fn stage_folders(&self, old: &Library, next: &Library) -> Result<FolderChanges> {
        let mut changes = FolderChanges::default();
        for agent in &next.agents {
            let Some(before) = old.agents.iter().find(|a| a.id == agent.id) else {
                continue;
            };
            if agent.bindings == before.bindings && agent.addons == before.addons {
                continue;
            }
            directories::check_owner(&self.root, agent)?;
            let root = self.root.join("agents").join(&agent.english_name);
            for id in before.bindings.keys().chain(
                agent
                    .bindings
                    .keys()
                    .filter(|k| !before.bindings.contains_key(*k)),
            ) {
                let enabled = agent.addons.contains(id);
                let prior = before.bindings.get(id);
                let new = agent.bindings.get(id);
                if prior == new && before.addons.contains(id) == enabled {
                    continue;
                }
                let path = if let Some(binding) = prior {
                    let folder = before
                        .skill_folders
                        .iter()
                        .find(|f| f.reference.as_ref() == Some(id))
                        .ok_or("扩展目录已变化，请刷新")?;
                    let path = root.join(&folder.folder);
                    directory(path.parent().ok_or("无效的扩展目录")?)?;
                    directory(&path)?;
                    let current = reference(&path)?;
                    if current != Source::from_binding(id, binding)
                        || exists(&path.join("SKILL.md"))?
                    {
                        return Err("扩展引用已变更，请刷新".into());
                    }
                    path
                } else {
                    let addon = next
                        .version(id, &new.ok_or("缺少版本")?.version)
                        .ok_or("找不到已安装的版本")?;
                    changes.insert(&root, addon)?
                };
                if let Some(binding) = new {
                    changes.set(&path, &Source::from_binding(id, binding), enabled)?;
                } else {
                    changes.remove(&path)?;
                }
            }
        }
        Ok(changes)
    }

    fn toggle_folder(&self, agent: &str, folder: &str, enable: bool) -> Result<()> {
        let s = self.skill_state()?;
        let owner = s
            .saved
            .data
            .agents
            .iter()
            .find(|a| a.id == agent)
            .ok_or("智能体已移除")?;
        let entry = owner
            .skill_folders
            .iter()
            .find(|f| f.folder == folder && f.local.is_some())
            .ok_or("工作空间技能已变化，请刷新")?;
        if enable && !entry.enabled {
            let mut candidate = s.saved.data.configuration();
            let owner = candidate
                .agents
                .iter_mut()
                .find(|a| a.id == agent)
                .ok_or("智能体已移除")?;
            if let Some(item) = owner.skill_folders.iter_mut().find(|f| f.folder == folder) {
                item.enabled = true;
            }
            candidate.check_conflicts(agent)?;
        }
        let path = self
            .root
            .join("agents")
            .join(&owner.english_name)
            .join(&entry.folder);
        let mut changes = FolderChanges::default();
        changes.toggle(&path, enable)?;
        changes.commit();
        self.changed();
        Ok(())
    }
}

// Include workspaces created while the app was closed. They may not yet
// appear in the manifest, but refresh_profiles will discover them on load.
pub(in crate::workspace) fn pause_restored(root: &Path) -> Result<()> {
    let parent = root.join("agents");
    if !exists(&parent)? {
        return Ok(());
    }
    directory(&parent)?;
    let mut changes = FolderChanges::default();
    for item in fs::read_dir(parent).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        if !item.file_type().map_err(|e| e.to_string())?.is_dir()
            || item.file_name().to_string_lossy().starts_with('.')
        {
            continue;
        }
        for skill in entries(&item.path())? {
            changes.toggle(&skill, false)?;
        }
    }
    changes.commit();
    Ok(())
}
