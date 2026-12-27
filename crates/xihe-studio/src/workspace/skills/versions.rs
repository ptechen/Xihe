use super::*;
use crate::extensions::Installation;
use std::path::Path;

pub(in crate::workspace) struct Staged {
    token: String,
    next: Addon,
    // An unconfirmed install is owned by its TempDir. Rollback reuses the
    // previous immutable directory instead of copying or downloading it.
    installation: Option<Installation>,
}

trait PublishedSkill {
    fn published_skill(&self, agent: &str, model: &str, id: &str) -> Result<&Knowledge>;
}

impl PublishedSkill for Library {
    fn published_skill(&self, agent: &str, model: &str, id: &str) -> Result<&Knowledge> {
        self.desk(agent, model)
            .and_then(|d| {
                d.entries
                    .iter()
                    .find(|e| e.skill && e.id == id && !e.body.is_empty())
            })
            .ok_or_else(|| "没有已发布的技能".into())
    }
}

trait SkillExport {
    fn write_skill(&self, dir: &Path) -> Result<()>;
}

impl SkillExport for Knowledge {
    fn write_skill(&self, dir: &Path) -> Result<()> {
        let doc = json!({"name":self.title,"description":self.body.chars().take(200).collect::<String>(),
            "allowed-tools":self.allowed.join(" "), "metadata":{"version":self.revision.saturating_add(1).to_string()}});
        let header = yaml_serde::to_string(&doc).map_err(|e| e.to_string())?;
        fs::write(
            dir.join("SKILL.md"),
            format!("---\n{header}---\n{}\n", self.body),
        )
        .map_err(|e| e.to_string())
    }
}

impl Workspace {
    // Drop the staged directory on any failure, retaining it only after persistence.
    fn commit_installation(
        &self,
        state: &mut State,
        installation: Installation,
        addon: Addon,
    ) -> Result<()> {
        let mut data = state.saved.data.configuration();
        data.addons.push(addon);
        self.commit_configuration(state, data)?;
        installation.keep();
        Ok(())
    }

    pub(in crate::workspace) async fn install_extension(
        &self,
        source: String,
        plugin: bool,
        trusted: bool,
        icon: Option<String>,
    ) -> Result<()> {
        let mut installed = self.market.install(&source, plugin, trusted).await?;
        if !source.starts_with("xihe:") && !std::path::Path::new(&source).is_absolute() {
            installed.addon.info.icon = icon.as_deref().and_then(Market::icon_reference);
        }
        let mut s = self.lock()?;
        if s.saved
            .data
            .addons
            .iter()
            .any(|a| a.info.source == source && a.info.plugin == plugin)
        {
            return Err("已安装此扩展".into());
        }
        let next = installed.addon.clone();
        self.commit_installation(&mut s, installed, next)
    }
    pub(in crate::workspace) async fn publish_skill(
        &self,
        agent: &str,
        model: &str,
        id: &str,
        revision: u64,
    ) -> Result<()> {
        let temp = tempfile::tempdir_in(&self.root).map_err(|e| e.to_string())?;
        {
            let s = self.lock()?;
            let entry = s.saved.data.published_skill(agent, model, id)?;
            if entry.revision != revision {
                return Err("技能已变化，请重新确认".into());
            }
            entry.write_skill(temp.path())?;
        }
        let installation = self
            .market
            .install(temp.path().to_str().ok_or("无效的临时目录")?, false, true)
            .await?;
        let mut next = installation.addon.clone();
        next.info.source = format!("xihe:desk:{id}");
        next.info.publisher = "专属技能".into();
        let mut s = self.lock()?;
        if s.saved.data.published_skill(agent, model, id)?.revision != revision {
            return Err("技能已变化，请重新确认".into());
        }
        if let Some((idx, old)) = s
            .saved
            .data
            .addons
            .iter()
            .enumerate()
            .find(|(_, a)| a.info.source == next.info.source)
        {
            if old.digest == next.digest {
                return Ok(());
            }
            next.package = std::mem::replace(&mut next.id, old.id.clone());
            next.previous = true;
            return self.change_default(&mut s, idx, next, Some(installation));
        }
        self.commit_installation(&mut s, installation, next)
    }

    pub(in crate::workspace) async fn refresh_addon(&self, id: &str) -> Result<()> {
        let original = self
            .lock()?
            .saved
            .data
            .versions_of(id)
            .cloned()
            .collect::<Vec<_>>();
        let mut versions = original.clone();
        let (default, history) = versions.split_first_mut().ok_or("扩展已移除")?;
        self.market.refresh_index(default)?;
        default.check_script_modules().await;
        for prior in history.iter_mut() {
            match self.market.refresh_index(prior) {
                Err(err) => prior.missing = vec![err],
                Ok(()) => prior.check_script_modules().await,
            }
        }
        let mut state = self.lock()?;
        let mut data = state.saved.data.configuration();
        if !data.versions_of(id).eq(original.iter()) {
            return Err("扩展已变化，请重新检查依赖".into());
        }
        *data
            .addons
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or("扩展已移除")? = default.clone();
        if let Some(saved) = data.versions.get_mut(id) {
            for old in saved {
                if let Some(next) = history.iter().find(|a| a.version_id() == old.version_id()) {
                    old.clone_from(next)
                }
            }
        }
        self.commit_configuration(&mut state, data)
    }

