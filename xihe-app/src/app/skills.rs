use super::*;

pub(super) fn version(addon: &Addon) -> String {
    let tag = if addon.info.version.is_empty() {
        "本机快照"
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
        "手动调用"
    } else {
        "可自动匹配"
    };
    let tools = if info.allowed.is_empty() {
        "仅文本".into()
    } else {
        format!("工具 {}", info.allowed.join("、"))
    };
    let command = if info.hidden {
        " · 不提供斜杠命令".to_string()
    } else if let Some(tool) = &info.dispatch {
        format!(" · 命令直调 {tool}")
    } else {
        String::new()
    };
    let mut items = vec![format!("{mode} · {tools}{command}")];
    if !info.script_files.is_empty() {
        items.push(format!(
            "逐次审批 · {}",
            info.script_files
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    if !info.requirements.python.is_empty() {
        items.push(format!(
            "Python 标准库 · {}",
            info.requirements.python.join("、")
        ))
    }
    if !info.requirements.node.is_empty() {
        items.push(format!(
            "Node.js 内置模块 · {}",
            info.requirements.node.join("、")
        ))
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
        return view! {<p>"扩展已移除"</p>}.into_any();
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
                        format!(
                            "{}（{}）",
                            a.name,
                            if a.addons.contains(&id) {
                                "已启用"
                            } else {
                                "已停用"
                            }
                        )
                    })
                    .collect::<Vec<_>>();
                (
                    version(snapshot),
                    if owners.is_empty() {
                        "未绑定".to_string()
                    } else {
                        owners.join("、")
                    },
                )
            })
            .collect::<Vec<_>>()
    });
    let published = addon.info.source.starts_with("xihe:desk:");
    let source_label = if published {
        "专属技能快照 · 在原条目上重新发布可更新全局版本".into()
    } else {
        addon.info.source.clone()
    };
    let update = id.clone();
    let refresh = id.clone();
    let source = addon.id.clone();
    view!{
        <div class="skill-details">
          <div><b>{addon.info.name.clone()}</b><small>{format!("全局默认 · {}",version(&addon))}</small><small>{source_label}</small></div>
          <details class="consult"><summary>{format!("版本与智能体绑定 · {} 版",bindings.len())}</summary>
          {bindings.into_iter().map(|(version,owners)|view!{<b>{version}</b><small>{owners}</small>}).collect_view()}
          </details>
          {addon.index.into_iter().map(|info|{
              let export=SkillSource::Package{id:source.clone(),name:info.name.clone()};
              view!{<section>
                <b>{format!("/{}",info.name)}</b>
                <small>{permissions(&info)}</small>
                <p>{info.description}</p>
                {(!info.scripts.is_empty()).then(||view!{<small>"仅在交互对话中显式调用。批准后在系统沙箱中执行，不自动安装依赖。"</small>})}
                {(!info.missing.is_empty()).then(||view!{<p class="issue">{format!("缺少 {}",info.missing.join("、"))}</p>})}
                <button class="bindings" on:click=move|_|ui.edit(Edit::Export(export.clone()))>"导出技能"</button>
              </section>}
          }).collect_view()}
          {(!published).then(||view!{<small>"检查更新会从原来源获取副本。在线扩展使用本机 OpenClaw CLI，确认前保留当前版本。"</small>})}
          <div class="desk-buttons">
            {(!published).then(||view!{<button disabled=move||ui.pending.get() on:click=move|_|compare(ui,update.clone(),false)>{move||if ui.pending.get(){"检查中…"}else{"检查更新"}}</button>})}
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::RefreshAddon{id:refresh.clone()})>"重新检查依赖"</button>
            {addon.previous.then(||view!{<button disabled=move||ui.pending.get() on:click=move|_|compare(ui,id.clone(),true)>"回滚版本"</button>})}
          </div>
        </div>
    }.into_any()
}

