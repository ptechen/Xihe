use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ExtensionCount {
    pub enabled: usize,
    pub total: usize,
}

pub(super) trait AgentExtensions {
    fn workspace_count(&self, agent: &str) -> ExtensionCount;
    fn extension_count(&self, agent: &Agent) -> ExtensionCount;
}

impl AgentExtensions for Snapshot {
    fn workspace_count(&self, agent: &str) -> ExtensionCount {
        let mut count = ExtensionCount::default();
        // References are already counted in bindings. Invalid directories only carry diagnostics.
        for skill in self.skill_folders.get(agent).into_iter().flatten() {
            if skill.reference.is_none() && skill.can_toggle {
                count.total += 1;
                count.enabled += usize::from(skill.enabled);
            }
        }
        count
    }

    fn extension_count(&self, agent: &Agent) -> ExtensionCount {
        let local = self.workspace_count(&agent.id);
        ExtensionCount {
            enabled: agent.addons.len() + local.enabled,
            total: agent.bindings.len() + local.total,
        }
    }
}

pub(super) fn version(addon: &Addon) -> String {
    let tag = if addon.info.version.is_empty() {
        tr(TextKey::LocalSnapshot)
    } else {
        &addon.info.version
    };
    format!(
        "{tag} · {}",
        addon.digest.chars().take(12).collect::<String>()
    )
}

fn permissions(info: &SkillInfo) -> String {
    let mode = if info.manual || !info.scripts.is_empty() {
        tr(TextKey::ManualCall)
    } else {
        tr(TextKey::AutoMatch)
    };
    let tools = if info.allowed.is_empty() {
        tr(TextKey::TextOnly).into()
    } else {
        tr(FormatKey::SkillTools(
            &info.allowed.join(tr(TextKey::ListSeparator)),
        ))
    };
    let command = if info.hidden {
        tr(TextKey::NoSlashCommandSuffix).to_string()
    } else if let Some(tool) = &info.dispatch {
        tr(FormatKey::DirectToolSuffix(tool))
    } else {
        String::new()
    };
    let mut items = vec![format!("{mode} · {tools}{command}")];
    if !info.script_files.is_empty() {
        items.push(tr(FormatKey::ApprovalRequired(
            &info
                .script_files
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join(tr(TextKey::ListSeparator)),
        )));
    }
    if !info.requirements.python.is_empty() {
        items.push(tr(FormatKey::PythonModules(
            &info.requirements.python.join(tr(TextKey::ListSeparator)),
        )))
    }
    if !info.requirements.node.is_empty() {
        items.push(tr(FormatKey::NodeModules(
            &info.requirements.node.join(tr(TextKey::ListSeparator)),
        )))
    }
    items.join(" · ")
}

fn compare(ui: Ui, id: String, rollback: bool) {
    if ui.pending.get_untracked() {
        return;
    }
    ui.pending.set(true);
    ui.error.set(String::new());
    spawn_local(async move {
        let result = call::<UpdatePreview>(Request::CheckUpdate {
            id: id.clone(),
            rollback,
        })
        .await;
        if ui.dialog.get_untracked() == Edit::Skills(id.clone()) {
            match result {
                Ok(preview) => ui.edit(Edit::Compare(id, Box::new(preview), rollback)),
                Err(e) => ui.error.set(e),
            }
        }
        ui.pending.set(false);
    })
}

