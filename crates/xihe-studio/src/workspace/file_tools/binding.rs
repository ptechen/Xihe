//! Bind tools to the calling agent and model. Only the host supplies grants.
use super::*;
use xihe_ecs_agent::agent_llm::ToolCall;

#[derive(Clone)]
pub(crate) struct FileTools {
    host: Arc<Workspace>,
    actor: String,
    model: String,
    interactive: bool,
    mode: PermissionMode,
    access: Access,
}

#[derive(Clone, PartialEq, Eq)]
struct Access {
    scope: ChatFileScope,
    roots: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileDecision {
    Allow,
    Ask,
    Deny,
}

pub(crate) type FileApproval = (ApprovalScope, Value);

pub(crate) trait UseFiles {
    fn approval_scope(&self, name: &str, args: &Value) -> Result<FileApproval>;
    fn permission(&self, name: &str, call: &ToolCall) -> FileDecision;
    fn register(&self, tools: &mut Toolbox);
    fn execute(
        &self,
        name: &str,
        call: &ToolCall,
        approval: Option<&FileApproval>,
    ) -> FileResult<FileOutput>;
}

impl FileTools {
    /// Recheck grants after approval. External directories are only used for
    /// publishing, and an agent can never use a peer's workspace as a root.
    pub(crate) fn artifact_files(&self, root: Option<&str>) -> Result<Files> {
        let state = self.host.lock()?;
        let actor = state.bound(&self.actor, &self.model)?;
        if self.mode == PermissionMode::Plan
            || Self::access(&state.saved.data, actor, self.interactive).as_ref()
                != Some(&self.access)
        {
            return Err("文件权限已变化，请重新发起".into());
        }
        match root {
            None | Some("self") => Files::workspace(self.host.files(actor)?.path())
                .map_err(|_| "无法打开工作空间".into()),
            Some(slot) => Files::external(&self.host.root, &self.access.roots, slot),
        }
    }

    pub(crate) fn set_mode(&mut self, mode: PermissionMode) {
        self.mode = mode;
    }

    pub(crate) fn is_read(name: &str) -> bool {
        matches!(name, "list" | "read" | "search")
    }

    fn offers(&self, name: &str) -> bool {
        match name {
            name if Self::is_read(name) => true,
            "create" | "edit" | "write" | "move" => self.mode != PermissionMode::Plan,
            "delete" => matches!(
                self.mode,
                PermissionMode::Manual | PermissionMode::AcceptEdits
            ),
            _ => false,
        }
    }

    fn can_ask(&self) -> bool {
        self.interactive
            && matches!(
                self.mode,
                PermissionMode::Manual | PermissionMode::AcceptEdits
            )
    }

    fn workspace_edit(name: &str, args: &Value) -> bool {
        let in_workspace = |key: &str| {
            args[key].as_str().is_some_and(|path| {
                path.starts_with("workspace/") && path.split('/').all(allowed_name)
            })
        };
        args["root"].as_str().unwrap_or("self") == "self"
            && in_workspace("path")
            && (name != "move" || in_workspace("destination"))
    }

    // Resolve both the mounted agents/<name>/... form and explicit agent:<name>
    // roots against the same snapshot that will be used for the operation.
    fn agent_path<'a, 'p>(
        &'a self,
        data: &'a Library,
        root: &str,
        path: &'p str,
    ) -> (Option<&'a str>, &'p str) {
        let (name, tail) = if let Some(relative) = mount_path(root, path) {
            let relative = relative.trim_end_matches('/');
            relative.split_once('/').unwrap_or((relative, ""))
        } else if let Some(name) = root.strip_prefix("agent:") {
            (name, path)
        } else {
            return ((root == "self").then_some(self.actor.as_str()), path);
        };
        let target = data
            .agents
            .iter()
            .find(|a| a.english_name == name)
            .map(|a| a.id.as_str());
        (target, tail)
    }

    pub(crate) fn agent_edit_scope(&self, target: &str, profile: bool) -> (ApprovalScope, Value) {
        if profile {
            (
                ApprovalScope::FilePath,
                json!([self.access.scope, "profile", target]),
            )
        } else {
            (
                ApprovalScope::FileRoot,
                json!([self.access.scope, "agent", target]),
            )
        }
    }

