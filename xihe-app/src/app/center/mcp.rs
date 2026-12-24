use super::*;

#[derive(Clone, Copy)]
struct Service {
    config: RwSignal<McpServer>,
    items: RwSignal<Vec<RemoteTool>>,
    status: RwSignal<String>,
    ready: RwSignal<bool>,
}

fn same(a: &RemoteTool, b: &RemoteTool) -> bool {
    a.kind == b.kind
        && a.name == b.name
        && a.fingerprint == b.fingerprint
        && a.description == b.description
        && a.schema == b.schema
}

impl Service {
    fn new(config: McpServer) -> Self {
        Self {
            items: RwSignal::new(config.tools.clone()),
            config: RwSignal::new(config),
            status: RwSignal::new("尚未测试".into()),
            ready: RwSignal::new(false),
        }
    }

    fn inspect(self, ui: Ui) {
        let server = self.config.get_untracked();
        self.status.set("正在连接…".into());
        self.ready.set(false);
        ui.pending.set(true);
        spawn_local(async move {
            match call::<McpReport>(Request::InspectMcp { server }).await {
                Ok(report) => {
                    let mut changed = false;
                    self.config.update(|s| {
                        s.checked_at = Some((js_sys::Date::now() / 1000.) as u64);
                        let old = s.tools.len();
                        s.tools.retain(|t| report.items.iter().any(|i| same(t, i)));
                        changed = old != s.tools.len();
                        if s.tools.is_empty() {
                            s.enabled = false;
                        }
                    });
                    self.status.set(format!(
                        "测试通过 · {} · {} 项{}",
                        report.version,
                        report.items.len(),
                        if changed {
                            "，定义已变化，请重新勾选"
                        } else {
                            ""
                        }
                    ));
                    self.items.set(report.items);
                    self.ready.set(true);
                }
                Err(e) => self.status.set(e),
            }
            ui.pending.set(false);
        });
    }
    fn authorize(self, ui: Ui) {
        let server = self.config.get_untracked();
        self.ready.set(false);
        self.status
            .set("请在系统浏览器完成授权，等待时间最多 3 分钟".into());
        ui.pending.set(true);
        spawn_local(async move {
            match call::<McpServer>(Request::AuthorizeMcp { server }).await {
                Ok(updated) => {
                    self.config.set(updated);
                    self.status.set("授权成功，请测试连接".into());
                }
                Err(e) => self.status.set(e),
            }
            ui.pending.set(false);
        });
    }
    fn forget(self, ui: Ui) {
        let credential = self.config.with_untracked(|s| s.credential.clone());
        ui.pending.set(true);
        spawn_local(async move {
            match call::<()>(Request::ForgetMcp { credential }).await {
                Ok(()) => {
                    self.config.update(|s| {
                        s.enabled = false;
                        s.trusted = false;
                    });
                    self.ready.set(false);
                    self.status.set("临时凭据已清除，请重新导入或授权".into());
                }
                Err(e) => self.status.set(e),
            }
            ui.pending.set(false);
        });
    }

    fn row(self, ui: Ui, item: RemoteTool) -> impl IntoView {
        let kind = match item.kind.as_str() {
            "resource" => "资源",
            "prompt" => "模板",
            _ => "工具",
        };
        let name = item.name.clone();
        let description = item.description.clone();
        let schema = serde_json::to_string_pretty(&item.schema).unwrap_or_default();
        let key = StoredValue::new(item);
        let config = self.config;
        let selected = move || {
            config.with(|s| {
                s.tools
                    .iter()
                    .find(|t| key.with_value(|i| same(i, t)))
                    .map(|t| t.automatic)
            })
        };
        view! {
            <div class="mcp-item">
                <label class="inline"><input type="checkbox"
                    disabled=move||ui.pending.get() || (selected().is_none() && config.with(|s|s.tools.len()>=20))
                    prop:checked=move||selected().is_some()
                    on:change=move|e|config.update(|s|{
                        let item=key.get_value();
                        s.tools.retain(|t|!same(t,&item));
                        if event_target_checked(&e) {
                            if s.tools.is_empty(){s.enabled=true;}
                            s.tools.push(RemoteTool{automatic:false,..item});
                        }
                        if s.tools.is_empty(){s.enabled=false;}
                    })/>{format!("{kind}　{name}")}</label>
                <Show when=move||selected().is_some()>
                    <label class="inline"><input type="checkbox" disabled=move||ui.pending.get()
                        prop:checked=move||selected()==Some(true)
                        on:change=move|e|config.update(|s|if let Some(t)=s.tools.iter_mut().find(|t|key.with_value(|i|same(i,t))){
                            t.automatic=event_target_checked(&e)
                        })/>"自动调用"</label>
                </Show>
                <details><summary>{description}</summary><pre>{schema}</pre></details>
            </div>
        }
    }

