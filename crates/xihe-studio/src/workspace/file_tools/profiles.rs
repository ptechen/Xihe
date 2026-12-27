//! agent.json is the editable, non-secret part of an agent's settings.
//! IDs, permissions, installed plugins and model credentials stay with the host.
use super::*;
use std::path::Path;
use storage::Change;

pub(super) const CONFIG: &str = "agent.json";

pub(in crate::workspace) trait WorkspaceProfiles {
    fn refresh_profiles(&self, legacy: &[String]) -> Result<()>;
    fn store_changes(&self, old: &Library, saved: &LibraryFile) -> Result<()>;
}

fn render(agent: &Agent) -> String {
    format!("{}\n", json!({"name":agent.name,"model_id":agent.model}))
}

fn apply(agent: &mut Agent, content: &str, data: &Library) -> Result<()> {
    let mut profile: HashMap<String, String> = serde_json::from_str(content)
        .map_err(|_| "agent.json 须为 JSON 对象，仅支持 name 和 model_id 两个字符串字段")?;
    if let Some(name) = profile.remove("name") {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return Err("智能体名称不能为空，最多 40 字".into());
        }
        agent.name = name.to_owned();
    }
    if let Some(model) = profile.remove("model_id") {
        if !model.is_empty() && !data.models.iter().any(|m| m.id == model) {
            return Err("请选择已有模型，请用 list 查看 agents 目录".into());
        }
        agent.model = model;
    }
    if !profile.is_empty() {
        return Err("agent.json 仅支持 name 和 model_id".into());
    }
    Ok(())
}

fn open(path: &Path) -> Result<Files> {
    let dir = Dir::open_ambient_dir(path, ambient_authority()).map_err(|e| e.to_string())?;
    Ok(Files { dir, agent: true })
}

