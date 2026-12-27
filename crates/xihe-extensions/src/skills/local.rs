//! Read an agent's own text skills without installing them or running package code.
use super::*;

fn local_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path.symlink_metadata().map_err(|e| e.to_string())?.nlink() != 1 {
            return Err("工作空间技能不支持硬链接".into());
        }
    }
    read_limited(path, limit)
}

impl Market {
    fn local_manifest(&self, dir: &Path) -> Result<Vec<u8>> {
        let agents = self.root.join("agents");
        let relative = dir
            .strip_prefix(&agents)
            .map_err(|_| "无效的工作空间路径")?;
        if relative.components().count() != 3
            || relative
                .components()
                .nth(1)
                .is_none_or(|c| c.as_os_str() != "skills")
        {
            return Err("技能不在智能体目录内".into());
        }
        for parent in dir.ancestors().take(4) {
            if !parent.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return Err("工作空间技能目录已移动或为链接".into());
            }
        }
        local_file(&dir.join("SKILL.md"), 256 * 1024)
    }

    /// Read an agent-owned text skill without granting plugin or script access.
    pub fn workspace_skill(&self, dir: &Path, agent_id: &str) -> Result<Addon> {
        let raw = self.local_manifest(dir)?;
        let skill = manifest::Skill::parse_text(
            dir,
            std::str::from_utf8(&raw).map_err(|_| "SKILL.md 须为 UTF-8 文本")?,
        )?;
        if skill.dispatch.is_some()
            || skill.allowed.iter().any(|tool| tool != "read_skill_file")
            || skill.requirements != Default::default()
        {
            return Err("涉及工具或脚本，请通过扩展市场导入并授权".into());
        }
        let mut missing = skill.missing;
        if !skill.config.is_empty() {
            let config = self.openclaw_config();
            missing.extend(
                skill
                    .config
                    .into_iter()
                    .filter(|key| !configured(&config, key))
                    .map(|key| format!("OpenClaw 配置 {key}")),
            );
        }
        let name = skill.name;
        let folder = dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("技能目录名无效")?;
        Ok(Addon {
            workspace_dir: Some(dir.to_owned()),
            id: format!("workspace:{agent_id}:{folder}"),
            digest: hash(&raw),
            info: Listing {
                name: format!("skills/{folder}"),
                version: skill.version,
                ..Default::default()
            },
            skills: vec![name.clone()],
            index: vec![SkillInfo {
                name,
                description: skill.description,
                manual: skill.manual,
                hidden: skill.hidden,
                allowed: skill.allowed,
                options: skill.options,
                tags: skill.tags,
                requires_toolsets: skill.requires_toolsets,
                fallback_for_toolsets: skill.fallback_for_toolsets,
                missing,
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    pub(super) fn local_resources(
        &self,
        dir: &Path,
        addon: &Addon,
        info: &SkillInfo,
    ) -> Result<Resources> {
        let raw = self.local_manifest(dir)?;
        if hash(&raw) != addon.digest {
            return Err("技能已变更，请重新发起".into());
        }
        let mut files = Files::from([("SKILL.md".into(), addon.digest.clone())]);
        // Only explicitly public reference material can be paged into the prompt.
        let refs = dir.join("references");
        if refs.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            let mut remaining = 8 * 1024 * 1024;
            for (index, item) in WalkDir::new(&refs)
                .max_depth(12)
                .into_iter()
                .filter_entry(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(xihe_ecs_agent::agent_workspace::allowed_name)
                })
                .enumerate()
            {
                if index > 512 {
                    return Err("技能参考文件过多".into());
                }
                let item = item.map_err(|e| e.to_string())?;
                if !item.file_type().is_file() {
                    continue;
                }
                let name = item
                    .path()
                    .strip_prefix(dir)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or("参考文件名无效")?;
                let bytes = local_file(item.path(), remaining.min(256 * 1024))?;
                remaining -= bytes.len();
                files.insert(name.to_owned(), hash(&bytes));
            }
        }
        Ok(Resources {
            dir: dir.to_owned(),
            files,
            name: info.name.clone(),
        })
    }
}