pub(super) fn comparison(ui: Ui, id: String, preview: UpdatePreview, rollback: bool) -> AnyView {
    let Some(old) = ui
        .state
        .with_untracked(|s| s.data.addons.iter().find(|a| a.id == id).cloned())
    else {
        return view! {<p>"扩展已移除"</p>}.into_any();
    };
    let next = preview.next;
    let changed = old.digest != next.digest;
    let back = id.clone();
    view!{
        <div class="skill-details">
          <div><b>{if changed{"版本变化"}else{"当前已是最新版本"}}</b>
            <small>{format!("当前　{}",version(&old))}</small>
            {changed.then(||view!{<small>{format!("目标　{}",version(&next))}</small>})}
          </div>
          {changed.then(||view!{
            <section>
              <b>{format!("{} 个文件变化",preview.changes.len())}</b>
              <div class="skill-diff">{preview.changes.into_iter().map(|line|view!{<small>{line}</small>}).collect_view()}</div>
              {next.index.into_iter().map(|info|{
                let before=old.index.iter().find(|i|i.name==info.name).map(permissions).unwrap_or_else(||"新增技能".into());
                view!{<p>{format!("/{}",info.name)}</p><small>{format!("{} → {}",before,permissions(&info))}</small>}
              }).collect_view()}
            </section>
            <div class="notice">"仅更改全局默认版本。已有绑定继续使用原版本和配置，可在各智能体的绑定设置中单独切换。"</div>
            <button class="primary save" disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::ApplyUpdate{id:id.clone(),token:preview.token.clone()})>
                {if rollback{"确认回滚"}else{"确认更新"}}
            </button>
          })}
          <button class="bindings" on:click=move|_|ui.edit(Edit::Skills(back.clone()))>"返回详情"</button>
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
        return view! {<p>"条目已移除"</p>}.into_any();
    };
    let request = Request::PublishSkill {
        agent: agent.id,
        model: agent.model,
        id,
        revision: entry.revision,
    };
    view!{<form on:submit=move|ev|{ev.prevent_default();ui.apply(request.clone())}>
        <b>{format!("/{} · 第 {} 版",entry.title,entry.revision.saturating_add(1))}</b>
        <p>{entry.body}</p>
        <small>{if entry.allowed.is_empty(){"仅文本".into()}else{format!("工具声明 · {}",entry.allowed.join("、"))}}</small>
        <div class="notice">"将以上内容复制到本机全局库，其他智能体可独立绑定。不会复制草稿、反馈、历史或授权。再次发布会更新默认版本，已有绑定保持原版本。原智能体仍保留这项专属技能，同一智能体只能启用一个同名技能。"</div>
        <button class="primary save" disabled=move||ui.pending.get()>"确认发布"</button>
    </form>}.into_any()
}