    fn panel(self, ui: Ui, list: Servers) -> impl IntoView {
        let cfg = self.config;
        let s = cfg.get_untracked();
        let host = !s.command.is_empty();
        let login = !s.client_id.is_empty();
        let endpoint = if host {
            format!("宿主命令　{} {}", s.command, serde_json::json!(s.args))
        } else if !s.url.is_empty() {
            format!("HTTP　{}", s.url)
        } else {
            format!("只读沙箱　{}", s.entry)
        };
        view! {
            <section class="mcp-service">
                <div class="mcp-head"><strong>{s.name}</strong>
                <label class="inline"><input type="checkbox" prop:checked=move||cfg.with(|s|s.enabled)
                    disabled=move||ui.pending.get()||cfg.with(|s|s.tools.is_empty() || (host && !s.trusted))
                    on:change=move|e|cfg.update(|s|s.enabled=event_target_checked(&e))/>
                    {move||cfg.with(|s|if s.enabled{"已启用"}else{"停用"})}
                </label></div>
                <small>{endpoint}</small>
                {host.then(||view!{<label class="inline notice"><input type="checkbox" disabled=move||ui.pending.get()
                    prop:checked=move||cfg.with(|s|s.trusted) on:change=move|e|cfg.update(|s|{
                        s.trusted=event_target_checked(&e); if !s.trusted{s.enabled=false}
                    })/>"信任此命令。发现时就会以本机用户权限运行，可联网、读写文件和启动进程。"</label>})}
                {login.then(||view!{<small>{format!("OAuth　{}　{}",s.client_id,s.scope)}</small>})}
                <div class="mcp-actions">
                    {login.then(||view!{<button type="button" disabled=move||ui.pending.get() on:click=move|_|self.authorize(ui)>"浏览器授权"</button>})}
                    <button type="button" disabled=move||ui.pending.get()||cfg.with(|s|host&&!s.trusted)
                        on:click=move|_|self.inspect(ui)>{move||if self.items.with(Vec::is_empty){"发现工具"}else{"重新连接"}}</button>
                    <Show when=move||cfg.with(|s|!s.credential.is_empty())>
                        <button type="button" disabled=move||ui.pending.get() on:click=move|_|self.forget(ui)>"清除临时凭据"</button>
                    </Show>
                    <button type="button" disabled=move||ui.pending.get() on:click=move|_|list.0.update(|v|v.retain(|t|t.config!=cfg))>"移除"</button>
                </div>
                <small role="status" class:passed=move||self.ready.get()>{move||self.status.get()}</small>
                {move||self.items.get().into_iter().map(|t|self.row(ui,t)).collect_view()}
            </section>
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Servers(RwSignal<Vec<Service>>);
impl Servers {
    pub fn new(configs: Vec<McpServer>) -> Self {
        Self(RwSignal::new(
            configs.into_iter().map(Service::new).collect(),
        ))
    }
    pub fn saved(self) -> Vec<McpServer> {
        self.0
            .with_untracked(|v| v.iter().map(|s| s.config.get_untracked()).collect())
    }
    fn add(self, ui: Ui, servers: Vec<McpServer>) -> bool {
        if self.0.with_untracked(Vec::len) + servers.len() > 8 {
            ui.error.set("每组最多 8 个服务".into());
            return false;
        }
        if self.0.with_untracked(|v| {
            v.iter().any(|s| {
                s.config
                    .with_untracked(|c| servers.iter().any(|n| n.name == c.name))
            })
        }) {
            ui.error.set("名称重复，请先移除同名服务再添加".into());
            return false;
        }
        self.0
            .update(|v| v.extend(servers.into_iter().map(Service::new)));
        true
    }

    pub fn editor(self, ui: Ui) -> impl IntoView {
        let config = RwSignal::new(String::new());
        let entry = RwSignal::new(String::new());
        let name = RwSignal::new(String::new());
        let mode = RwSignal::new("entry".to_string());
        let submit = move |_| {
            ui.error.set(String::new());
            let kind = mode.get_untracked();
            if kind != "json" {
                let mut s = McpServer {
                    name: name.get_untracked().trim().to_string(),
                    ..Default::default()
                };
                let value = entry.get_untracked().trim().to_string();
                if kind == "entry" {
                    s.entry = value;
                } else {
                    s.url = value;
                }
                if self.add(ui, vec![s]) {
                    entry.set(String::new());
                    name.set(String::new());
                }
                return;
            }
            ui.pending.set(true);
            spawn_local(async move {
                match call::<Vec<McpServer>>(Request::ImportMcp {
                    config: config.get_untracked(),
                })
                .await
                {
                    Ok(servers) => {
                        if self.add(ui, servers) {
                            config.set(String::new());
                        }
                    }
                    Err(e) => ui.error.set(e),
                }
                ui.pending.set(false);
            });
        };
        view! {
            <div class="mcp-editor">
                <div class="mcp-head"><strong>"MCP 服务"</strong><small>{move||format!("{} / 8",self.0.with(Vec::len))}</small></div>
                <small>"每个服务最多选择 20 项。默认每次询问，勾选自动调用后，计划任务和获授权的协作者也能使用。保存后对新请求生效。"</small>
                {move||self.0.get().into_iter().map(|service|service.panel(ui,self)).collect_view()}
                <label>"添加服务"<select disabled=move||ui.pending.get() on:change=move|e|{mode.set(event_target_value(&e));entry.set(String::new())}>
                    <option value="entry">"本机 Node.js · 只读沙箱"</option><option value="http">"远程 Streamable HTTP"</option><option value="json">"导入 mcpServers JSON"</option>
                </select></label>
                <Show when=move||mode.get()!="json">
                    <label>"服务名称"<input maxlength="48" placeholder="例如 docs" disabled=move||ui.pending.get() prop:value=move||name.get() on:input=move|e|name.set(event_target_value(&e))/></label>
                    <label>{move||if mode.get()=="entry"{"MCP 服务入口"}else{"服务地址"}}
                        <input disabled=move||ui.pending.get() placeholder=move||if mode.get()=="entry"{"/独立目录/server.mjs"}else{"https://example.com/mcp"}
                            prop:value=move||entry.get() on:input=move|e|entry.set(event_target_value(&e))/></label>
                    <small>{move||if mode.get()=="entry"{"服务可读取入口所在目录，请使用独立目录。"}else{"本机允许回环 HTTP。需要凭据或 OAuth 时请导入 JSON。"}}</small>
                </Show>
                <Show when=move||mode.get()=="json">
                    <label>"服务配置"<textarea rows=4 spellcheck="false" autocomplete="off" disabled=move||ui.pending.get()
                        placeholder=r#"{"mcpServers":{"docs":{"url":"https://example.com/mcp","clientId":"xihe"}}}"#
                        prop:value=move||config.get() on:input=move|e|config.set(event_target_value(&e))/></label>
                    <small>"支持 command、args、env、url、headers。OAuth 使用 clientId、scope 和 port。仅 env 和 headers 保存在内存，请勿把密钥写进命令或参数。"</small>
                </Show>
                <button type="button" class="probe" disabled=move||ui.pending.get()||if mode.get()=="json"{config.get().trim().is_empty()}else{name.get().trim().is_empty()||entry.get().trim().is_empty()}
                    on:click=submit>{icon("plus")}{move||if mode.get()=="json"{"导入配置"}else{"添加服务"}}</button>
            </div>
        }
    }
}
