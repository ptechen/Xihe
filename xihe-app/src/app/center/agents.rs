use super::*;
use crate::app::forms::CardIcon;

trait ScopeLabel {
    fn label(self) -> &'static str;
}

impl ScopeLabel for DelegationScope {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Off => TextKey::Off,
            Self::Automatic => TextKey::AutomaticCall,
        })
    }
}

impl ScopeLabel for ChatFileScope {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Ask => TextKey::AskBeforeChanges,
            Self::Own => TextKey::OwnAgentFiles,
            Self::All => TextKey::AllAgentFiles,
        })
    }
}

impl ScopeLabel for AgentWriteScope {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Off => TextKey::Off,
            Self::Own => TextKey::OwnAgentFiles,
            Self::All => TextKey::AllAgentFiles,
        })
    }
}

pub(super) fn tools(ui: Ui, c: Connections) -> impl IntoView {
    let servers = c.mcp_servers();
    let status = if servers.is_empty() {
        tr(TextKey::NoServices).into()
    } else {
        servers
            .iter()
            .map(|s| {
                if s.enabled {
                    tr(FormatKey::ServiceItems {
                        name: &s.name,
                        count: s.tools.len(),
                    })
                } else {
                    tr(FormatKey::DisabledService(&s.name))
                }
            })
            .collect::<Vec<_>>()
            .join(tr(TextKey::ListSeparator))
    };
    view! {
        <div class="desk-line"><div><h3>{icon("plug")}{tr(TextKey::ToolPermissions)}</h3><p>{tr(TextKey::ToolPermissionsHint)}</p></div>
        <button class="on" on:click=move|_|ui.panel(Panel::Connect)>{tr(TextKey::ConfigureTools)}</button></div>
        {[
            ("bot",tr(TextKey::AgentDelegation),c.delegation.label().into()),
            ("plug",tr(TextKey::DelegatedTools),tr(if c.delegated_tools{TextKey::On}else{TextKey::Off}).into()),
            ("bot",tr(TextKey::ChatFileAccess),c.chat_files.label().into()),
            ("bot",tr(TextKey::AutomaticAgentWrites),c.agent_writes.label().into()),
            ("code",tr(TextKey::FileRoots),if c.file_roots.is_empty(){tr(TextKey::Unauthorized).into()}else{c.file_roots.join(tr(TextKey::ListSeparator))}),
            ("code",tr(TextKey::McpServices),status),
            ("cloud",tr(TextKey::Browser),if c.page.is_empty(){tr(TextKey::NoAllowedPages).into()}else{c.page}),
            ("computer",tr(TextKey::DeviceNodes),if c.nodes.is_empty(){tr(TextKey::Unauthorized).into()}else{c.nodes.join(tr(TextKey::ListSeparator))}),
            ("computer",tr(TextKey::MacDesktop),if c.desktop{tr(TextKey::DesktopAuthorized)}else{tr(TextKey::Unauthorized)}.into())
        ].into_iter().map(|(glyph,name,status)|view!{<div class="desk-line"><div><h3>{icon(glyph)}{name}</h3><p>{status}</p></div></div>}).collect_view()}
    }
}