pub(super) fn export(ui: Ui, source: SkillSource) -> AnyView {
    let path = RwSignal::new(String::new());
    view!{
        <form on:submit=move|ev|{ev.prevent_default();ui.apply(Request::ExportSkill{source:source.clone(),destination:path.get_untracked()})}>
          <label>"新目录的绝对路径"<input required placeholder="/Users/me/Documents/my-skill" on:input=move|e|path.set(event_target_value(&e))/></label>
          <small>"会创建新目录并写入 SKILL.md。扩展技能同时导出随附的公开文件和脚本，专属技能仅导出已发布的版本。可从扩展市场的本地导入重新安装。"</small>
          <button class="primary save" disabled=move||ui.pending.get()>"确认导出"</button>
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
        <small>{format!("技能声明 · {}",permissions(&info))}</small>
        {(!info.requires_toolsets.is_empty()).then(||view!{<small>{format!("需要工具集 {}",info.requires_toolsets.join("、"))}</small>})}
        {(!info.fallback_for_toolsets.is_empty()).then(||view!{<small>{format!("仅在工具集不可用时使用 · {}",info.fallback_for_toolsets.join("、"))}</small>})}
        {(!info.missing.is_empty()).then(||view!{<small>{format!("缺少 {}",info.missing.join("、"))}</small>})}
        <label class="inline"><input type="checkbox" checked=!access.disabled on:change=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().disabled = !event_target_checked(&ev))/>"允许使用此技能"</label>
        <label class="inline"><input type="checkbox" disabled=fixed||info.hidden checked=fixed||access.manual on:change=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().manual=event_target_checked(&ev))/>"仅手动调用"</label>
        <label class="inline"><input type="checkbox" checked=!access.block_files on:change=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().block_files = !event_target_checked(&ev))/>"允许读取附带参考文件"</label>
        {(!info.allowed.is_empty()).then(||view!{<small>"允许调用的工具（脚本仍需逐次批准）"</small>{tool_options(settings,Some(info.name),info.allowed.into_iter().filter(|n|n!="read_skill_file").collect())}})}
        {(!info.options.is_empty()).then(||view!{
            <small>"公开选项会保存在本机并随技能发送给模型，请勿填写密钥。"</small>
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
        <label>"补充说明"<textarea rows=2 placeholder="仅用于此智能体，限 4 KB，请勿填写密钥" prop:value=access.instructions on:input=move|ev|settings.update(|s|s.skills.entry(key.get_value()).or_default().instructions=event_target_value(&ev))></textarea></label>
    </section>}
}

pub(super) fn binding(ui: Ui, id: String) -> AnyView {
    let agent = ui.current();
    let versions = ui
        .state
        .with_untracked(|s| s.data.versions_of(&id).cloned().collect::<Vec<_>>());
    let Some(default) = versions.first() else {
        return view! {<p>"扩展已移除"</p>}.into_any();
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
                    {format!("{}{}",if i==0{"全局默认 · "}else{""},version(v))}
                </option>
            }
        })
        .collect_view();
    let heading = format!("{} · {}", agent.name, default.info.name);
    let initial = StoredValue::new(settings.get_untracked());
    let start = StoredValue::new(original);
    view!{<form class="skill-details agent-binding" on:submit=move|ev|{
        ev.prevent_default();
        ui.apply(Request::SetBinding{agent:agent.id.clone(),id:id.clone(),version:selected.get_untracked(),settings:settings.get_untracked()})
    }>
        <b>{heading}</b>
        <label>"绑定版本"<select on:change=move|ev|{
            let next=event_target_value(&ev);
            settings.set(if next==start.get_value(){initial.get_value()}else{BindingSettings::default()});
            selected.set(next);
        }>{options}</select></label>
        <small>"只影响此智能体。新绑定和切换后的版本默认停用。切换版本会重置权限与说明，并清空此插件的会话配置。"</small>
        {move||{
            let chosen=selected.get();
            let Some(addon)=versions.iter().find(|a|a.version_id()==chosen) else{return ().into_any()};
            let tools=prior.as_ref().filter(|b|b.version==chosen).and_then(|b|b.registered.clone()).unwrap_or_else(||addon.tools.clone());
            view!{
                {addon.info.plugin.then(||view!{<section><b>"插件工具权限"</b>
                    {tools.is_empty().then_some("首次启用后可管理动态注册的工具")}
                    {tool_options(settings,None,tools)}
                </section>})}
                {addon.index.iter().cloned().map(|info|access_options(settings,info)).collect_view()}
            }.into_any()
        }}
        <button class="primary save" disabled=move||ui.pending.get()>"保存绑定"</button>
    </form>}.into_any()
}

pub(super) fn remove(ui: Ui, id: String, global: bool) -> AnyView {
    let agent = ui.current();
    let (name, count, users) = ui.state.with_untracked(|s| {
        let name = s
            .data
            .version(&id, "")
            .map(|a| a.info.name.clone())
            .unwrap_or_default();
        let users = s
            .data
            .agents
            .iter()
            .filter(|a| a.bindings.contains_key(&id))
            .map(|a| a.name.clone())
            .collect::<Vec<_>>();
        (name, s.data.versions_of(&id).count(), users)
    });
    let (message, button, request) = if global {
        let scope = if users.is_empty() {
            "暂无智能体绑定。".to_string()
        } else {
            format!(
                "同时移除 {} 个智能体的绑定和配置，包括已停用的绑定。涉及 {}。",
                users.len(),
                users.join("、")
            )
        };
        (
            format!(
                "从全局库卸载「{name}」的全部 {count} 个版本？{scope}保留原始导入目录。此操作不可撤销。"
            ),
            "确认全局卸载",
            Request::Delete {
                kind: "addon".into(),
                id,
            },
        )
    } else {
        (
            format!(
                "移除「{}」对「{name}」的绑定？此智能体的权限、补充说明和会话配置将清空。全局库和其他智能体不受影响。",
                agent.name
            ),
            "确认移除绑定",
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