pub(super) fn details(ui: Ui, id: String) -> AnyView {
    let Some(addon) = ui
        .state
        .with_untracked(|s| s.data.addons.iter().find(|a| a.id == id).cloned())
    else {
        return view! {<p>{tr(TextKey::ExtensionRemoved)}</p>}.into_any();
    };
    let bindings = ui.state.with_untracked(|s| {
        s.data
            .versions_of(&id)
            .map(|snapshot| {
                let owners = s
                    .data
                    .agents
                    .iter()
                    .filter(|a| {
                        a.bindings
                            .get(&id)
                            .is_some_and(|b| b.version == snapshot.version_id())
                    })
                    .map(|a| {
                        tr(FormatKey::AgentBinding {
                            name: &a.display_name(),
                            status: if a.addons.contains(&id) {
                                tr(TextKey::Enabled)
                            } else {
                                tr(TextKey::Disabled)
                            },
                        })
                    })
                    .collect::<Vec<_>>();
                (
                    version(snapshot),
                    if owners.is_empty() {
                        tr(TextKey::Unbound).to_string()
                    } else {
                        owners.join(tr(TextKey::ListSeparator))
                    },
                )
            })
            .collect::<Vec<_>>()
    });
    let published = addon.info.source.starts_with("xihe:desk:");
    let source_label = if published {
        tr(TextKey::PrivateSkillSnapshot).into()
    } else {
        addon.info.source.clone()
    };
    let update = id.clone();
    let refresh = id.clone();
    let source = addon.id.clone();
    view!{
        <div class="skill-details">
          <div><b>{addon.info.display_name()}</b><small>{tr(FormatKey::GlobalDefaultVersion(&version(&addon)))}</small><small>{source_label}</small></div>
          <details class="consult"><summary>{tr(FormatKey::VersionCount(bindings.len()))}</summary>
          {bindings.into_iter().map(|(version,owners)|view!{<b>{version}</b><small>{owners}</small>}).collect_view()}
          </details>
          {addon.index.into_iter().map(|info|{
              let export=SkillSource::Package{id:source.clone(),name:info.name.clone()};
              view!{<section>
                <b>{format!("/{}",info.name)}</b>
                <small>{permissions(&info)}</small>
                <p>{info.description}</p>
                {(!info.scripts.is_empty()).then(||view!{<small>{tr(TextKey::ScriptApprovalHint)}</small>})}
                {(!info.missing.is_empty()).then(||view!{<p class="issue">{tr(FormatKey::MissingItems(&info.missing.join(tr(TextKey::ListSeparator))))}</p>})}
                <button class="bindings" on:click=move|_|ui.edit(Edit::Export(export.clone()))>{tr(TextKey::ExportSkill)}</button>
              </section>}
          }).collect_view()}
          {(!published).then(||view!{<small>{tr(TextKey::CheckUpdatesHint)}</small>})}
          <div class="desk-buttons">
            {(!published).then(||view!{<button disabled=move||ui.pending.get() on:click=move|_|compare(ui,update.clone(),false)>{move||if ui.pending.get(){tr(TextKey::Checking)}else{tr(TextKey::CheckUpdates)}}</button>})}
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::RefreshAddon{id:refresh.clone()})>{tr(TextKey::RecheckDependencies)}</button>
            {addon.previous.then(||view!{<button disabled=move||ui.pending.get() on:click=move|_|compare(ui,id.clone(),true)>{tr(TextKey::RollbackVersion)}</button>})}
          </div>
        </div>
    }.into_any()
}

pub(super) fn comparison(ui: Ui, id: String, preview: UpdatePreview, rollback: bool) -> AnyView {
    let Some(old) = ui
        .state
        .with_untracked(|s| s.data.addons.iter().find(|a| a.id == id).cloned())
    else {
        return view! {<p>{tr(TextKey::ExtensionRemoved)}</p>}.into_any();
    };
    let next = preview.next;
    let changed = old.digest != next.digest;
    let back = id.clone();
    view!{
        <div class="skill-details">
          <div><b>{if changed{tr(TextKey::VersionChanges)}else{tr(TextKey::UpToDate)}}</b>
            <small>{tr(FormatKey::CurrentVersion(&version(&old)))}</small>
            {changed.then(||view!{<small>{tr(FormatKey::TargetVersion(&version(&next)))}</small>})}
          </div>
          {changed.then(||view!{
            <section>
              <b>{tr(FormatKey::ChangedFiles(preview.changes.len()))}</b>
              <div class="skill-diff">{preview.changes.into_iter().map(|line|view!{<small>{line}</small>}).collect_view()}</div>
              {next.index.into_iter().map(|info|{
                let before=old.index.iter().find(|i|i.name==info.name).map(permissions).unwrap_or_else(||tr(TextKey::AddedSkill).into());
                view!{<p>{format!("/{}",info.name)}</p><small>{format!("{} → {}",before,permissions(&info))}</small>}
              }).collect_view()}
            </section>
            <div class="notice">{tr(TextKey::GlobalVersionHint)}</div>
            <button class="primary save" disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::ApplyUpdate{id:id.clone(),token:preview.token.clone()})>
                {if rollback{tr(TextKey::ConfirmRollback)}else{tr(TextKey::ConfirmUpdate)}}
            </button>
          })}
          <button class="bindings" on:click=move|_|ui.edit(Edit::Skills(back.clone()))>{tr(TextKey::BackToDetails)}</button>
        </div>
    }.into_any()
}