    fn scope_in(&self, data: &Library, name: &str, args: &Value) -> FileApproval {
        let root = args["root"].as_str().unwrap_or("self");
        let path = args["path"].as_str().unwrap_or_default();
        if name == "create"
            && args["kind"] == "directory"
            && args["content"].is_null()
            && let Some(relative) = mount_path(root, path)
            && directories::valid(relative.strip_suffix('/').unwrap_or(relative))
        {
            return (ApprovalScope::AgentCreation, json!(self.access.scope));
        }
        let directory = xihe_files::directory(&self.access.roots, root);
        let (target, tail) = self.agent_path(data, root, path);
        if matches!(name, "create" | "write" | "edit") {
            if let Some(directory) = directory {
                return (
                    ApprovalScope::FileRoot,
                    json!([self.access.scope, "directory", directory]),
                );
            }
            if let Some(id) = target
                && !tail.is_empty()
            {
                return self.agent_edit_scope(id, tail.eq_ignore_ascii_case(xihe_files::PROFILE));
            }
        }
        // Path grants must not follow a directory name to its next owner.
        (
            ApprovalScope::FilePath,
            json!([
                name,
                self.access.scope,
                root,
                directory,
                target,
                args["path"],
                args["destination"]
            ]),
        )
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
            mode: PermissionMode::Manual,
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
    fn approval_scope(&self, name: &str, args: &Value) -> Result<FileApproval> {
        let state = self.host.lock()?;
        Ok(self.scope_in(&state.saved.data, name, args))
    }

    // Check the registered built-in name, never a provider-facing alias.
    // Apply mode restrictions even to collaborators with unattended grants.
    fn permission(&self, name: &str, call: &ToolCall) -> FileDecision {
        let args = &call.arguments;
        let write = !Self::is_read(name);
        if !self.offers(name)
            || (self.mode == PermissionMode::Auto && write && !Self::workspace_edit(name, args))
        {
            return FileDecision::Deny;
        }
        if self.access.scope != ChatFileScope::All && catalog::requires_all(name, args) {
            return if self.can_ask() {
                FileDecision::Ask
            } else {
                FileDecision::Deny
            };
        }
        if write
            && self.mode == PermissionMode::Manual
            && self.access.scope == ChatFileScope::Ask
            && args["root"].as_str().unwrap_or("self") == "self"
        {
            return FileDecision::Ask;
        }
        FileDecision::Allow
    }

    fn register(&self, tools: &mut Toolbox) {
        for mut tool in descriptors(self.access.scope == ChatFileScope::All || self.can_ask()) {
            if !self.offers(&tool.name) {
                continue;
            }
            let name = tool.name.clone();
            while tools.descriptors.iter().any(|d| d.name == tool.name) {
                tool.name.insert_str(0, "xihe_");
            }
            tools.local_tools.insert(tool.name.clone(), name);
            tools.descriptors.push(tool);
        }
    }

    fn execute(
        &self,
        name: &str,
        call: &ToolCall,
        approval: Option<&FileApproval>,
    ) -> FileResult<FileOutput> {
        if !call.arguments.is_object() {
            return Err(FileError::new(
                FileIssue::InvalidArguments,
                "工具需要对象参数",
            ));
        }
        match self.permission(name, call) {
            FileDecision::Deny => return Err("当前权限禁止此文件操作".into()),
            FileDecision::Ask if approval.is_none() => return Err("本次文件操作未获确认".into()),
            _ => {}
        }
        let mut state = self.host.lock()?;
        let actor = if self.interactive {
            state.bound(&self.actor, &self.model)?.clone()
        } else {
            state.pinned(&self.actor, &self.model)?
        };
        let data = &state.saved.data;
        if Self::access(data, &actor, self.interactive).as_ref() != Some(&self.access)
            || approval
                .is_some_and(|expected| *expected != self.scope_in(data, name, &call.arguments))
        {
            return Err("权限已变更，请重新发起".into());
        }
        let args = json!({(name):call.arguments});
        let command = serde_json::from_value(args).map_err(|_| {
            FileError::new(
                FileIssue::InvalidArguments,
                "未授权操作或参数无效，请核对工具定义",
            )
        })?;
        let mut access = FileAccess {
            created_agent: None,
            host: &self.host,
            actor: &actor,
            all: self.access.scope == ChatFileScope::All
                || (self.interactive
                    && approval.is_some()
                    && catalog::requires_all(name, &call.arguments)),
            external: &self.access.roots,
        };
        let payload = access.execute(&mut state, command)?;
        Ok(FileOutput {
            payload,
            created_agent: access.created_agent,
        })
    }
}
