use super::*;
use crate::app::forms::CardIcon;

pub(super) fn tools(ui: Ui, c: Connections) -> impl IntoView {
    let servers = c.mcp_servers();
    let status = if servers.is_empty() {
        "尚未添加服务".into()
    } else {
        servers
            .iter()
            .map(|s| {
                if s.enabled {
                    format!("{}（{} 项）", s.name, s.tools.len())
                } else {
                    format!("{}（停用）", s.name)
                }
            })
            .collect::<Vec<_>>()
            .join("、")
    };
    view! {
        <div class="desk-line"><div><h3>{icon("plug")}"工具权限"</h3><p>"每个智能体和模型单独配置。MCP 可连接本机或远程服务。"</p></div>
        <button class="on" on:click=move|_|ui.panel(Panel::Connect)>"配置工具"</button></div>
        {[
            ("code","MCP 服务",status),
            ("cloud","浏览器",if c.page.is_empty(){"尚未指定可访问的页面".into()}else{c.page}),
            ("computer","设备节点",if c.nodes.is_empty(){"未授权".into()}else{c.nodes.join("、")}),
            ("computer","macOS 桌面",if c.desktop{"已授权打开指定应用与新建草稿"}else{"未授权"}.into())
        ].into_iter().map(|(glyph,name,status)|view!{<div class="desk-line"><div><h3>{icon(glyph)}{name}</h3><p>{status}</p></div></div>}).collect_view()}
    }
}

pub(super) fn messages(ui: Ui) -> impl IntoView {
    let linked = ui.connection();
    view! {
        <div class="desk-line"><div><h3>{icon("chat")}"消息渠道"</h3><p>"仅连接当前智能体和模型。切换模型或重启后台服务后需重新连接。"</p></div>
        {if let Some(c)=linked{
            view!{<button on:click=move|_|ui.apply(Request::Channel{agent:c.agent.clone(),model:c.model.clone(),service:"off".into(),secret:String::new(),chat:String::new()})>"断开渠道"</button>}.into_any()
        }else{view!{<button class="on" on:click=move|_|ui.panel(Panel::Channel)>"连接渠道"</button>}.into_any()}}</div>
        { [("telegram","Telegram","监听指定用户的私聊并回复，支持推送任务结果。"),("weixin","微信 iLink","接收指定用户的私聊并回复。"),("feishu_app","飞书自建应用","在指定会话中读取指定用户的消息并回复。"),("feishu","飞书群机器人","只推送已勾选发送结果的任务。")].into_iter().map(|(key,title,note)|{
            let label=ui.connection().filter(|c|c.service==key).map(|c|c.status).unwrap_or_else(||"未连接".into());
            view!{<div class="desk-line"><div><h3>{title}</h3><p>{note}</p></div><small>{label}</small></div>}
        }).collect_view()}
    }
}