fn automation(ui: Ui) -> impl IntoView {
    let info = ui.hook_info;
    let active = move || {
        ui.state
            .with(|s| s.grants.iter().any(|g| g.route.starts_with("hook:")))
    };
    view! {
        <div class="desk-entry">
        <div class="desk-buttons">
        <button on:click=move|_|spawn_local(async move{info.set(call::<String>(Request::Diagnose).await.unwrap_or_else(|e|e))})>{tr(TextKey::DiagnoseNow)}</button>
        <button on:click=move|_|{
            let enabled=!active();
            if enabled&&!window().confirm_with_message(tr(TextKey::HookWarning)).unwrap_or(false){return}
            let a=ui.current();spawn_local(async move{
                match call::<Option<String>>(Request::Hook{agent:a.id,model:a.model,enabled}).await{
                    Ok(v)=>{info.set(v.unwrap_or_default());match ui.fetch::<Snapshot>(Request::Load).await{Ok(s)=>ui.refresh(s),Err(e)=>ui.error.set(e)}},
                    Err(e)=>ui.error.set(e)
                }
            })
        }>{move||tr(if active(){TextKey::HookClose}else{TextKey::HookOpen})}</button></div>
        <Show when=move||!info.get().is_empty()><textarea rows=6 readonly prop:value=move||info.get()></textarea></Show>
        </div>
    }
}
pub(super) fn messages(ui: Ui) -> impl IntoView {
    let a = ui.current();
    let (linked, deliveries) = ui.state.with(|s| {
        (
            s.channels
                .iter()
                .filter(|c| c.agent == a.id && c.model == a.model)
                .cloned()
                .collect::<Vec<_>>(),
            s.deliveries.clone(),
        )
    });
    view! {
        <div class="desk-line"><div><h3>{icon("chat")}{tr(TextKey::Channels)}</h3><p>{tr(TextKey::ChannelScopeHint)}</p></div>
        <button class="on" on:click=move|_|ui.panel(Panel::Channel)>{tr(TextKey::ConnectChannel)}</button></div>
        {automation(ui)}
        {linked.iter().map(|c|{
            let id=c.id.clone();
            let primary=id.clone();
            let control=matches!(c.service.as_str(),"weixin"|"telegram"|"feishu_app").then(||ui.grant_button(id.clone()));
            view!{<section class="desk-entry"><h3>{channel_label(c)}</h3><p>{i18n::message(&c.status)}</p>
                <div class="desk-buttons">
                {control}{ui.remember_button(id.clone())}
                <button disabled=c.primary on:click=move|_|ui.apply(Request::PrimaryChannel{id:primary.clone()})>{tr(if c.primary{TextKey::CurrentTarget}else{TextKey::PrimaryTarget})}</button>
                <button on:click=move|_|ui.apply(Request::DisconnectChannel{id:id.clone()})>{tr(TextKey::DisconnectChannel)}</button></div></section>}
        }).collect_view()}
        { [("telegram","Telegram",tr(TextKey::PrivateChatBotHint)),("weixin",tr(TextKey::WechatIlink),tr(TextKey::WechatHint)),("feishu_app",tr(TextKey::FeishuApp),tr(TextKey::FeishuChatHint)),("feishu",tr(TextKey::FeishuGroupBot),tr(TextKey::DeliveryOnlyHint)),("webhook",tr(TextKey::Enterprise),tr(TextKey::EnterpriseHint))].into_iter().filter(|(k,_,_)|!linked.iter().any(|c|c.service==*k)).map(|(_,name,hint)|view!{<div class="desk-line"><div><h3>{name}</h3><p>{hint}</p></div><small>{tr(TextKey::Disconnected)}</small></div>}).collect_view()}
        <h3>{tr(TextKey::DeliveryTitle)}</h3>
        {deliveries.into_iter().filter(|d|linked.iter().any(|c|c.id==d.route)).map(|d|{
            let state=match d.status.as_str(){"sent"=>TextKey::DeliverySent,"failed"=>TextKey::DeliveryFailed,"unknown"=>TextKey::DeliveryUnknown,_=>TextKey::DeliveryQueued};
            view!{<div class="desk-line"><div><b>{d.service}" · "{tr(state)}</b><small>{i18n::local_time(d.created)}" · "{d.task}" · ×"{d.attempts}" "{d.receipt}</small></div>
            {matches!(d.status.as_str(),"failed"|"unknown").then(||view!{<button on:click=move|_|{
                if window().confirm_with_message(tr(TextKey::RetryConfirm)).unwrap_or(false){ui.apply(Request::RetryDelivery{id:d.id.clone()})}
            }>{tr(TextKey::ResendOnly)}</button>})}</div>}
        }).collect_view()}
    }
}

