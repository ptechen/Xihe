//! Only the leading command token can request a sequence. Neither arguments
//! nor a previous model response are ever reparsed as a command.
use super::*;

pub(crate) struct SkillSequence {
    pub queries: Vec<String>,
}

impl SkillSequence {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let token = text.split_whitespace().next().unwrap_or_default();
        let Some(head) = token.strip_prefix('/').filter(|s| s.contains('+')) else {
            return Ok(Self {
                queries: vec![text.to_owned()],
            });
        };
        let args = &text.trim_start()[token.len()..];
        let mut queries = Vec::new();
        let mut seen = HashSet::new();
        for (index, raw) in head.split('+').enumerate() {
            let name = if index == 0 {
                raw
            } else {
                raw.strip_prefix('/').unwrap_or(raw)
            };
            if name.is_empty()
                || name.chars().count() > 64
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err("技能串联格式为 /技能一+技能二 任务内容".into());
            }
            if !seen.insert(name) || queries.len() == MAX_SKILL_STEPS {
                return Err("一次最多串联 4 个不同的技能".into());
            }
            queries.push(format!("/{name}{args}"));
        }
        Ok(Self { queries })
    }
}

impl SkillCatalog<'_> {
    /// Validate the whole plan against live tools before the first model call.
    /// The body, attachments and script bytes are only loaded on entering each stage.
    pub(crate) fn check_stage(&self, tools: &Toolbox, interactive: bool) -> Result<()> {
        let name = self.command.ok_or("缺少串联命令")?;
        let entry = self
            .desk
            .entries
            .iter()
            .find(|e| e.skill && e.active && e.title == name && !e.body.is_empty())
            .ok_or_else(|| format!("找不到可用技能 /{name}"))?;
        if let Some((_, info)) = self.external.get(&entry.id) {
            if info.dispatch.is_some() {
                return Err(format!("直调工具的技能 /{name} 需单独调用"));
            }
            tools.check_permissions(info, true, interactive)?;
        } else {
            tools.check_allowed(&entry.allowed)?;
        }
        Ok(())
    }

    pub(crate) async fn check_scripts(&self) -> Result<()> {
        if let Some(name) = self.command
            && let Some((_, info)) = self.external.values().find(|(_, s)| s.name == name)
        {
            info.check_modules()
                .await
                .map_err(|e| format!("/{name} · {e}"))?;
        }
        Ok(())
    }

    pub(crate) fn step_message(&self, previous: Option<&str>) -> String {
        json!({"command":format!("/{}",self.command.unwrap_or_default()),
                "arguments":self.arguments,"previous_result":previous})
        .to_string()
    }
}
