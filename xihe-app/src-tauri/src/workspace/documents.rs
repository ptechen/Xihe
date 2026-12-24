//! Only enrich request-local copies. Neither room snapshots nor model-specific
//! knowledge stores should become a second copy of these private files.
use super::*;
use chrono::{Days, Local};
use std::path::Path;
use xihe_ecs_agent::agent_workspace::{
    AgentWorkspace, WorkspaceFile, WorkspaceFiles, WorkspacePrompt,
};

pub(super) trait AgentSetup {
    fn initialize_workspace(&mut self, root: &Path, fresh: bool) -> Result<bool>;
}

impl AgentSetup for Agent {
    fn initialize_workspace(&mut self, root: &Path, fresh: bool) -> Result<bool> {
        let files = AgentWorkspace::open(root, &self.id).map_err(|e| e.to_string())?;
        files
            .initialize(fresh)
            .map_err(|e| format!("无法初始化智能体工作空间，{e}"))?;
        let Some(legacy) = &self.legacy_prompt else {
            return Ok(false);
        };
        if !legacy.trim().is_empty() {
            files.import_rules(legacy).map_err(|e| {
                format!(
                    "无法将「{}」的旧指令迁入 AGENTS.md，原配置已保留。{e}",
                    self.name
                )
            })?;
        }
        self.legacy_prompt = None;
        Ok(true)
    }
}

pub(super) trait RoleDocuments {
    fn import_rules(&self, legacy: &str) -> std::io::Result<()>;
    fn introduction(&self, name: &str) -> std::io::Result<String>;
    fn attach_personal(&self, prompt: &mut String, desk: &mut Desk, memory: bool) -> Result<()>;
    fn first_turn(self, prompt: &mut String) -> Result<Option<FirstTurn>>;
}

impl RoleDocuments for AgentWorkspace {
    fn import_rules(&self, legacy: &str) -> std::io::Result<()> {
        let current = self.read(WorkspaceFile::Rules)?;
        // A restart can occur between the Markdown rename and the library commit.
        // Compare complete lines so a substring of a different rule is not lost.
        if format!("\n{}\n", current.trim()).contains(&format!("\n{}\n", legacy.trim())) {
            return Ok(());
        }
        let merged = if current.is_empty() {
            legacy.to_owned()
        } else {
            format!("{legacy}\n\n{current}")
        };
        self.save(WorkspaceFile::Rules, &current, &merged)
    }

    fn introduction(&self, name: &str) -> std::io::Result<String> {
        let identity = self.identity(name)?;
        let mut first = None;
        for line in identity.lines().map(str::trim) {
            if line.is_empty() || line.starts_with(['#', '<', '`']) {
                continue;
            }
            let line = line.trim_start_matches(['-', '*', ' ']);
            if let Some((key, value)) = line.split_once(['：', ':']) {
                let key = key.trim_matches(['*', ' ']);
                if matches!(key, "名称" | "名字") || key.eq_ignore_ascii_case("name") {
                    continue;
                }
                if matches!(key, "简介" | "描述") || key.eq_ignore_ascii_case("description") {
                    let description = value.trim_start_matches(['*', ' ']);
                    if !description.is_empty() {
                        first = Some(description);
                        break;
                    }
                }
            }
            if !line.is_empty() && line != name {
                first.get_or_insert(line);
            }
        }
        Ok(first.unwrap_or_default().chars().take(120).collect())
    }

    fn attach_personal(&self, prompt: &mut String, desk: &mut Desk, memory: bool) -> Result<()> {
        self.personal(prompt, memory).map_err(|e| e.to_string())?;
        if memory {
            let today = Local::now().date_naive();
            for days in 0..14 {
                let file = WorkspaceFile::Daily(today - Days::new(days));
                let body = self.read(file).map_err(|e| e.to_string())?;
                if !body.trim().is_empty() {
                    desk.entries.push(Knowledge {
                        id: format!("journal-{days}"),
                        title: file.name(),
                        active: true,
                        body,
                        ..Default::default()
                    });
                }
            }
        }
        Ok(())
    }

    fn first_turn(self, prompt: &mut String) -> Result<Option<FirstTurn>> {
        let original = self
            .read(WorkspaceFile::Bootstrap)
            .map_err(|e| e.to_string())?;
        if original.trim().is_empty() {
            return Ok(None);
        }
        prompt.push_str("\n\n## BOOTSTRAP.md\n");
        prompt.push_str(&original);
        Ok(Some(FirstTurn {
            files: self,
            original,
        }))
    }
}

pub(super) struct FirstTurn {
    files: AgentWorkspace,
    original: String,
}

impl FirstTurn {
    pub(super) fn finish(self) {
        // A user may have replaced the instructions while the model was running.
        if let Err(e) = self
            .files
            .save(WorkspaceFile::Bootstrap, &self.original, "")
        {
            eprintln!("首次引导文件未清空，{e}");
        }
    }
}

pub(super) trait AgentDocuments {
    fn files(&self, id: &str) -> Result<AgentWorkspace>;
    fn read_document(&self, id: &str, file: &str) -> Result<AgentDocument>;
    fn save_document(&self, id: &str, file: &str, previous: &str, body: &str) -> Result<()>;
    fn role(&self, agent: &Agent) -> Result<String>;
}

impl AgentDocuments for Workspace {
    fn files(&self, id: &str) -> Result<AgentWorkspace> {
        AgentWorkspace::open(&self.root, id).map_err(|e| e.to_string())
    }

    fn read_document(&self, id: &str, file: &str) -> Result<AgentDocument> {
        let s = self.lock()?;
        let agent = s
            .saved
            .data
            .agents
            .iter()
            .find(|a| a.id == id)
            .ok_or("智能体已移除")?;
        let files = self.files(id)?;
        let today = Local::now().date_naive();
        let file = if file == "today" {
            WorkspaceFile::Daily(today)
        } else {
            file.parse::<WorkspaceFile>().map_err(|e| e.to_string())?
        };
        Ok(AgentDocument {
            agent: id.into(),
            name: agent.name.clone(),
            directory: files.path().display().to_string(),
            file: file.name(),
            body: files.read(file).map_err(|e| e.to_string())?,
            limit: file.limit(),
            today: today.to_string(),
        })
    }

    fn save_document(&self, id: &str, file: &str, previous: &str, body: &str) -> Result<()> {
        let s = self.lock()?;
        if !s.saved.data.agents.iter().any(|a| a.id == id) {
            return Err("智能体已移除".into());
        }
        let file = file.parse::<WorkspaceFile>().map_err(|e| e.to_string())?;
        self.files(id)?
            .save(file, previous, body)
            .map_err(|e| e.to_string())
    }

    fn role(&self, agent: &Agent) -> Result<String> {
        self.files(&agent.id)?
            .role(&agent.name)
            .map_err(|e| e.to_string())
    }
}