/// Preview stored bindings only. Opening this panel must not start plugins,
/// initiate connections, or read credential-bearing settings.
fn capabilities(ui: Ui, agent: &Agent) -> impl IntoView + use<> {
    let rows = ui.state.with(|s| {
        let mut rows = vec![];
        if agent.scene == Scene::Isolated {
            rows.push(tr(TextKey::IsolatedModeSummary).to_string());
            return rows;
        }
        if agent.scene == Scene::Standard {
            rows.push(tr(TextKey::BasicFiles).to_owned());
        }
        let checked = |timestamp: Option<u64>| {
            timestamp
                .map(|t| tr(FormatKey::LastChecked(&i18n::local_time(t))))
                .unwrap_or_else(|| tr(TextKey::NeverChecked).into())
        };
        for (id, binding) in &agent.bindings {
            let Some(package) = s.data.version(id, &binding.version) else {
                rows.push(tr(FormatKey::MissingBoundVersion(id)));
                continue;
            };
            let version: String = package.digest.chars().take(10).collect();
            let name = format!("{} · {version}", package.info.display_name());
            if !agent.addons.contains(id) {
                rows.push(tr(FormatKey::DisabledBinding(&name)));
                continue;
            }
            if !package.missing.is_empty() {
                rows.push(tr(FormatKey::MissingDependencies {
                    name: &name,
                    missing: &package.missing.join(tr(TextKey::ListSeparator)),
                }));
                continue;
            }
            rows.push(format!("{name} · {}", checked(binding.checked_at)));
            for (skill, access) in &binding.settings.skills {
                if access.disabled {
                    rows.push(tr(FormatKey::DisabledSkill(skill)));
                } else if access.manual {
                    rows.push(tr(FormatKey::ManualSkill(skill)));
                }
            }
            if agent.scene == Scene::Standard {
                for name in binding.registered.as_ref().unwrap_or(&package.tools) {
                    rows.push(format!(
                        "{name} · {}",
                        if binding.settings.blocked_tools.contains(name) {
                            tr(TextKey::BindingDisabled)
                        } else {
                            tr(TextKey::PluginTools)
                        }
                    ));
                }
            }
        }
        if agent.scene == Scene::Knowledge {
            rows.push(tr(TextKey::KnowledgeModeSummary).into());
        } else if let Some(desk) = s.data.desk(&agent.id, &agent.model) {
            let c = &desk.connections;
            if !c.file_roots.is_empty() {
                rows.push(format!(
                    "{} · {}",
                    tr(TextKey::FileRoots),
                    c.file_roots.len()
                ));
            }
            rows.push(format!(
                "{} · {}",
                tr(TextKey::AgentDelegation),
                c.delegation.label()
            ));
            if c.delegated_tools {
                rows.push(tr(TextKey::DelegatedTools).into());
            }
            if c.chat_files != ChatFileScope::Ask {
                rows.push(format!(
                    "{} · {}",
                    tr(TextKey::ChatFileAccess),
                    c.chat_files.label()
                ));
            }
            if c.agent_writes != AgentWriteScope::Off {
                rows.push(format!(
                    "{} · {}",
                    tr(TextKey::AutomaticAgentWrites),
                    c.agent_writes.label()
                ));
            }
            if c.desktop {
                rows.push(tr(TextKey::InteractiveDesktop).into());
            }
            if !c.page.is_empty() {
                rows.push(tr(TextKey::RestrictedWebTools).into());
            }
            if !c.nodes.is_empty() {
                rows.push(tr(FormatKey::NodeCount(c.nodes.len())));
            }
            for server in c.mcp_servers() {
                if !server.enabled {
                    rows.push(tr(FormatKey::DisabledMcpServer(&server.name)));
                    continue;
                }
                rows.push(format!(
                    "MCP {} · {}",
                    server.name,
                    checked(server.checked_at)
                ));
                for t in server.tools {
                    rows.push(format!(
                        "{} / {} · {}",
                        server.name,
                        t.name,
                        if t.automatic {
                            tr(TextKey::Authorized)
                        } else {
                            tr(TextKey::PerCallApproval)
                        }
                    ));
                }
            }
        }
        if let Some(menu) = s.skill_menu.get(&agent.id) {
            for item in menu {
                rows.push(format!("/{} · {}", item.name, item.help()));
            }
        }
        if rows.is_empty() {
            rows.push(tr(TextKey::NoSkillsOrTools).into());
        }
        rows
    });
    view! {
        <details class="capabilities">
            <summary>{tr(FormatKey::SceneSettings(agent.scene.label()))}</summary>
            <small>{tr(TextKey::BindingScopeHint)}</small>
            <ul>{rows.into_iter().map(|v|view!{<li>{v}</li>}).collect_view()}</ul>
        </details>
    }
}

pub(super) fn profile(ui: Ui) -> impl IntoView {
    let a = ui.current();
    let id = a.id.clone();
    let (glyph, tone) = a.badge();
    let intro = ui
        .state
        .with(|s| s.identities.get(&id).cloned())
        .unwrap_or_else(|| tr(TextKey::MissingDescription).into());
    let paused = ui
        .state
        .with(|s| s.learning.get(&id).is_some_and(|l| l.paused));
    let model = ui.model();
    let independent = a.scene == Scene::Isolated;
    let preview = capabilities(ui, &a);
    view! {
        <div class="desk-line">
            <div class="agent-bio">
                <div class=format!("tile tone{tone}")>{icon(glyph)}</div>
                <div><h3>{a.display_name()}</h3><p>{intro}</p></div>
            </div>
            <button on:click=move|_|ui.document(id.clone(),"IDENTITY.md","")>{tr(TextKey::EditDescription)}</button>
        </div>
        <div class="desk-line">
            <div><h3>{icon("model")}{tr(TextKey::DefaultModel)}</h3>
                <p>{model.map(|m|tr(FormatKey::ModelContext { name: &m.name, window: m.window(), reserve: m.reserve() })).unwrap_or_else(||tr(TextKey::ModelNotConnected).into())}</p>
                {preview}
                <p>{tr(TextKey::ModelDataScopeHint)}</p>
            </div>
            <button class="on" on:click=move|_|ui.edit(Edit::Agent(a.clone()))>{icon("pen")}{tr(TextKey::EditAgent)}</button>
        </div>
        <div class="desk-line">
            <div><h3>{icon("brain")}{tr(TextKey::MemoryAndLearning)}</h3><p>{if independent{tr(TextKey::IsolatedLearningHint)}else if paused{tr(TextKey::LearningPaused)}else{tr(TextKey::LearningEnabled)}}</p></div>
            <button on:click=move|_|ui.goto(Route::Learning)>{tr(TextKey::LearningHistory)}{icon("right")}</button>
        </div>
    }
}

