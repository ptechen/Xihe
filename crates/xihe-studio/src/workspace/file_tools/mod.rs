//! Agent-independent file operations. The host resolves every root, including
//! those selected by an unattended job, against its own current grants.
mod binding;
mod catalog;
#[cfg(test)]
mod integration;
mod profiles;
pub(crate) use binding::{FileApproval, FileDecision, FileTools, UseFiles};
pub(super) use profiles::WorkspaceProfiles;

#[cfg(test)]
mod tests;

use super::*;
#[cfg(test)]
use xihe_ecs_agent::agent_llm::ToolDescriptor;
pub(crate) use xihe_ecs_agent::agent_workspace::allowed_name;
pub(super) use xihe_files::validate_grants;
use xihe_files::{
    ExecuteCommand, FileCommand, FileError, FileOperations, FileResult, Files, Kind, descriptors,
    mount_path,
};

pub(crate) struct FileOutput {
    pub payload: Value,
    // Produced only by a successful registration. Never sent to the model.
    pub created_agent: Option<String>,
}

pub(super) struct FileAccess<'a> {
    created_agent: Option<String>,
    pub host: &'a Workspace,
    pub actor: &'a Agent,
    pub all: bool,
    pub external: &'a [String],
}

impl FileAccess<'_> {
    fn roots(&self, agents: &[Agent]) -> Vec<Value> {
        let mut roots = vec![json!({"root":"self","name":self.actor.name})];
        for a in agents.iter().filter(|a| a.id != self.actor.id) {
            roots.push(json!({"root":format!("agent:{}",a.english_name),"name":a.name}));
        }
        for (i, path) in self.external.iter().enumerate() {
            roots.push(json!({"root":format!("dir:{}",i+1),"name":std::path::Path::new(path).file_name().and_then(|s|s.to_str())}));
        }
        roots
    }

    fn files(&self, root: &str, agents: &[Agent]) -> Result<Files> {
        if root.starts_with("dir:") {
            return Files::external(&self.host.root, self.external, root);
        }
        let a = if root == "self" {
            self.actor
        } else {
            let name = root
                .strip_prefix("agent:")
                .ok_or("请用 list 核对允许的根目录")?;
            agents
                .iter()
                .find(|a| a.english_name == name)
                .ok_or("未授权该智能体的工作空间")?
        };
        Files::workspace(self.host.files(a)?.path()).map_err(|_| "无法打开授权目录".into())
    }

    fn execute(&mut self, state: &mut State, mut cmd: FileCommand) -> FileResult<Value> {
        let prefix = cmd.resolve(self.all)?;
        let is_read = matches!(cmd, FileCommand::Read { .. });
        let (root, path) = cmd.location();
        let root = root.as_deref().unwrap_or("self");
        if root == "agents" {
            return self.directory_entry(state, cmd);
        }
        let agents = if self.all {
            state.saved.data.agents.as_slice()
        } else {
            &[]
        };
        let files = self.files(root, agents)?;
        if files.is_workspace() && path.eq_ignore_ascii_case(xihe_files::PROFILE) && !is_read {
            let target = root
                .strip_prefix("agent:")
                .unwrap_or(&self.actor.english_name)
                .to_owned();
            return self
                .update_profile(state, &target, &files, cmd)
                .map_err(Into::into);
        }
        if let FileCommand::Move { destination, .. } = &cmd
            && files.is_workspace()
            && destination.eq_ignore_ascii_case(xihe_files::PROFILE)
        {
            return Err("不能移动到工作空间配置文件".into());
        }
        let changed = !cmd.is_read_only();
        let mut result = files.run(cmd, || self.roots(agents))?;
        if changed {
            self.host.changed();
        }
        if let Some(prefix) = prefix {
            for key in [
                "path",
                "created",
                "moved",
                "destination",
                "deleted",
                "trash",
            ] {
                if let Some(path) = result[key].as_str() {
                    result[key] = json!(format!("{prefix}/{path}"));
                }
            }
            if let Some(entries) = result["entries"].as_array_mut() {
                for entry in entries {
                    if let Some(path) = entry["path"].as_str() {
                        entry["path"] = json!(format!("{prefix}/{path}"));
                    }
                }
            }
        }
        Ok(result)
    }
}
