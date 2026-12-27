//! Mount the studio's agents/ directory inside the existing file tools.
//! Unregistered directories reserve their names but never expose their files.
use super::*;
use FileCommand::*;

pub(super) fn requires_all(name: &str, args: &Value) -> bool {
    let root = args["root"].as_str().unwrap_or("self");
    let path = args["path"].as_str().unwrap_or_default();
    root == "agents"
        || root.starts_with("agent:")
        || (root == "self"
            && (mounted(path)
                || (!FileTools::is_read(name) && path.eq_ignore_ascii_case(profiles::CONFIG))))
}

fn mounted(path: &str) -> bool {
    path == "agents" || path.starts_with("agents/")
}

pub(super) fn mount_path<'a>(root: &str, path: &'a str) -> Option<&'a str> {
    match root {
        "self" if mounted(path) => Some(path.strip_prefix("agents/").unwrap_or("")),
        "agents" => Some(path),
        _ => None,
    }
}

impl FileCommand {
    pub(super) fn location(&mut self) -> (&mut Option<String>, &mut String) {
        match self {
            List { root, path } | Search { root, path, .. } => (root, path.get_or_insert_default()),
            Read { root, path }
            | Create { root, path, .. }
            | FileCommand::Write { root, path, .. }
            | Edit { root, path, .. }
            | Delete { root, path }
            | Move { root, path, .. } => (root, path),
        }
    }

    // Keep all ordinary I/O relative to a single checked workspace handle.
    pub(super) fn resolve(&mut self, all: bool) -> FileResult<Option<String>> {
        let list = matches!(self, List { .. } | Search { .. });
        let (root, path) = self.location();
        let selected = root.as_deref().unwrap_or("self");
        let Some(relative) = mount_path(selected, path) else {
            if selected == "self" && matches!(self, Move {destination,..} if mounted(destination)) {
                return Err("只能在同一工作空间内移动文件".into());
            }
            return Ok(None);
        };
        if !all {
            return Err(FileError::new(
                FileIssue::PermissionDenied,
                "未授权访问 agents/ 目录",
            ));
        }
        let relative = relative.strip_suffix('/').unwrap_or(relative);
        if relative.is_empty() {
            *root = Some("agents".into());
            path.clear();
            return Ok(None);
        }
        let (name, tail) = relative.split_once('/').unwrap_or((relative, ""));
        if !directories::valid(name) || relative.contains("//") {
            return Err(FileError::new(
                FileIssue::InvalidName,
                "目录名须为小写英文名，以字母开头，可含数字和连字符，最多 64 个字符",
            ));
        }
        let prefix = if selected == "self" {
            format!("agents/{name}")
        } else {
            name.to_owned()
        };
        if tail.is_empty() && !list {
            let source = name.to_owned();
            *root = Some("agents".into());
            *path = source;
            if let Move { destination, .. } = self
                && prefix.starts_with("agents/")
            {
                *destination = destination
                    .strip_prefix("agents/")
                    .ok_or("目标必须位于 agents/ 目录内")?
                    .to_owned();
            }
            return Ok(None);
        }
        let new_root = format!("agent:{name}");
        let tail = tail.to_owned();
        let (root, path) = self.location();
        *root = Some(new_root);
        *path = tail;
        if let Move { destination, .. } = self {
            *destination = destination
                .strip_prefix(&format!("{prefix}/"))
                .ok_or("只能在同一工作空间内移动文件")?
                .to_owned();
        }
        Ok(Some(prefix))
    }
}

impl FileAccess<'_> {
    fn listing(&self, data: &Library, query: Option<&str>) -> Result<Value> {
        let filter = query.unwrap_or_default();
        if query.is_some() && (filter.trim().is_empty() || filter.len() > 512) {
            return Err("搜索文字不能为空，最多 512 字节".into());
        }
        let mut entries = data.agents.iter()
            .filter(|a| a.english_name.contains(filter) || a.name.contains(filter))
            .take(65)
            .map(|a| json!({"path":format!("agents/{}",a.english_name),"kind":"directory","name":a.name,"model_id":a.model}))
            .collect::<Vec<_>>();
        let mut occupied = directories::reserved(&self.host.root, data)?;
        occupied.retain(|name| name.contains(filter));
        let truncated = entries.len() > 64 || occupied.len() > 64;
        entries.truncate(64);
        occupied.truncate(64);
        let models = data
            .models
            .iter()
            .map(|m| json!({"id":m.id,"name":m.name}))
            .collect::<Vec<_>>();
        Ok(json!({"entries":entries,"occupied":occupied,"truncated":truncated,"models":models}))
    }

    pub(super) fn directory_entry(
        &mut self,
        state: &mut State,
        cmd: FileCommand,
    ) -> FileResult<Value> {
        let data = &state.saved.data;
        let find = |name: &str| {
            data.agents
                .iter()
                .find(|a| a.english_name == name)
                .ok_or("找不到该智能体目录")
        };
        match cmd {
            List { .. } => self.listing(data, None).map_err(Into::into),
            Search { query, .. } => self.listing(data, Some(&query)).map_err(Into::into),
            Create {
                path,
                kind: Kind::Directory,
                content: None,
                ..
            } if !path.is_empty() => {
                if path == "main" || data.agents.iter().any(|a| a.english_name == path) {
                    return Err(FileError::new(
                        FileIssue::Registered,
                        "该目录已登记。若是在继续之前的任务，请先核对已有文件，不要重复创建。",
                    ));
                }
                if let Some(next) = directories::alternative(&self.host.root, &path)? {
                    return Err(FileError::new(
                        FileIssue::NameOccupied,
                        format!(
                            "该目录名已被占用，原目录未改动。可用 agents/{next}，显示名仍可按用户要求写入 agent.json。"
                        ),
                    ));
                }
                let agent = Agent {
                    name: path.chars().take(40).collect(),
                    english_name: path.clone(),
                    model: self.actor.model.clone(),
                    ..Default::default()
                };
                self.created_agent = Some(self.host.save_agent(state, agent)?.id);
                Ok(
                    json!({"created":format!("agents/{path}"), "existing_files":["agent.json","IDENTITY.md","SOUL.md","AGENTS.md"]}),
                )
            }
            Move {
                path, destination, ..
            } => {
                let mut agent = find(&path)?.clone();
                let new = destination.strip_suffix('/').unwrap_or(&destination);
                if agent.id == "main" || !directories::valid(new) || new == "main" || new == path {
                    return Err("请使用未被占用的小写英文名，main 目录固定".into());
                }
                agent.english_name = new.to_owned();
                self.host.save_agent(state, agent)?;
                Ok(json!({"moved":format!("agents/{path}"),"destination":format!("agents/{new}")}))
            }
            Delete { path, .. } => {
                let agent = find(&path)?;
                if agent.id == "main" || agent.id == self.actor.id {
                    return Err("不能删除 main 或正在执行操作的智能体".into());
                }
                let id = agent.id.clone();
                let trash = directories::trash_path(agent);
                self.host.change_locked(
                    state,
                    Request::Delete {
                        kind: "agent".into(),
                        id,
                    },
                )?;
                Ok(json!({"deleted":format!("agents/{path}"),"trash":trash}))
            }
            _ => Err(FileError::new(
                FileIssue::DirectoryRequired,
                "请在 agents/ 下使用 create 并指定 kind=directory 和未占用的小写英文名",
            )),
        }
    }
}
