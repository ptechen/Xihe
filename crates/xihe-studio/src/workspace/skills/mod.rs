//! One invocation namespace for the model's desk and the agent's extensions.
mod bindings;
mod commands;
mod recall;
pub(crate) use commands::SkillConflicts;
pub(crate) use recall::Recall;
#[cfg(test)]
pub(crate) use recall::RecallNotes;
mod folders;
pub(super) use folders::{SkillFolders, pause_restored};
mod matching;
mod sequence;
pub(crate) use crate::extensions::skills::SkillSequence;
#[cfg(test)]
mod scenarios;
mod stats;
#[cfg(test)]
mod tests;
mod versions;
use super::*;
pub(super) use bindings::{BoundPackages, EditBindings};
pub(super) use stats::SkillMetrics;
use std::collections::{HashMap, HashSet};
pub(super) use versions::Staged;

pub(crate) struct SkillCatalog<'a> {
    pub desk: Desk,
    external: HashMap<String, (&'a Addon, &'a SkillInfo)>,
    menu: String,
    command: Option<&'a str>,
    arguments: &'a str,
    warnings: Vec<String>,
}

trait ToolsetCheck {
    fn toolset_issue(&self, tools: &HashSet<String>) -> Option<String>;
}

impl ToolsetCheck for SkillInfo {
    fn toolset_issue(&self, tools: &HashSet<String>) -> Option<String> {
        let available = |name: &str| {
            tools.contains(name)
                || match name {
                    "web" => ["web_search", "read_page", "web_extract", "web_fetch"]
                        .iter()
                        .any(|n| tools.contains(*n)),
                    "mcp" => tools.iter().any(|n| n.starts_with("mcp_")),
                    "desktop" => tools.contains("desktop_open"),
                    _ => false,
                }
        };
        if let Some(name) = self.requires_toolsets.iter().find(|n| !available(n)) {
            return Some(format!("缺少工具集 {name}"));
        }
        if let Some(name) = self.fallback_for_toolsets.iter().find(|n| available(n)) {
            return Some(format!("工具集 {name} 可用，已跳过备用技能"));
        }
        None
    }
}

impl<'a> SkillCatalog<'a> {
    pub(crate) fn dispatch(&self) -> Option<xihe_ecs_agent::agent_llm::ToolCall> {
        let name = self.command?;
        let (_, info) = self.external.values().find(|(_, i)| i.name == name)?;
        Some(xihe_ecs_agent::agent_llm::ToolCall::new(
            "skill_dispatch",
            info.dispatch.as_ref()?,
            json!({"command":self.arguments,"commandName":name,"skillName":name}),
        ))
    }

    pub(crate) fn user_message(&self, query: &str) -> String {
        if let Some(name) = self.command
            && self
                .desk
                .entries
                .iter()
                .any(|e| e.active && e.skill && e.title == name)
        {
            return json!({"command":format!("/{name}"),"arguments":self.arguments}).to_string();
        }
        query.to_owned()
    }
    pub(crate) fn build(
        desk: Desk,
        addons: impl IntoIterator<Item = &'a Addon>,
        query: &'a str,
    ) -> Result<Self> {
        Self::with_tools(desk, addons, query, &Toolbox::default())
    }
    pub(crate) fn with_tools(
        mut desk: Desk,
        addons: impl IntoIterator<Item = &'a Addon>,
        query: &'a str,
        tools: &Toolbox,
    ) -> Result<Self> {
        let authorized = tools
            .descriptors
            .iter()
            .map(|d| d.name.clone())
            .collect::<HashSet<_>>();
        let text = query.trim_start();
        let command = text
            .split_whitespace()
            .next()
            .and_then(|s| s.strip_prefix('/'));
        let arguments = command.map_or("", |s| text[1 + s.len()..].trim_start());
        let mut external = HashMap::new();
        let mut menu = String::new();
        let mut warnings = vec![];
        let mut ambiguous = HashSet::new();
        let mut names: HashSet<_> = desk
            .entries
            .iter()
            .filter(|e| e.skill && e.active)
            .map(|e| e.title.clone())
            .collect();
        for addon in addons {
            for info in &addon.index {
                let name = &info.name;
                let direct = command == Some(name);
                if direct && info.hidden {
                    return Err(format!("技能 /{name} 未开放手动调用"));
                }
                if let Some(issue) = info.toolset_issue(&authorized) {
                    if direct {
                        return Err(format!("技能 /{name} 不可用，{issue}"));
                    }
                    continue;
                }
                if !addon.missing.is_empty() || !info.missing.is_empty() {
                    if direct {
                        let missing = info
                            .missing
                            .iter()
                            .chain(&addon.missing)
                            .cloned()
                            .collect::<Vec<_>>();
                        return Err(format!(
                            "技能 /{name} 暂不可用，缺少 {}",
                            missing.join("、")
                        ));
                    }
                    continue;
                }
                if !names.insert(name.clone()) {
                    let msg = format!("技能 /{name} 重名，请停用其中一个或重命名");
                    if direct {
                        return Err(msg);
                    }
                    if ambiguous.insert(name.clone()) {
                        warnings.push(msg);
                    }
                    continue;
                }
                if !direct && (command.is_some() || info.manual || !info.scripts.is_empty()) {
                    continue;
                }
                let id = format!("addon:{}:{name}", addon.id);
                desk.entries.push(Knowledge {
                    id: id.clone(),
                    title: name.clone(),
                    body: std::iter::once(info.description.as_str())
                        .chain(info.tags.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" "),
                    skill: true,
                    active: true,
                    ..Default::default()
                });
                external.insert(id, (addon, info));
            }
        }
        desk.entries.retain(|e| {
            !e.skill
                || (!ambiguous.contains(&e.title) && command.is_none_or(|name| name == e.title))
        });
        if command.is_none() {
            for entry in desk.entries.iter().filter(|e| external.contains_key(&e.id)) {
                let line = json!([
                    entry.title,
                    entry.body.chars().take(100).collect::<String>()
                ])
                .to_string();
                if menu.len() + line.len() >= 4096 {
                    break;
                }
                menu.push('\n');
                menu.push_str(&line);
            }
        }
        Ok(Self {
            desk,
            external,
            menu,
            command,
            arguments,
            warnings,
        })
    }
}