pub(super) fn publish(ui: Ui, id: String) -> AnyView {
    let agent = ui.current();
    let entry = ui.state.with_untracked(|s| {
        s.data
            .desk(&agent.id, &agent.model)
            .and_then(|d| d.entries.iter().find(|e| e.id == id))
            .cloned()
    });
    let Some(entry) = entry else {
        return view! {<p>{tr(TextKey::EntryRemoved)}</p>}.into_any();
    };
    let request = Request::PublishSkill {
        agent: agent.id,
        model: agent.model,
        id,
        revision: entry.revision,
    };
    view!{<form on:submit=move|ev|{ev.prevent_default();ui.apply(request.clone())}>
        <b>{tr(FormatKey::SkillRevision { name: &entry.title, version: entry.revision.saturating_add(1) })}</b>
        <p>{entry.body}</p>
        <small>{if entry.allowed.is_empty(){tr(TextKey::TextOnly).into()}else{tr(FormatKey::DeclaredSkillTools(&entry.allowed.join(tr(TextKey::ListSeparator))))}}</small>
        <div class="notice">{tr(TextKey::PublishSkillHint)}</div>
        <button class="primary save" disabled=move||ui.pending.get()>{tr(TextKey::ConfirmPublish)}</button>
    </form>}.into_any()
}

pub(super) fn export(ui: Ui, source: SkillSource) -> AnyView {
    let path = RwSignal::new(String::new());
    view!{
        <form on:submit=move|ev|{ev.prevent_default();ui.apply(Request::ExportSkill{source:source.clone(),destination:path.get_untracked()})}>
          <label>{tr(TextKey::NewDirectoryPath)}<input required placeholder="/Users/me/Documents/my-skill" on:input=move|e|path.set(event_target_value(&e))/></label>
          <small>{tr(TextKey::ExportSkillHint)}</small>
          <button class="primary save" disabled=move||ui.pending.get()>{tr(TextKey::ConfirmExport)}</button>
        </form>
    }.into_any()
}

fn tool_options(
    settings: RwSignal<BindingSettings>,
    skill: Option<String>,
    tools: Vec<String>,
) -> impl IntoView {
    tools
        .into_iter()
        .map(|tool| {
            let name = skill.clone();
            let checked = settings.with_untracked(|s| match &name {
                Some(k) => s
                    .skills
                    .get(k)
                    .is_none_or(|a| !a.blocked_tools.contains(&tool)),
                None => !s.blocked_tools.contains(&tool),
            });
            let label = tool.clone();
            view! {<label class="inline"><input type="checkbox" checked=checked on:change=move|ev|{
                let allow=event_target_checked(&ev);
                settings.update(|s|{
                    let blocked=match &name{
                        Some(k)=>&mut s.skills.entry(k.clone()).or_default().blocked_tools,
                        None=>&mut s.blocked_tools,
                    };
                    blocked.retain(|t|t!=&tool);
                    if !allow{blocked.push(tool.clone())}
                });
            }/>{label}</label>}
        })
        .collect_view()
}