fn extension_heading(
    glyph: &'static str,
    title: TextKey,
    count: skills::ExtensionCount,
    actions: impl IntoView,
) -> impl IntoView {
    let summary = tr(FormatKey::ExtensionSummary {
        enabled: count.enabled,
        total: count.total,
    });
    view! {
        <div class="desk-line addon-heading">
            <div><h3>{icon(glyph)}{tr(title)}</h3><p>{summary}</p></div>
            <div class="recall-actions">{actions}</div>
        </div>
    }
}

fn workspace_skills(ui: Ui, agent: &Agent) -> impl IntoView + use<> {
    let directory = format!("agents/{}/skills/", agent.english_name);
    let (count, folders) = ui.state.with(|s| {
        (
            s.workspace_count(&agent.id),
            s.skill_folders.get(&agent.id).cloned().unwrap_or_default(),
        )
    });
    let entries = folders
        .into_iter()
        .filter(|f| f.reference.is_none() || !f.issue.is_empty())
        .map(|f| market::workspace_skill(ui, &agent.id, f))
        .collect_view();
    let show_path = RwSignal::new(count.total == 0);
    let actions = view! {
        <button aria-expanded=move||show_path.get().to_string() aria-controls="skill-directory"
            on:click=move|_|show_path.update(|open| *open = !*open)>
            {icon("folder")}{tr(TextKey::SkillDirectory)}
        </button>
    };
    view! {
        <div class="workspace-skills">
            {extension_heading("skill",TextKey::WorkspaceSkills,count,actions)}
            <div id="skill-directory" hidden=move||!show_path.get()>
                <code>{directory}</code><p>{tr(TextKey::WorkspaceSkillsHint)}</p>
            </div>
            <div class="cards">{entries}</div>
        </div>
    }
}

pub(super) fn skills(ui: Ui, search: RwSignal<String>, connected: bool) -> impl IntoView {
    let agent = ui.current();
    let all = RwSignal::new(false);
    let mut addons = ui.state.with(|s| s.data.addons.clone());
    addons.sort_by_key(|a| !agent.bindings.contains_key(&a.id));
    let unbound = addons.iter().any(|a| !agent.bindings.contains_key(&a.id));
    let count = skills::ExtensionCount {
        enabled: agent.addons.len(),
        total: agent.bindings.len(),
    };
    let actions = view! {
        {unbound.then(||view!{<button on:click=move|_|all.update(|a|*a = !*a)>{move||if all.get(){tr(TextKey::CurrentBindingsOnly)}else{tr(TextKey::AddFromInstalled)}}</button>})}
        <button on:click=move|_|ui.goto(Route::Market)>{icon("store")}{tr(TextKey::BrowseMarketplace)}</button>
    };
    view! {
        <div class="desk-line">
            <div><h3>{icon("skill")}{tr(TextKey::PrivateSkill)}</h3><p>{tr(TextKey::PrivateSkillHint)}</p></div>
            <button on:click=move|_|ui.goto(Route::Evaluation)>{tr(TextKey::SkillPerformance)}{icon("right")}</button>
        </div>
        {if connected{knowledge::entries(ui,Route::Skills,search).into_any()}else{no_model(ui).into_any()}}
        {workspace_skills(ui,&agent)}
        {extension_heading("pack",TextKey::ExtensionBindings,count,actions)}
        <div class="cards">
            {move||{
                let show_all=all.get();
                addons.iter().filter(|a|show_all||agent.bindings.contains_key(&a.id))
                    .map(|a|market::installed(ui,a.clone(),&agent)).collect_view()
            }}
        </div>
    }
}
