//! Bind tools to the calling agent and model. Only the host supplies grants.
use super::*;
use xihe_ecs_agent::agent_llm::ToolCall;

#[derive(Clone)]
pub(crate) struct FileTools {
    host: Arc<Workspace>,
    actor: String,
    model: String,
    interactive: bool,
    access: Access,
}

#[derive(Clone, PartialEq, Eq)]
struct Access {
    scope: ChatFileScope,
    roots: Vec<String>,
}

pub(crate) trait UseFiles {
    fn register(&self, tools: &mut Toolbox);
    fn execute(&self, name: &str, call: &ToolCall, approved: bool) -> FileResult<Value>;
}

impl FileTools {
    pub(crate) fn needs_approval(&self, name: &str, call: &ToolCall) -> bool {
        if !self.interactive || self.access.scope == ChatFileScope::All {
            return false;
        }
        let args = &call.arguments;
        if catalog::uses_mount(args) {
            return true;
        }
        self.access.scope == ChatFileScope::Ask
            && !matches!(name, "list" | "read" | "search")
            && args["root"].as_str().unwrap_or("self") == "self"
    }

    pub(crate) fn own_only(&self) -> bool {
        self.access.scope != ChatFileScope::All && self.access.roots.is_empty()
    }

    pub(in crate::workspace) fn bind(
        host: &Arc<Workspace>,
        data: &Library,
        actor: &Agent,
        interactive: bool,
    ) -> Option<Self> {
        Some(Self {
            host: host.clone(),
            actor: actor.id.clone(),
            model: actor.model.clone(),
            interactive,
            access: Self::access(data, actor, interactive)?,
        })
    }

    fn access(data: &Library, actor: &Agent, interactive: bool) -> Option<Access> {
        if actor.scene != Scene::Standard {
            return None;
        }
        let connections = data.desk(&actor.id, &actor.model).map(|d| &d.connections);
        let scope = if interactive {
            connections.map(|c| c.chat_files).unwrap_or_default()
        } else {
            match connections.map(|c| c.agent_writes).unwrap_or_default() {
                AgentWriteScope::Off => return None,
                AgentWriteScope::Own => ChatFileScope::Own,
                AgentWriteScope::All => ChatFileScope::All,
            }
        };
        Some(Access {
            scope,
            roots: connections
                .map(|c| c.file_roots.clone())
                .unwrap_or_default(),
        })
    }
}

impl UseFiles for FileTools {
    fn register(&self, tools: &mut Toolbox) {
        for mut tool in descriptors(self.access.scope == ChatFileScope::All || self.interactive) {
            let name = tool.name.clone();
            while tools.descriptors.iter().any(|d| d.name == tool.name) {
                tool.name.insert_str(0, "xihe_");
            }
            tools.local_tools.insert(tool.name.clone(), name);
            tools.descriptors.push(tool);
        }
    }

    fn execute(&self, name: &str, call: &ToolCall, approved: bool) -> FileResult<Value> {
        if !call.arguments.is_object() {
            return Err(FileError::new(
                FileIssue::InvalidArguments,
                "工具需要对象参数",
            ));
        }
        if self.needs_approval(name, call) && !approved {
            return Err("本次文件操作未获确认".into());
        }
        let mut state = self.host.lock()?;
        let actor = if self.interactive {
            state.bound(&self.actor, &self.model)?.clone()
        } else {
            state.pinned(&self.actor, &self.model)?
        };
        let data = &state.saved.data;
        if Self::access(data, &actor, self.interactive).as_ref() != Some(&self.access) {
            return Err("权限已变更，请重新发起".into());
        }
        let args = json!({(name):call.arguments});
        let command = serde_json::from_value(args).map_err(|_| {
            FileError::new(
                FileIssue::InvalidArguments,
                "未授权操作或参数无效，请核对工具定义",
            )
        })?;
        FileAccess {
            host: &self.host,
            actor: &actor,
            all: self.access.scope == ChatFileScope::All
                || (self.interactive && approved && catalog::uses_mount(&call.arguments)),
            external: &self.access.roots,
        }
        .execute(&mut state, command)
    }
}