fn access_options(settings: RwSignal<BindingSettings>, info: SkillInfo) -> impl IntoView {
    let key = StoredValue::new(info.name.clone());
    let access = settings.with_untracked(|s| s.skills.get(&info.name).cloned().unwrap_or_default());
    let fixed = info.manual || !info.scripts.is_empty();
    view! {<section>
        <b>{format!("/{}",info.name)}</b>
        <small>{info.description.clone()}</small>
        <small>{tr(FormatKey::DeclaredSkills(&permissions(&info)))}</small>
        {(!info.requires_toolsets.is_empty()).then(||view!{<small>{tr(FormatKey::RequiredToolsets(&info.requires_toolsets.join(tr(TextKey::ListSeparator))))}</small>})}
        {(!info.fallback_for_toolsets.is_empty()).then(||view!{<small>{tr(FormatKey::FallbackToolsets(&info.fallback_for_toolsets.join(tr(TextKey::ListSeparator))))}</small>})}
        {(!info.missing.is_empty()).then(||view!{<small>{tr(FormatKey::MissingItems(&info.missing.join(tr(TextKey::ListSeparator))))}</small>})}
        <label class="inline"><input type="checkbox" checked=!access.disabled on:change=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().disabled = !event_target_checked(&ev))/>{tr(TextKey::AllowSkill)}</label>
        <label class="inline"><input type="checkbox" disabled=fixed||info.hidden checked=fixed||access.manual on:change=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().manual=event_target_checked(&ev))/>{tr(TextKey::ManualOnly)}</label>
        <label class="inline"><input type="checkbox" checked=!access.block_files on:change=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().block_files = !event_target_checked(&ev))/>{tr(TextKey::AllowReferenceFiles)}</label>
        {(!info.allowed.is_empty()).then(||view!{<small>{tr(TextKey::SkillToolPermissions)}</small>{tool_options(settings,Some(info.name),info.allowed.into_iter().filter(|n|n!="read_skill_file").collect())}})}
        {(!info.options.is_empty()).then(||view!{
            <small>{tr(TextKey::PublicOptionsHint)}</small>
            {info.options.into_iter().map(|option|{
                let initial=access.options.get(&option.key).unwrap_or(&option.default).clone();
                let label=option.key.clone();
                view!{<label>{label}<input type="text" prop:value=initial placeholder=option.label on:input=move|ev|settings.update(|s|{
                    let options=&mut s.skills.entry(key.get_value()).or_default().options;
                    let value=event_target_value(&ev);
                    if value==option.default{options.remove(&option.key);}else{options.insert(option.key.clone(),value);}
                })/></label>}
            }).collect_view()}
        })}
        <label>{tr(TextKey::AdditionalInstructions)}<textarea rows=2 placeholder=tr(TextKey::AgentInstructionsHint) prop:value=access.instructions on:input=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().instructions=event_target_value(&ev))></textarea></label>
    </section>}
}

pub(super) fn binding(ui: Ui, id: String) -> AnyView {
    let agent = ui.current();
    let versions = ui
        .state
        .with_untracked(|s| s.data.versions_of(&id).cloned().collect::<Vec<_>>());
    let Some(default) = versions.first() else {
        return view! {<p>{tr(TextKey::ExtensionRemoved)}</p>}.into_any();
    };
    let prior = agent.bindings.get(&id).cloned();
    let original = prior
        .as_ref()
        .map(|b| b.version.clone())
        .unwrap_or_else(|| default.version_id().into());
    let selected = RwSignal::new(original.clone());
    let settings = RwSignal::new(
        prior
            .as_ref()
            .map(|b| b.settings.clone())
            .unwrap_or_default(),
    );
    let options = versions
        .iter()
        .enumerate()
        .map(|(i, v)| {
            view! {
                <option value=v.version_id().to_owned() selected=v.version_id()==original>
                    {format!("{}{}",if i==0{tr(TextKey::GlobalDefaultPrefix)}else{""},version(v))}
                </option>
            }
        })
        .collect_view();
    let heading = format!("{} · {}", agent.display_name(), default.info.display_name());
    let initial = StoredValue::new(settings.get_untracked());
    let start = StoredValue::new(original);
    view!{<form class="skill-details agent-binding" on:submit=move|ev|{
        ev.prevent_default();
        ui.apply(Request::SetBinding{agent:agent.id.clone(),id:id.clone(),version:selected.get_untracked(),settings:settings.get_untracked()})
    }>
        <b>{heading}</b>
        <label>{tr(TextKey::BoundVersion)}<select on:change=move|ev|{
            let next=event_target_value(&ev);
            settings.set(if next==start.get_value(){initial.get_value()}else{BindingSettings::default()});
            selected.set(next);
        }>{options}</select></label>
        <small>{tr(TextKey::BindingVersionHint)}</small>
        {move||{
            let chosen=selected.get();
            let Some(addon)=versions.iter().find(|a|a.version_id()==chosen) else{return ().into_any()};
            let tools=prior.as_ref().filter(|b|b.version==chosen).and_then(|b|b.registered.clone()).unwrap_or_else(||addon.tools.clone());
            view!{
                {addon.info.plugin.then(||view!{<section><b>{tr(TextKey::PluginToolPermissions)}</b>
                    {tools.is_empty().then_some(tr(TextKey::DynamicToolsHint))}
                    {tool_options(settings,None,tools)}
                </section>})}
                {addon.index.iter().cloned().map(|info|access_options(settings,info)).collect_view()}
            }.into_any()
        }}
        <button class="primary save" disabled=move||ui.pending.get()>{tr(TextKey::SaveBinding)}</button>
    </form>}.into_any()
}