    pub(in crate::workspace) async fn check_update(
        &self,
        id: String,
        rollback: bool,
    ) -> Result<Value> {
        let (old, previous) = {
            let s = self.lock()?;
            let addon = s
                .saved
                .data
                .addons
                .iter()
                .find(|a| a.id == id)
                .ok_or("扩展已移除")?;
            (
                addon.clone(),
                s.saved
                    .data
                    .versions
                    .get(&id)
                    .and_then(|v| v.last())
                    .cloned(),
            )
        };
        if !rollback && old.info.source.starts_with("xihe:desk:") {
            return Err("请在原智能体和模型的「技能与插件」中重新发布".into());
        }
        let (mut next, installation) = if rollback {
            let mut prior = previous.ok_or("没有上一版")?;
            self.market.refresh_index(&mut prior)?;
            prior.check_script_modules().await;
            (prior, None)
        } else {
            let installed = self
                .market
                .install(&old.info.source, old.info.plugin, true)
                .await?;
            let mut next = installed.addon.clone();
            next.package = std::mem::replace(&mut next.id, id.clone());
            next.info.icon = old.info.icon.clone();
            (next, Some(installed))
        };
        let changes = self.market.diff(&old, &next)?;
        let mut s = self.lock()?;
        if !s.saved.data.addons.contains(&old) {
            return Err("扩展已变更，请重新检查".into());
        }
        s.staged.remove(&id);
        next.previous = true;
        let token = Uuid::new_v4().to_string();
        if old.digest != next.digest {
            s.staged.insert(
                id,
                Staged {
                    token: token.clone(),
                    next: next.clone(),
                    installation,
                },
            );
        }
        Ok(json!(UpdatePreview {
            token,
            next,
            changes
        }))
    }

    pub(in crate::workspace) fn apply_update(&self, id: &str, token: &str) -> Result<()> {
        let mut s = self.lock()?;
        let idx = s
            .saved
            .data
            .addons
            .iter()
            .position(|p| p.id == id)
            .ok_or("扩展已移除")?;
        if s.staged.get(id).is_none_or(|p| p.token != token) {
            return Err("版本预览已过期".into());
        }
        let Staged {
            mut next,
            installation,
            ..
        } = s.staged.remove(id).unwrap();
        self.market.refresh_index(&mut next)?;
        self.change_default(&mut s, idx, next, installation)
    }

    fn change_default(
        &self,
        s: &mut State,
        idx: usize,
        mut next: Addon,
        installation: Option<Installation>,
    ) -> Result<()> {
        let mut data = s.saved.data.configuration();
        let id = next.id.clone();
        // A global update changes only the default for future bindings.
        // Retain all snapshots, including paused bindings. Reuse an identical
        // retained version if the source is downgraded.
        let history = data.versions.entry(id.clone()).or_default();
        let mut publish = installation;
        if let Some(pos) = history.iter().position(|v| v.digest == next.digest) {
            let mut existing = history.remove(pos);
            // Reuse the retained directory with the preview's latest dependency results.
            existing.index = next.index;
            self.market.refresh_index(&mut existing)?;
            existing.previous = true;
            next = existing;
            publish = None;
        }
        history.push(std::mem::replace(&mut data.addons[idx], next));
        self.commit_configuration(s, data)?;
        s.staged.remove(&id);
        if let Some(install) = publish {
            install.keep()
        }
        Ok(())
    }

    pub(in crate::workspace) fn remove_version(&self, id: &str) -> Result<()> {
        Uuid::parse_str(id).map_err(|_| "无效的安装目录")?;
        let path = self.root.join("packages").join(id);
        if path.exists() {
            fs::remove_dir_all(path).map_err(|_| "已移除绑定，但安装目录未能清理")?
        }
        Ok(())
    }

    pub(in crate::workspace) fn export_skill(
        &self,
        source: SkillSource,
        destination: &str,
    ) -> Result<()> {
        let target = Path::new(destination);
        if !target.is_absolute() || target.file_name().is_none() {
            return Err("请指定新目录的绝对路径".into());
        }
        let parent = target
            .parent()
            .unwrap()
            .canonicalize()
            .map_err(|_| "上级目录不存在")?;
        if parent.starts_with(self.root.canonicalize().map_err(|e| e.to_string())?) {
            return Err("请导出到工作空间以外的目录".into());
        }
        let temp = tempfile::tempdir_in(&parent).map_err(|e| e.to_string())?;
        let s = self.lock()?;
        match source {
            SkillSource::Package { id, name } => {
                let addon = s
                    .saved
                    .data
                    .addons
                    .iter()
                    .find(|a| a.id == id)
                    .ok_or("扩展已移除")?;
                self.market.export(addon, &name, temp.path())?;
            }
            SkillSource::Desk { agent, model, id } => {
                let entry = s.saved.data.published_skill(&agent, &model, &id)?;
                entry.write_skill(temp.path())?;
            }
        }
        drop(s);
        // Reserve an unused destination. Never replace an existing directory.
        let dest = parent.join(target.file_name().unwrap());
        fs::create_dir(&dest).map_err(|_| "无法创建目录，请选择不存在且可写的新路径")?;
        let publish = || -> std::io::Result<()> {
            for entry in fs::read_dir(temp.path())? {
                let entry = entry?;
                fs::rename(entry.path(), dest.join(entry.file_name()))?;
            }
            Ok(())
        };
        publish().map_err(|e| format!("导出未完成，请检查新目录，{e}"))
    }
}