/// Preview stored bindings only. Opening this panel must not start plugins,
/// initiate connections, or read credential-bearing settings.
fn capabilities(ui: Ui, agent: &Agent) -> impl IntoView + use<> {
    let rows = ui.state.with(|s| {
        let mut rows = vec![];
        if agent.scene == Scene::Isolated {
            rows.push("仅角色和本次问题，关闭本机记忆、工具、学习与协作".to_string());
            return rows;
        }
        let checked = |timestamp: Option<u64>| {
            timestamp
                .map(|t| format!("上次核对 {}", super::tasks::time(t)))
                .unwrap_or_else(|| "无核对时间".into())
        };
        for (id, binding) in &agent.bindings {
            let Some(package) = s.data.version(id, &binding.version) else {
                rows.push(format!("{id} · 缺少绑定版本"));
                continue;
            };
            let version: String = package.digest.chars().take(10).collect();
            let name = format!("{} · {version}", package.info.name);
            if !agent.addons.contains(id) {
                rows.push(format!("{name} · 绑定已停用"));
                continue;
            }
            if !package.missing.is_empty() {
                rows.push(format!("{name} · 缺少 {}", package.missing.join("、")));
                continue;
            }
            rows.push(format!("{name} · {}", checked(binding.checked_at)));
            for (skill, access) in &binding.settings.skills {
                if access.disabled {
                    rows.push(format!("/{skill} · 已禁用"));
                } else if access.manual {
                    rows.push(format!("/{skill} · 仅手动调用"));
                }
            }
            if agent.scene == Scene::Standard {
                for name in binding.registered.as_ref().unwrap_or(&package.tools) {
                    rows.push(format!(
                        "{name} · {}",
                        if binding.settings.blocked_tools.contains(name) {
                            "绑定已禁用"
                        } else {
                            "插件工具"
                        }
                    ));
                }
            }
        }
        if agent.scene == Scene::Knowledge {
            rows.push("仅使用文本技能和已核对的资料，关闭外接工具、脚本和协作者工具".into());
        } else if let Some(desk) = s.data.desk(&agent.id, &agent.model) {
            let c = &desk.connections;
            if c.desktop {
                rows.push("桌面操作 · 仅交互对话".into());
            }
            if !c.page.is_empty() {
                rows.push("受限网页工具".into());
            }
            if !c.nodes.is_empty() {
                rows.push(format!("设备节点 · {} 个", c.nodes.len()));
            }
            for server in c.mcp_servers() {
                if !server.enabled {
                    rows.push(format!("MCP {} · 已停用", server.name));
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
                            "已授权"
                        } else {
                            "逐次审批"
                        }
                    ));
                }
            }
        }
        if let Some(menu) = s.skill_menu.get(&agent.id) {
            for item in menu {
                rows.push(format!(
                    "/{} · {}",
                    item.name,
                    if item.issue.is_empty() {
                        &item.source
                    } else {
                        &item.issue
                    }
                ));
            }
        }
        if rows.is_empty() {
            rows.push("尚未绑定技能或工具".into());
        }
        rows
    });
    view! {
        <details class="capabilities">
            <summary>{format!("{} · 查看配置",agent.scene.label())}</summary>
            <small>"按已保存的绑定显示。运行时还会检查连接、依赖和本步权限。"</small>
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
        .unwrap_or_else(|| "还没有简介。可在身份文件中添加。".into());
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
                <div><h3>{a.name.clone()}</h3><p>{intro}</p></div>
            </div>
            <button on:click=move|_|ui.document(id.clone(),"IDENTITY.md","")>"编辑简介"</button>
        </div>
        <div class="desk-line">
            <div><h3>{icon("model")}"默认模型"</h3>
                <p>{model.map(|m|format!("{} · 窗口 {}，预留输出 {} token",m.name,m.window(),m.reserve())).unwrap_or_else(||"尚未连接模型".into())}</p>
                {preview}
                <p>"每个模型单独保存专属记忆、技能、计划和授权。切换模型后保留工作空间和扩展绑定。"</p>
            </div>
            <button class="on" on:click=move|_|ui.edit(Edit::Agent(a.clone()))>{icon("pen")}"编辑智能体"</button>
        </div>
        <div class="desk-line">
            <div><h3>{icon("brain")}"记忆与学习"</h3><p>{if independent{"独立问答不读取或写入学习记录。"}else if paused{"学习已暂停"}else{"学习已开启，反馈跟随当前智能体。"}}</p></div>
            <button on:click=move|_|ui.goto(Route::Learning)>"学习记录"{icon("right")}</button>
        </div>
    }
}

pub(super) fn skills(ui: Ui, search: RwSignal<String>, connected: bool) -> impl IntoView {
    let agent = ui.current();
    let all = RwSignal::new(false);
    let mut addons = ui.state.with(|s| s.data.addons.clone());
    addons.sort_by_key(|a| !agent.bindings.contains_key(&a.id));
    let unbound = addons.iter().any(|a| !agent.bindings.contains_key(&a.id));
    let counts = format!(
        "已启用 {} 项，共绑定 {} 项。切换模型后保留绑定。",
        agent.addons.len(),
        agent.bindings.len()
    );
    view! {
        <div class="desk-line">
            <div><h3>{icon("skill")}"专属技能"</h3><p>"仅在当前智能体和模型下生效。发布到全局库后，其他智能体可独立绑定。"</p></div>
            <button on:click=move|_|ui.goto(Route::Evaluation)>"技能效果"{icon("right")}</button>
        </div>
        {if connected{knowledge::entries(ui,Route::Skills,search).into_any()}else{no_model(ui).into_any()}}
        <div class="desk-line addon-heading">
            <div><h3>{icon("pack")}"扩展绑定"</h3><p>{counts}</p></div>
            <div class="recall-actions">
                {unbound.then(||view!{<button on:click=move|_|all.update(|a|*a = !*a)>{move||if all.get(){"只看当前绑定"}else{"从已安装中添加"}}</button>})}
                <button on:click=move|_|ui.goto(Route::Market)>{icon("store")}"浏览扩展市场"</button>
            </div>
        </div>
        <div class="cards">
            {move||{
                let show_all=all.get();
                addons.iter().filter(|a|show_all||agent.bindings.contains_key(&a.id))
                    .map(|a|market::installed(ui,a.clone(),&agent)).collect_view()
            }}
        </div>
    }
}
