//! Validate each step against the live tool bindings.
use super::*;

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
