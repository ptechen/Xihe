//! Bindings reference immutable package directories. Never copy credentials
//! or runtime grants to the global manifest, even for identical versions.
use super::*;

pub(in crate::workspace) trait BoundPackages {
    fn active_packages(&self, agent: &Agent) -> Vec<Addon>;
}

impl BoundPackages for Library {
    fn active_packages(&self, agent: &Agent) -> Vec<Addon> {
        agent
            .addons
            .iter()
            .filter_map(|id| {
                let binding = agent.bindings.get(id)?;
                let mut addon = self.version(id, &binding.version)?.clone();
                if let Some(registered) = &binding.registered {
                    addon.tools.clone_from(registered)
                }
                addon
                    .tools
                    .retain(|name| !binding.settings.blocked_tools.contains(name));
                addon.restricted = true;
                addon.index.retain_mut(|info| {
                    let Some(access) = binding.settings.skills.get(&info.name) else {
                        return true;
                    };
                    if access.disabled {
                        return false;
                    }
                    info.manual |= access.manual || !info.scripts.is_empty();
                    info.block_files = access.block_files
                        || access.blocked_tools.iter().any(|n| n == "read_skill_file");
                    info.instructions.clone_from(&access.instructions);
                    for option in &mut info.options {
                        if let Some(value) = access.options.get(&option.key) {
                            option.default.clone_from(value)
                        }
                    }
                    info.allowed.retain(|n| !access.blocked_tools.contains(n));
                    info.scripts.retain(|n| info.allowed.contains(n));
                    true
                });
                addon.skills = addon.index.iter().map(|i| i.name.clone()).collect();
                Some(addon)
            })
            .chain(
                agent
                    .skill_folders
                    .iter()
                    .filter(|f| f.enabled)
                    .filter_map(|f| f.local.clone()),
            )
            .collect()
    }
}

trait ValidateBinding {
    fn validate(&self, addon: &Addon, registered: Option<&[String]>) -> Result<()>;
}

impl ValidateBinding for BindingSettings {
    fn validate(&self, addon: &Addon, registered: Option<&[String]>) -> Result<()> {
        let names = registered.unwrap_or(&addon.tools);
        if self.blocked_tools.iter().any(|name| !names.contains(name))
            || json!(self).to_string().len() > 65536
        {
            return Err("插件工具已变化或绑定设置过长".into());
        }
        for (name, access) in &self.skills {
            let info = addon
                .index
                .iter()
                .find(|i| &i.name == name)
                .ok_or("当前版本中没有该技能")?;
            if access.options.iter().any(|(key, value)| {
                value.len() > 512
                    || value.contains("PRIVATE KEY-----")
                    || !info.options.iter().any(|option| &option.key == key)
            }) {
                return Err(format!(
                    "请检查 /{name} 的配置项，每项限 512 字节，不能包含私钥"
                ));
            }
            if access.instructions.len() > 4096
                || access.instructions.contains("PRIVATE KEY-----")
                || access
                    .blocked_tools
                    .iter()
                    .any(|n| !info.allowed.contains(n))
            {
                return Err(format!(
                    "请检查 /{name} 的权限，补充说明限 4 KB，不能含私钥"
                ));
            }
        }
        Ok(())
    }
}

impl State {
    pub(in crate::workspace) fn packages(&self, agent: &Agent) -> Vec<(Addon, Value)> {
        self.saved
            .data
            .active_packages(agent)
            .into_iter()
            .map(|addon| {
                let config = self
                    .config
                    .get(&(agent.id.clone(), addon.id.clone()))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                (addon, config)
            })
            .collect()
    }
}

pub(in crate::workspace) trait EditBindings {
    fn agent_mut(&mut self, agent: &str) -> Result<&mut Agent>;
    fn migrate_bindings(&mut self) -> bool;
}

impl EditBindings for Library {
    fn agent_mut(&mut self, agent: &str) -> Result<&mut Agent> {
        self.agents
            .iter_mut()
            .find(|a| a.id == agent)
            .ok_or("找不到智能体".into())
    }

    fn migrate_bindings(&mut self) -> bool {
        let mut changed = false;
        for agent in &mut self.agents {
            for id in &agent.addons {
                if !agent.bindings.contains_key(id)
                    && let Some(addon) = self.addons.iter().find(|a| &a.id == id)
                {
                    agent.bindings.insert(
                        id.clone(),
                        AddonBinding {
                            version: addon.version_id().into(),
                            registered: Some(addon.tools.clone()),
                            ..Default::default()
                        },
                    );
                    changed = true;
                }
            }
        }
        changed
    }
}

