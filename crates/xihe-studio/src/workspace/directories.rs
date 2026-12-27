//! Human-readable workspace names are independent of the IDs in rooms and grants.
use super::*;
use std::{collections::HashSet, io::ErrorKind, path::Path};
use xihe_ecs_agent::agent_workspace::AgentWorkspace;

pub(super) trait AgentDirectories {
    fn prepare_directories(&mut self, root: &Path) -> Result<bool>;
}

pub(super) trait SaveAgent {
    fn save_agent(&self, state: &mut State, agent: Agent) -> Result<Agent>;
}

const OWNER: &str = ".xihe-id";

pub(super) fn ensure_work_folder(root: &Path) -> Result<()> {
    ensure_directory(&root.join("plugins"))?;
    ensure_directory(&root.join("workspace"))
}

pub(super) fn ensure_directory(path: &Path) -> Result<()> {
    if !directory(path)? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn valid(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        && !matches!(name, "con" | "prn" | "aux" | "nul")
        && !(name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.ends_with(|c: char| c.is_ascii_digit()))
}

fn slug(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase()
}

fn explicit(text: &str) -> Result<String> {
    let name = slug(text);
    if !text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'_'))
        || !valid(&name)
        || name == "main"
    {
        return Err("英文名须以字母开头，限 64 个英文字母、数字或连字符，main 为保留名".into());
    }
    Ok(name)
}

fn generated(display: &str, taken: &HashSet<String>) -> String {
    let mut base = slug(&deunicode::deunicode(display));
    base.truncate(56);
    let base = base.trim_end_matches('-');
    let base = if valid(base) && base != "main" {
        base
    } else {
        "assistant"
    };
    let mut name = base.to_owned();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base}-{n}");
        n += 1;
    }
    name
}

fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(format!("工作空间目录不能是链接或文件，{}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

// Store the ID inside the directory before moving it. An interrupted rename
// can then be recovered even if the library still contains the old name.
pub(super) fn mark(path: &Path, id: &str) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path).map_err(|e| e.to_string())?;
    tmp.write_all(id.as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    tmp.persist_noclobber(path.join(OWNER))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn move_directory(parent: &Path, old: &str, new: &str) -> Result<()> {
    let from = parent.join(old);
    let to = parent.join(new);
    if !directory(parent)? || !directory(&from)? {
        return Err("找不到原工作空间目录".into());
    }
    if directory(&to)? {
        return Err(format!("英文名 {new} 对应的目录已存在，请更换英文名"));
    }
    fs::rename(&from, &to).map_err(|e| format!("无法移动智能体工作空间，{e}"))
}

pub(super) fn owner(path: &Path) -> Result<Option<String>> {
    let marker = path.join(OWNER);
    match fs::symlink_metadata(&marker) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= 128 => fs::read_to_string(marker)
            .map(Some)
            .map_err(|e| e.to_string()),
        _ => Err("智能体目录标记无效".into()),
    }
}

// Do not silently recreate a workspace moved externally or read another agent's
// files while the host still has a stale directory name.
pub(super) fn check_owner(root: &Path, agent: &Agent) -> Result<()> {
    let parent = root.join("agents");
    let path = parent.join(&agent.english_name);
    if !directory(&parent)? || !directory(&path)? {
        return Err("找不到工作空间目录，请重新打开工作室".into());
    }
    match owner(&path)? {
        Some(id) if id == agent.id => Ok(()),
        None if agent.id == "main" => Ok(()),
        _ => Err("智能体工作空间归属已变更，请核对目录".into()),
    }
}

pub(super) fn alternative(root: &Path, requested: &str) -> Result<Option<String>> {
    let taken = DirectoryIndex::scan(&root.join("agents"))?.present;
    Ok(taken
        .contains(requested)
        .then(|| generated(requested, &taken)))
}

pub(super) fn reserved(root: &Path, data: &Library) -> Result<Vec<String>> {
    let mut names = DirectoryIndex::scan(&root.join("agents"))?.present;
    for agent in &data.agents {
        names.remove(&agent.english_name);
    }
    let mut names: Vec<_> = names.into_iter().filter(|s| valid(s)).collect();
    names.sort_unstable();
    Ok(names)
}

pub(super) fn trash_path(agent: &Agent) -> String {
    format!("agents/.xihe-trash/{}/{}", agent.id, agent.english_name)
}

pub(super) struct Archive {
    source: PathBuf,
    target: PathBuf,
}

impl Archive {
    pub(super) fn stage(root: &Path, agent: &Agent) -> Result<Self> {
        if agent.id == "main" {
            return Err("羲和助手的 main 目录不能删除".into());
        }
        check_owner(root, agent)?;
        let trash = root.join("agents/.xihe-trash");
        ensure_directory(&trash)?;
        ensure_directory(&trash.join(&agent.id))?;
        let source = root.join("agents").join(&agent.english_name);
        let target = root.join(trash_path(agent));
        if directory(&target)? {
            return Err("回收站中已有同名目录".into());
        }
        fs::rename(&source, &target).map_err(|e| e.to_string())?;
        Ok(Self { source, target })
    }

    pub(super) fn rollback(self) -> Result<()> {
        if directory(&self.source)? {
            return Err("原工作空间已被占用，请从回收站还原".into());
        }
        fs::rename(self.target, self.source).map_err(|e| e.to_string())
    }
}

#[derive(Default)]
struct DirectoryIndex {
    present: HashSet<String>,
    owned: HashMap<String, String>,
}

impl DirectoryIndex {
    fn scan(parent: &Path) -> Result<Self> {
        let mut index = Self::default();
        if !directory(parent)? {
            return Ok(index);
        }
        for item in fs::read_dir(parent).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            let name = item.file_name().to_string_lossy().into_owned();
            index.present.insert(name.to_ascii_lowercase());
            if item.file_type().map_err(|e| e.to_string())?.is_dir()
                && let Some(id) = owner(&item.path())?
                && (name == "main" && id != "main" || index.owned.insert(id, name).is_some())
            {
                return Err("工作空间目录归属冲突，请先核对目录".into());
            }
        }
        Ok(index)
    }
}

