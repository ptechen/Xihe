use super::*;

pub(crate) trait SkillConflicts {
    fn check_conflicts(&self, agent: &str) -> Result<()>;
}

impl SkillConflicts for Library {
    fn check_conflicts(&self, agent: &str) -> Result<()> {
        let a = self
            .agents
            .iter()
            .find(|a| a.id == agent)
            .ok_or("智能体已移除")?;
        let mut names = HashMap::new();
        let active = self.active_packages(a);
        let mut tools = HashMap::new();
        for addon in &active {
            for tool in &addon.tools {
                if let Some(first) = tools.insert(tool, &addon.info.name) {
                    return Err(format!(
                        "工具 {tool} 已由「{first}」提供，请在绑定设置中关闭其中一项"
                    ));
                }
            }
            for name in &addon.skills {
                if let Some(first) = names.insert(name, &addon.info.name) {
                    return Err(format!(
                        "技能 /{name} 已由「{first}」提供，请先停用同名扩展"
                    ));
                }
            }
        }
        for entry in self
            .desks
            .iter()
            .filter(|d| d.agent == agent)
            .flat_map(|d| &d.entries)
            .filter(|e| e.skill && e.active)
        {
            if let Some(owner) = names.get(&entry.title) {
                return Err(format!(
                    "专属技能 /{} 与「{owner}」重名，请停用或重命名",
                    entry.title
                ));
            }
        }
        Ok(())
    }
}

// This is the configured inventory. A running job checks the live descriptors
// again, since e.g. an MCP service may have become unavailable after setup.
impl LibraryFile {
    // A known, inactive slash command must not fall through to a regular
    // model request with the conversation's unrestricted set of tools.
    pub(in crate::workspace) fn check_command(
        &self,
        agent: &Agent,
        desk: &Desk,
        packages: &[(Addon, Value)],
        plan: &Plan,
    ) -> Result<()> {
        let sequence = SkillSequence::parse(&plan.text)?;
        for query in &sequence.queries {
            if let Some(name) = query
                .split_whitespace()
                .next()
                .and_then(|s| s.strip_prefix('/'))
            {
                // Direct dispatch returns before team consultation. Reject it before
                // claiming a schedule, creating a room or preparing delivery.
                if (plan.review_last || plan.output_schema.is_some())
                    && packages.iter().any(|(addon, _)| {
                        addon
                            .index
                            .iter()
                            .any(|skill| skill.name == name && skill.dispatch.is_some())
                    })
                {
                    let requirement = if plan.review_last {
                        "顺序复核"
                    } else {
                        "设置协作者结果 Schema 后"
                    };
                    return Err(format!("{requirement}不能使用直调工具的技能 /{name}"));
                }
                self.check_name(agent, desk, packages, name, sequence.queries.len() > 1)?;
            }
        }
        Ok(())
    }

    pub(super) fn check_name(
        &self,
        agent: &Agent,
        desk: &Desk,
        packages: &[(Addon, Value)],
        name: &str,
        chained: bool,
    ) -> Result<()> {
        let local = desk.entries.iter().find(|e| e.skill && e.title == name);
        let active = local.is_some_and(|e| e.active && !e.body.is_empty())
            && !self.learning.get(&agent.id).is_some_and(|p| p.paused());
        if active
            || packages
                .iter()
                .any(|(p, _)| p.index.iter().any(|i| i.name == name))
        {
            return Ok(());
        }
        let in_folder = agent
            .skill_folders
            .iter()
            .any(|f| f.name == name && f.reference.is_none());
        let known = self
            .data
            .addons
            .iter()
            .chain(self.data.versions.values().flatten())
            .any(|p| p.skills.iter().any(|n| n == name));
        if chained || known || in_folder || local.is_some() {
            return Err(format!(
                "当前智能体未启用 /{name}，请检查「智能体 → 技能与插件」"
            ));
        }
        Ok(())
    }

    pub(in crate::workspace) fn skill_menu(&self) -> HashMap<String, Vec<SkillCommand>> {
        let mut menus = HashMap::new();
        for agent in &self.data.agents {
            if agent.scene == Scene::Isolated {
                continue;
            }
            let desk = self.data.desk(&agent.id, &agent.model);
            let addons = self.data.active_packages(agent);
            let mut tools: HashSet<_> = addons
                .iter()
                .filter(|a| a.missing.is_empty())
                .flat_map(|a| a.tools.iter().cloned())
                .collect();
            if let Some(d) = desk {
                let c = &d.connections;
                if !c.nodes.is_empty() {
                    tools.insert("device_node".into());
                }
                if !c.page.is_empty() {
                    tools.insert("read_page".into());
                }
                if c.desktop {
                    tools.extend(["desktop_open".into(), "desktop_draft".into()]);
                }
                for server in c.mcp_servers().iter().filter(|s| s.enabled) {
                    tools.extend(server.tools.iter().map(|t| t.alias(&server.name)));
                }
            }
            if agent.scene == Scene::Knowledge {
                tools.clear();
            }
            let mut items = Vec::new();
            let mut names = HashMap::<String, usize>::new();
            let mut add = |name: &str, package: Option<&Listing>, issue: String, dispatch: bool| {
                if let Some(idx) = names.get(name) {
                    let item: &mut SkillCommand = &mut items[*idx];
                    item.issue = "技能重名，请先停用或重命名".into();
                } else {
                    names.insert(name.into(), items.len());
                    items.push(SkillCommand {
                        dispatch,
                        name: name.into(),
                        source: package.map_or("专属技能", |info| &info.name).into(),
                        origin: package.map_or(SkillOrigin::Private, SkillOrigin::from),
                        issue,
                    })
                }
            };
            for addon in addons {
                for info in &addon.index {
                    if agent.scene == Scene::Knowledge
                        && (!info.scripts.is_empty() || info.dispatch.is_some())
                    {
                        continue;
                    }
                    if info.hidden || info.toolset_issue(&tools).is_some() {
                        continue;
                    }
                    let mut missing = info.missing.clone();
                    missing.extend(addon.missing.iter().cloned());
                    let issue = if !missing.is_empty() {
                        format!("暂不可用 · {}", missing.join("、"))
                    } else if let Some(tool) = &info.dispatch
                        && (!info.allowed.contains(tool)
                            || info.scripts.contains(tool)
                            || tool == "read_skill_file")
                    {
                        format!("直调工具 {tool} 未授权")
                    } else if let Some(name) = info
                        .scripts
                        .iter()
                        .find(|n| tools.contains(*n) || *n == "read_skill_file")
                    {
                        format!("脚本 {name} 与工具同名")
                    } else if let Some(name) = info.allowed.iter().find(|n| {
                        !info.scripts.contains(n) && *n != "read_skill_file" && !tools.contains(*n)
                    }) {
                        format!("缺少工具 {name}")
                    } else {
                        String::new()
                    };
                    add(
                        &info.name,
                        Some(&addon.info),
                        issue,
                        info.dispatch.is_some(),
                    )
                }
            }
            if let Some(d) = desk
                && !self.learning.get(&agent.id).is_some_and(|p| p.paused())
            {
                for e in d.entries.iter().filter(|e| e.active && e.skill) {
                    let issue = e
                        .allowed
                        .iter()
                        .find(|n| !tools.contains(*n))
                        .map(|n| format!("缺少工具 {n}"))
                        .unwrap_or_default();
                    add(&e.title, None, issue, false)
                }
            }
            menus.insert(agent.id.clone(), items);
        }
        menus
    }
}