pub(super) fn remove(ui: Ui, id: String, global: bool) -> AnyView {
    let agent = ui.current();
    let (name, count, users) = ui.state.with_untracked(|s| {
        let name = s
            .data
            .version(&id, "")
            .map(|a| a.info.display_name())
            .unwrap_or_default();
        let users = s
            .data
            .agents
            .iter()
            .filter(|a| a.bindings.contains_key(&id))
            .map(|a| a.display_name())
            .collect::<Vec<_>>();
        (name, s.data.versions_of(&id).count(), users)
    });
    let (message, button, request) = if global {
        let scope = if users.is_empty() {
            tr(TextKey::NoAgentBindings).to_string()
        } else {
            tr(FormatKey::RemoveAgentBindings {
                count: users.len(),
                agents: &users.join(tr(TextKey::ListSeparator)),
            })
        };
        (
            tr(FormatKey::UninstallAllVersions {
                name: &name,
                count,
                scope: &scope,
            }),
            tr(TextKey::ConfirmUninstall),
            Request::Delete {
                kind: "addon".into(),
                id,
            },
        )
    } else {
        (
            tr(FormatKey::UnbindExtension {
                agent: &agent.display_name(),
                name: &name,
            }),
            tr(TextKey::ConfirmUnbind),
            Request::Unbind {
                agent: agent.id,
                id,
            },
        )
    };
    view!{<form on:submit=move|ev|{ev.prevent_default();ui.apply(request.clone())}>
        <p>{message}</p><button class="primary save" disabled=move||ui.pending.get()>{button}</button>
    </form>}.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_counts_combine_bindings_and_local_skills_once_per_agent() {
        let agent = Agent {
            id: "rustcoder".into(),
            addons: vec!["creator".into()],
            bindings: [("creator".into(), AddonBinding::default())].into(),
            ..Default::default()
        };
        let local = SkillFolder {
            enabled: true,
            can_toggle: true,
            ..Default::default()
        };
        let mut snapshot = Snapshot::default();
        snapshot.skill_folders.insert(
            agent.id.clone(),
            vec![
                local.clone(),
                local,
                SkillFolder {
                    enabled: true,
                    reference: Some("creator".into()),
                    ..Default::default()
                },
                SkillFolder {
                    issue: "缺少 SKILL.md".into(),
                    ..Default::default()
                },
            ],
        );
        assert_eq!(
            snapshot.extension_count(&agent),
            ExtensionCount {
                enabled: 3,
                total: 3
            }
        );
        snapshot.skill_folders.get_mut(&agent.id).unwrap()[0].enabled = false;
        assert_eq!(
            snapshot.workspace_count(&agent.id),
            ExtensionCount {
                enabled: 1,
                total: 2
            }
        );
        assert_eq!(
            snapshot.extension_count(&agent),
            ExtensionCount {
                enabled: 2,
                total: 3
            }
        );
        assert_eq!(
            snapshot.extension_count(&Agent::default()),
            ExtensionCount::default()
        );
    }
}