fn read(files: &Files) -> Result<Option<String>> {
    match files.dir.symlink_metadata(CONFIG) {
        Ok(_) => storage::read_text(&files.dir, CONFIG)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn replace(files: &Files, content: String) -> Result<()> {
    files
        .save(
            CONFIG,
            Change::Write {
                content,
                append: false,
            },
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn restore(files: &Files, before: Option<String>) -> Result<()> {
    if let Some(content) = before {
        replace(files, content)
    } else {
        files.dir.remove_file(CONFIG).map_err(|e| e.to_string())
    }
}

impl FileAccess<'_> {
    pub(super) fn update_profile(
        &self,
        state: &mut State,
        name: &str,
        files: &Files,
        cmd: FileCommand,
    ) -> Result<Value> {
        if !self.all {
            return Err("修改工作空间配置需要 agents/ 目录权限".into());
        }
        let change = match cmd {
            FileCommand::Write {
                content, append, ..
            } => Change::Write { content, append },
            FileCommand::Edit {
                old_text, content, ..
            } => Change::Edit { old_text, content },
            _ => return Err("请使用 write 或 edit 修改 agent.json，不能移动或删除该配置".into()),
        };
        let data = &state.saved.data;
        let index = data
            .agents
            .iter()
            .position(|a| a.english_name == name)
            .ok_or("未找到智能体")?;
        let mut agent = data.agents[index].clone();
        let before = read(files)?;
        let content = change.apply(before.as_deref()).map_err(|e| e.to_string())?;
        if content.len() > 64 * 1024 {
            return Err("agent.json 不能超过 64 KiB".into());
        }
        apply(&mut agent, &content, data)?;
        // Retain the exact JSON so future edits can match its whitespace and field order.
        let bytes = content.len();
        replace(files, content)?;
        let previous = std::mem::replace(&mut state.saved.data.agents[index], agent);
        if let Err(error) = self.host.store(&state.saved) {
            state.saved.data.agents[index] = previous;
            restore(files, before)?;
            return Err(error);
        }
        Ok(json!({"saved":true,"path":format!("agents/{name}/{CONFIG}"),"bytes":bytes}))
    }
}

fn discover(root: &Path, data: &Library, name: String) -> Result<Option<Agent>> {
    let path = root.join("agents").join(&name);
    if name == "main"
        || !directories::valid(&name)
        || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        || directories::owner(&path)?.is_some()
    {
        return Ok(None);
    }
    let files = open(&path)?;
    let config = read(&files)?;
    if config.is_none()
        && !["AGENTS.md", "IDENTITY.md"]
            .iter()
            .any(|doc| storage::read_text(&files.dir, doc).is_ok())
    {
        return Ok(None);
    }
    let mut agent = Agent {
        id: Uuid::new_v4().to_string(),
        name: name.chars().take(40).collect(),
        english_name: name,
        model: data
            .agents
            .iter()
            .find(|a| a.id == "main")
            .map(|a| a.model.clone())
            .unwrap_or_default(),
        ..Default::default()
    };
    if let Some(content) = &config {
        apply(&mut agent, content, data)?;
    }
    agent.initialize_workspace(root, true)?;
    if config.is_none() {
        files
            .save(CONFIG, Change::Create(render(&agent)))
            .map_err(|e| e.to_string())?;
    }
    directories::mark(&path, &agent.id)?;
    Ok(Some(agent))
}

impl WorkspaceProfiles for Workspace {
    fn refresh_profiles(&self, legacy: &[String]) -> Result<()> {
        let mut state = self.lock()?;
        let data = &state.saved.data;
        let mut agents = data.agents.clone();
        let parent = self.root.join("agents");
        if agents.is_empty() && !parent.try_exists().map_err(|e| e.to_string())? {
            return Ok(());
        }
        if !fs::symlink_metadata(&parent).is_ok_and(|m| m.is_dir()) {
            return Err("智能体目录不可用".into());
        }
        for agent in &mut agents {
            let mut refresh = || -> Result<()> {
                let files = open(self.files(agent)?.path())?;
                if let Some(content) = read(&files)? {
                    let mut updated = agent.clone();
                    apply(&mut updated, &content, data)?;
                    // A legacy prompt means that the previous migration did not finish.
                    // In that case keep the original library’s display name and model.
                    if legacy.contains(&agent.id) && updated != *agent {
                        replace(&files, render(agent))?;
                    } else {
                        *agent = updated;
                    }
                } else {
                    files
                        .save(CONFIG, Change::Create(render(agent)))
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            };
            if let Err(error) = refresh() {
                eprintln!("忽略无效的工作空间配置 {}，{error}", agent.english_name);
            }
        }
        for item in fs::read_dir(parent).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if agents.iter().any(|a| a.english_name == name) {
                continue;
            }
            match discover(&self.root, data, name) {
                Ok(Some(agent)) => agents.push(agent),
                Ok(None) => (),
                Err(error) => eprintln!("跳过无效的智能体目录，{error}"),
            }
        }
        if agents != data.agents {
            let old = std::mem::replace(&mut state.saved.data.agents, agents);
            if let Err(error) = self.store(&state.saved) {
                for a in state.saved.data.agents.iter().skip(old.len()) {
                    if directories::check_owner(&self.root, a).is_ok() {
                        let _ = fs::remove_file(
                            self.root
                                .join("agents")
                                .join(&a.english_name)
                                .join(".xihe-id"),
                        );
                    }
                }
                state.saved.data.agents = old;
                return Err(error);
            }
        }
        Ok(())
    }

    fn store_changes(&self, old: &Library, saved: &LibraryFile) -> Result<()> {
        let folders = self.stage_folders(old, &saved.data)?;
        let mut undo = Vec::new();
        let result = (|| {
            for agent in &saved.data.agents {
                let previous = old.agents.iter().find(|a| a.id == agent.id);
                if previous.is_some_and(|a| a.name == agent.name && a.model == agent.model) {
                    continue;
                }
                let files = open(self.files(agent)?.path())?;
                let before = read(&files)?;
                if let Some(ref body) = before {
                    let mut current = previous.ok_or("目录中已有配置文件")?.clone();
                    apply(&mut current, body, old)?;
                    if Some(&current) != previous {
                        return Err("配置文件已在外部修改，请刷新后重试".into());
                    }
                }
                replace(&files, render(agent))?;
                undo.push((files, before));
            }
            self.persist(saved, Some(old), None, None)
        })();
        if result.is_err() {
            for (files, body) in undo {
                restore(&files, body)?;
            }
        } else {
            folders.commit();
        }
        result
    }
}