impl AgentDirectories for Library {
    fn prepare_directories(&mut self, root: &Path) -> Result<bool> {
        let parent = root.join("agents");
        let DirectoryIndex { present, owned } = DirectoryIndex::scan(&parent)?;
        let mut taken = present.clone();
        let mut ids = HashSet::new();
        for a in &self.agents {
            if a.id.is_empty()
                || a.id.len() > 128
                || !a
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || !ids.insert(a.id.to_ascii_lowercase())
            {
                return Err("智能体 ID 无效或重复".into());
            }
            taken.insert(a.id.to_ascii_lowercase());
            taken.insert(a.english_name.clone());
        }
        let mut changed = false;
        for agent in &mut self.agents {
            let old = &agent.english_name;
            let name = if agent.id == "main" {
                "main".to_owned()
            } else if let Some(current) = owned.get(&agent.id)
                && !(old.is_empty() && current == &agent.id)
            {
                if !valid(current)
                    || current == "main"
                    || (!old.is_empty() && old != current && present.contains(old))
                {
                    return Err(format!("请检查「{}」的工作空间目录", agent.name));
                }
                current.clone()
            } else if valid(old)
                && !present.contains(old)
                && directory(&parent.join(".xihe-trash"))?
                && directory(&parent.join(".xihe-trash").join(&agent.id))?
                && directory(&root.join(trash_path(agent)))?
                && owner(&root.join(trash_path(agent)))?.as_ref() == Some(&agent.id)
            {
                // The process stopped after the rename but before the library transaction committed.
                fs::rename(root.join(trash_path(agent)), parent.join(old))
                    .map_err(|e| e.to_string())?;
                old.clone()
            } else if old.is_empty() {
                let name = generated(&agent.name, &taken);
                let original = AgentWorkspace::open(root, &agent.id).map_err(|e| e.to_string())?;
                if !owned.contains_key(&agent.id) {
                    mark(original.path(), &agent.id)?;
                }
                move_directory(&parent, &agent.id, &name)?;
                name
            } else {
                return Err(format!(
                    "找不到「{}」的工作空间，请检查 agents/{old}",
                    agent.name
                ));
            };
            changed |= old != &name;
            taken.insert(name.clone());
            agent.english_name = name;
        }
        Ok(changed)
    }
}