impl Workspace {
    pub(in crate::workspace) fn set_binding(
        &self,
        agent: String,
        id: String,
        version: String,
        settings: BindingSettings,
    ) -> Result<()> {
        let mut s = self.skill_state()?;
        let mut data = s.saved.data.configuration();
        let addon = data
            .version(&id, &version)
            .filter(|_| !version.is_empty())
            .ok_or("请选择该扩展的可用版本")?;
        let prior = data
            .agents
            .iter()
            .find(|a| a.id == agent)
            .and_then(|a| a.bindings.get(&id));
        let changed = prior.is_some_and(|p| p.version != version);
        let prior = prior.filter(|_| !changed);
        let checked_at = prior.and_then(|p| p.checked_at);
        let registered = prior.and_then(|p| p.registered.clone());
        settings.validate(addon, registered.as_deref())?;
        let a = data.agent_mut(&agent)?;
        if changed {
            a.addons.retain(|p| p != &id)
        }
        a.bindings.insert(
            id.clone(),
            AddonBinding {
                version,
                settings,
                registered,
                checked_at,
            },
        );
        if a.addons.contains(&id) {
            data.check_conflicts(&agent)?
        }
        self.commit_configuration(&mut s, data)?;
        if changed {
            s.config.remove(&(agent, id));
        }
        Ok(())
    }

    pub(in crate::workspace) fn detach(
        &self,
        agent: String,
        id: String,
        forget: bool,
    ) -> Result<()> {
        let mut s = self.skill_state()?;
        let mut data = s.saved.data.configuration();
        let a = data.agent_mut(&agent)?;
        if !a.bindings.contains_key(&id) {
            return Err("此智能体未绑定该扩展".into());
        }
        a.addons.retain(|x| x != &id);
        if forget {
            a.bindings.remove(&id);
        }
        self.commit_configuration(&mut s, data)?;
        if forget {
            s.config.remove(&(agent, id));
        }
        Ok(())
    }

    pub(in crate::workspace) fn configure_plugin(
        &self,
        agent: String,
        id: String,
        version: String,
        config: String,
    ) -> Result<()> {
        let mut s = self.skill_state()?;
        let data = &s.saved.data;
        if !data.version(&id, &version).is_some_and(|p| p.info.plugin)
            || !data
                .agents
                .iter()
                .any(|a| a.id == agent && a.bindings.get(&id).is_some_and(|b| b.version == version))
        {
            return Err("请先绑定对应版本的插件".into());
        }
        let v: Value = serde_json::from_str(&config).map_err(|_| "请填写 JSON 对象")?;
        if !v.is_object() || config.len() > 65536 {
            return Err("配置应为 JSON 对象，限 64 KB".into());
        }
        s.config.insert((agent, id), v);
        Ok(())
    }

    pub(in crate::workspace) async fn enable(
        &self,
        agent: String,
        id: String,
        expected: Option<String>,
    ) -> Result<()> {
        let key = (agent.clone(), id.clone());
        let (addon, existing, config) = {
            let s = self.skill_state()?;
            let mut candidate = s.saved.data.configuration();
            let a = candidate.agent_mut(&agent)?;
            let prior = a.bindings.get(&id).cloned();
            let version = prior.as_ref().map(|b| b.version.as_str()).unwrap_or("");
            let addon = s
                .saved
                .data
                .version(&id, version)
                .cloned()
                .ok_or("找不到已绑定的版本")?;
            if expected.as_deref().is_some_and(|v| v != addon.version_id()) {
                return Err("版本已变化，请重新核对".into());
            }
            if !addon.missing.is_empty() {
                return Err(format!("缺少运行条件，{}", addon.missing.join("、")));
            }
            if a.addons.contains(&id) {
                return Ok(());
            }
            a.bindings
                .entry(id.clone())
                .or_insert_with(|| AddonBinding {
                    version: addon.version_id().into(),
                    ..Default::default()
                });
            a.addons.push(id.clone());
            candidate.check_conflicts(&agent)?;
            (addon, prior, s.config.get(&key).cloned())
        };
        let mut verified = addon.clone();
        self.market.refresh_index(&mut verified)?;
        verified.check_script_modules().await;
        if verified != addon {
            return Err("扩展依赖已变化，请先重新检查依赖".into());
        }
        let tools = Toolbox::load(
            &self.market,
            &[(addon.clone(), config.clone().unwrap_or_else(|| json!({})))],
            &agent,
        )
        .await?;
        let registered = tools
            .descriptors
            .into_iter()
            .map(|t| t.name)
            .collect::<Vec<_>>();
        let mut s = self.skill_state()?;
        let mut data = s.saved.data.configuration();
        if s.config.get(&key) != config.as_ref()
            || data.version(&id, addon.version_id()) != Some(&addon)
        {
            return Err("扩展或配置已变更，请重新启用".into());
        }
        let owner = data.agent_mut(&agent)?;
        if owner.bindings.get(&id) != existing.as_ref() || owner.addons.contains(&id) {
            return Err("绑定已变更，请刷新".into());
        }
        let mut binding = existing.unwrap_or_else(|| AddonBinding {
            version: addon.version_id().into(),
            ..Default::default()
        });
        binding.checked_at = Some(crate::workspace::jobs::now());
        binding.registered = Some(registered);
        owner.bindings.insert(id.clone(), binding);
        owner.addons.push(id);
        data.check_conflicts(&agent)?;
        self.commit_configuration(&mut s, data)
    }
}