impl SaveAgent for Workspace {
    fn save_agent(&self, state: &mut State, mut agent: Agent) -> Result<Agent> {
        let mut data = state.saved.data.configuration();
        agent.name = agent.name.trim().to_owned();
        if agent.name.is_empty()
            || agent.name.chars().count() > 40
            || agent.name.chars().any(char::is_control)
        {
            return Err("智能体名称不能为空，最多 40 字".into());
        }
        if agent.legacy_prompt.is_some() {
            return Err("请在智能体工作空间的 AGENTS.md 中编辑工作规则".into());
        }
        if !agent.model.is_empty() && !data.models.iter().any(|m| m.id == agent.model) {
            return Err("请选择已有模型".into());
        }
        let parent = self.root.join("agents");
        if !directory(&parent)? {
            return Err("找不到智能体目录".into());
        }
        let requested = agent.english_name.trim();
        if !requested.is_empty() && agent.id != "main" {
            let name = explicit(requested)?;
            if data
                .agents
                .iter()
                .any(|other| other.id != agent.id && other.english_name == name)
            {
                return Err("该英文名已被占用，请更换英文名".into());
            }
            agent.english_name = name;
        } else if agent.id == "main" && !requested.is_empty() && requested != "main" {
            return Err("羲和助手的工作空间固定为 main".into());
        } else {
            agent.english_name.clear();
        }
        if agent.id.is_empty() {
            agent.id = Uuid::new_v4().to_string();
            agent.skill_folders.clear();
            agent.addons.clear();
            agent.bindings.clear();
            if agent.english_name.is_empty() {
                let mut taken = DirectoryIndex::scan(&parent)?.present;
                taken.extend(data.agents.iter().map(|a| a.english_name.clone()));
                agent.english_name = generated(&agent.name, &taken);
            }
            // Reserve a new, private directory exclusively until the manifest commits.
            let mut builder = tempfile::Builder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(fs::Permissions::from_mode(0o700));
            }
            let dir = builder
                .prefix(&agent.english_name)
                .rand_bytes(0)
                .tempdir_in(&parent)
                .map_err(|e| match e.kind() {
                    ErrorKind::AlreadyExists => "该英文名的工作空间已存在，请更换英文名".to_owned(),
                    _ => e.to_string(),
                })?;
            mark(dir.path(), &agent.id)?;
            agent.initialize_workspace(&self.root, true)?;
            data.agents.push(agent.clone());
            self.commit_configuration(state, data)?;
            let _ = dir.keep();
        } else {
            let slot = data
                .agents
                .iter_mut()
                .find(|a| a.id == agent.id)
                .ok_or("未找到智能体")?;
            let old = slot.english_name.clone();
            if agent.english_name.is_empty() {
                agent.english_name.clone_from(&old);
            }
            if agent.english_name != old {
                check_owner(&self.root, slot)?;
            }
            agent.skill_folders.clone_from(&slot.skill_folders);
            agent.addons = slot.addons.clone();
            agent.bindings = slot.bindings.clone();
            *slot = agent.clone();
            let new = &agent.english_name;
            if new != &old {
                if state.bootstrapping.contains(&agent.id) {
                    return Err("请等待首次对话结束后修改英文名".into());
                }
                move_directory(&parent, &old, new)?;
            }
            if let Err(error) = self.commit_configuration(state, data) {
                if new != &old {
                    move_directory(&parent, new, &old)?;
                }
                return Err(error);
            }
        }
        Ok(agent)
    }
}
