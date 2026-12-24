use super::*;

trait CardIcon {
    fn badge(&self) -> (&'static str, u8);
}

impl CardIcon for Agent {
    fn badge(&self) -> (&'static str, u8) {
        let name = self.name.to_lowercase();
        let matches = |terms: &[&str]| terms.iter().any(|term| name.contains(term));
        if matches(&["代码", "编程", "开发", "code", "programmer"]) {
            ("code", 3)
        } else if matches(&["研究", "调研", "分析", "research", "analyst"]) {
            ("trend", 1)
        } else if matches(&["写作", "文案", "编辑", "writer", "editor"]) {
            ("pen", 2)
        } else {
            ("bot", 0)
        }
    }
}

impl Model {
    fn is_gateway(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        !self.anthropic && (name.starts_with("openclaw:") || name.starts_with("openclaw/"))
    }

    fn supports_evolution(&self) -> bool {
        !self.anthropic
            && !self.is_gateway()
            && web_sys::Url::new(&self.base).is_ok_and(|url| {
                matches!(url.hostname().as_str(), "localhost" | "127.0.0.1" | "[::1]")
            })
    }

    fn protocol(&self) -> &'static str {
        if self.anthropic {
            "Anthropic Messages"
        } else if self.is_gateway() {
            "OpenClaw Gateway"
        } else {
            "OpenAI Chat Completions"
        }
    }
}

impl CardIcon for Model {
    fn badge(&self) -> (&'static str, u8) {
        if self.anthropic {
            return ("skill", 0);
        }
        if self.is_gateway() {
            return ("pack", 1);
        }
        let local = web_sys::Url::new(&self.base).is_ok_and(|url| {
            let host = url.hostname();
            host == "localhost"
                || host == "[::1]"
                || host
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if local { ("layers", 3) } else { ("cloud", 2) }
    }
}

#[component]
pub(super) fn Manage(ui: Ui) -> impl IntoView {
    let agents = ui.page.get_untracked() == "智能体";
    let (new, illustration) = if agents {
        ("新建智能体", "agents")
    } else {
        ("添加模型", "models")
    };
    view! {
        <section class="scroll managed"><div class="content">
          <div class="hero manage">
            <div><h2>{if agents{"智能体"}else{"模型服务"}}</h2>
              <p>{if agents{"为每个智能体选择模型、指令和扩展"}else{"管理本机推理和远程模型连接"}}</p>
            </div>
            <div class="service-art" aria-hidden="true">
              <img class="ember" src=format!("public/illustrations/{illustration}-ember.svg") alt=""/>
              <img class="silver" src=format!("public/illustrations/{illustration}-silver.svg") alt=""/>
            </div>
            <button class="import" on:click=move|_|ui.edit(if agents{Edit::Agent(Agent::default())}else{Edit::Model(Model::default())})>{icon("plus")}{new}</button>
          </div>
          <div class="cards">
          {move||{
            let (people,models,unlocked)=ui.state.with(|s|(s.data.agents.clone(),s.data.models.clone(),s.unlocked.clone()));
            if agents {
                people.into_iter().map(|a|{
                    let (glyph,tone) = a.badge();
                    let model=models.iter().find(|m|m.id==a.model).map(|m|m.name.clone()).unwrap_or("未连接模型".into());
                    let edit=a.clone();let del=a.clone();let ext=a.id.clone();
                    let profile=a.id.clone();
                    let paused=ui.state.with(|s|s.learning.get(&a.id).is_some_and(|p|p.paused));
                    view!{<div class="item card">
                      <div class="cardhead">
                        <div class=format!("tile tone{tone}")>{icon(glyph)}</div>
                        <div class="identity"><h3 class="cut">{a.name}</h3><div class="meta"><span class="cut">{model}</span></div></div>
                        <button class="get" on:click=move|_|ui.open(String::new(),a.id.clone())>{icon("chat")}"对话"</button>
                      </div>
                      <p class="clamp">{a.prompt}</p>
                      <div class="actions">
                        <button class="bindings" on:click=move|_|{ui.choose(ext.clone());ui.goto("扩展市场")}>{icon("pack")}{format!("扩展 {}",a.addons.len())}</button>
                        <button class="bindings learn-link" class:paused=paused on:click=move|_|ui.edit(Edit::Learning(profile.clone()))>{icon("brain")}{if paused{"学习已暂停"}else{"自我学习"}}</button>
                        <div class="grow"></div>
                        <button class="icon" title="编辑智能体" aria-label="编辑智能体" on:click=move|_|ui.edit(Edit::Agent(edit.clone()))>{icon("pen")}</button>
                        <button class="icon" title="删除智能体" aria-label="删除智能体" on:click=move|_|ui.edit(Edit::Delete("agent".into(),del.id.clone(),del.name.clone()))>{icon("delete")}</button>
                      </div>
                    </div>}
                }).collect_view().into_any()
            }else if models.is_empty(){
                view!{<div class="blank">{icon("layers")}<h3>"还没有连接模型"</h3><p>"可以添加 OpenAI 兼容服务、Anthropic Messages 或 OpenClaw Gateway。"</p><p>"第一个模型会自动绑定到已有智能体。"</p></div>}.into_any()
            }else{
                models.into_iter().map(|m|{
                    let del=m.clone();let edit=m.clone();
                    let locked=m.needs_key&&!unlocked.contains(&m.id);
                    let protocol=m.protocol();
                    let (glyph,tone)=m.badge();
                    let local=m.supports_evolution();
                    let model=m.id.clone();
                    let enabled=ui.state.with(|s|s.data.evolution.get(&m.id).is_some_and(|c|c.enabled));
                    view!{<div class="item card">
                      <div class="cardhead">
                        <div class=format!("tile tone{tone}")>{icon(glyph)}</div>
                        <div class="identity"><h3 class="cut" title=m.name.clone()>{m.name.clone()}</h3><div class="meta"><span class="cut">{protocol}</span></div></div>
                        <button class="get" on:click=move|_|ui.edit(Edit::Model(edit.clone()))>{icon("tune")}{if locked{"输入凭据"}else{"设置"}}</button>
                      </div>
                      <p class="clamp">{m.base}</p>
                      <div class="actions"><div class="grow"><small>{if locked{"需要重新输入凭据"}else if m.stream{"流式回复"}else{"按轮回复"}}</small></div>
                        {local.then(||view!{<button class="bindings evolve-link" class:enabled=enabled
                            aria-label="本地模型进化" on:click=move|_|ui.open_evolution(model.clone(),enabled)>
                            {icon("trend")}{if enabled{"模型进化 · 已开启"}else{"模型进化 · 已关闭"}}</button>})}
                        <button class="icon" title="删除模型" aria-label="删除模型" on:click=move|_|ui.edit(Edit::Delete("model".into(),del.id.clone(),del.name.clone()))>{icon("delete")}</button>
                      </div>
                    </div>}
                }).collect_view().into_any()
            }
          }}
          </div>
        </div></section>
    }
}

fn save(ui: Ui, name: &'static str) -> impl IntoView {
    view! {<button type="submit" class="primary save" disabled=move||ui.pending.get()>{move||if ui.pending.get(){"处理中…"}else{name}}</button>}
}

fn agent_form(ui: Ui, a: Agent) -> impl IntoView {
    let name = RwSignal::new(a.name);
    let prompt = RwSignal::new(a.prompt);
    let id = a.id;
    let models = ui.state.get_untracked().data.models;
    let model = RwSignal::new(if a.model.is_empty() {
        models.first().map(|m| m.id.clone()).unwrap_or_default()
    } else {
        a.model
    });
    view! {
        <form on:submit=move|e|{e.prevent_default();ui.apply(Request::SaveAgent{agent:Agent{id:id.clone(),name:name.get_untracked(),prompt:prompt.get_untracked(),model:model.get_untracked(),..Default::default()}})}>
          <label>"名称"<input required maxlength="40" placeholder="例如，产品研究员" prop:value=name.get_untracked() on:input=move|e|name.set(event_target_value(&e))/></label>
          <label>"默认模型"<select on:change=move|e|model.set(event_target_value(&e))>
              {models.is_empty().then(||view!{<option value="">"请先添加模型"</option>})}
              {models.into_iter().map(|m|view!{<option value=m.id.clone() selected=model.get_untracked()==m.id>{format!("{} · {}",m.name,m.base)}</option>}).collect_view()}
          </select></label>
          <label>"角色指令"<textarea placeholder="说明智能体的职责、工作方式和输出要求" rows=6 prop:value=prompt.get_untracked() on:input=move|e|prompt.set(event_target_value(&e))></textarea></label>
          {save(ui,"保存智能体")}
        </form>
    }
}
fn model_form(ui: Ui, m: Model) -> impl IntoView {
    let fixed = !m.id.is_empty();
    let gateway = RwSignal::new(m.is_gateway());
    let gw = "http://127.0.0.1:18789/v1";
    let name = RwSignal::new(m.name);
    let local = "http://127.0.0.1:8000/v1";
    let claude = "https://api.anthropic.com/v1";
    let base = RwSignal::new(if fixed { m.base } else { local.into() });
    let key = RwSignal::new(String::new());
    let anthropic = RwSignal::new(m.anthropic);
    let bearer = RwSignal::new(m.bearer);
    let stream = RwSignal::new(!fixed || m.stream);
    view! {
      <form autocomplete="off" on:submit=move|e|{
        e.prevent_default();ui.apply(Request::SaveModel{model:Model{id:m.id.clone(),name:name.get_untracked(),base:base.get_untracked(),anthropic:anthropic.get_untracked(),bearer:anthropic.get_untracked()&&bearer.get_untracked(),stream:stream.get_untracked(),needs_key:false},key:key.get_untracked()})
      }>
        <label>"接口协议"<select disabled=fixed on:change=move|e|{
            let choice=event_target_value(&e);
            let native=choice=="anthropic";anthropic.set(native);gateway.set(choice=="gateway");
            if gateway.get_untracked(){base.set(gw.into());name.set("openclaw:main".into());}
            else {
                if [local,claude,gw,""].contains(&base.get_untracked().as_str()){base.set(if native{claude}else{local}.into())}
                name.set(String::new());
            }
            key.set(String::new());bearer.set(false)
        }><option value="openai" selected=!m.anthropic&&!gateway.get_untracked()>"OpenAI · Chat Completions"</option><option value="anthropic" selected=m.anthropic>"Anthropic · Messages"</option><option value="gateway" selected=gateway.get_untracked()>"OpenClaw Gateway"</option></select></label>
        <Show when=move||gateway.get()><small>"连接已开启 Chat Completions 的网关。输入 openclaw:智能体ID，使用该网关已配置的插件和技能。"</small></Show>
        <label>"服务地址"<input required type="url" readonly=fixed prop:value=move||base.get() on:input=move|e|{base.set(event_target_value(&e));key.set(String::new())}/></label>
        <label>"模型 ID"<input required readonly=fixed placeholder="填写服务使用的模型名称" prop:value=move||name.get() on:input=move|e|name.set(event_target_value(&e))/></label>
        <Show when=move||anthropic.get()>
            <label>"认证方式"<select disabled=fixed on:change=move|e|{bearer.set(event_target_value(&e)=="bearer");key.set(String::new())}><option selected=!bearer.get_untracked() value="key">"x-api-key"</option><option selected=bearer.get_untracked() value="bearer">"Bearer Token"</option></select></label>
        </Show>
        <label>{move||if gateway.get(){"Gateway 令牌"}else if bearer.get(){"访问令牌"}else{"API 密钥"}}<input autocomplete="new-password" type="password" prop:value=move||key.get() placeholder="仅保存在内存中，本机服务可留空" on:input=move|e|key.set(event_target_value(&e))/></label>
        <label class="inline"><input type="checkbox" prop:checked=stream.get_untracked() on:change=move|e|stream.set(event_target_checked(&e))/>"流式回复（使用工具时按轮返回）"</label>
        {save(ui,"保存模型")}
      </form>
    }
}
#[component]
pub(super) fn Editor(ui: Ui, edit: Edit) -> impl IntoView {
    let input = RwSignal::new(String::new());
    let plugin = RwSignal::new(false);
    let (title,content)= match edit{
        Edit::Center(panel)=>center::editor(ui,panel),
        Edit::Learning(id)=>("自我学习",learning::panel(ui,id).into_any()),
        Edit::Feedback(room,index)=>("纠正与偏好",learning::options(ui,room,index).into_any()),
        Edit::ConfirmLearning(id,action)=>("确认操作",learning::confirm(ui,id,action).into_any()),
        Edit::Agent(a)=>(if a.id.is_empty(){"新建智能体"}else{"编辑智能体"},agent_form(ui,a).into_any()),
        Edit::Evolution(id)=>("本地模型进化",evolution::panel(ui,id).into_any()),
        Edit::ImportSamples(id)=>("导入审核样本",evolution::import_form(ui,id).into_any()),
        Edit::ConfirmEvolution(id,action)=>("模型进化",evolution::confirm(ui,id,action).into_any()),
        Edit::Model(m)=>(if m.id.is_empty(){"添加模型"}else{"模型设置"},model_form(ui,m).into_any()),
        Edit::Delete(kind,id,label)=>("确认移除",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Delete{kind:kind.clone(),id:id.clone()})}><p>{format!("从 Xihe 中移除「{label}」？{}{}此操作不可撤销。",if kind=="model" || kind=="agent" {"对应的工作中心记忆、技能、计划和工具授权也会删除。看板作业及其资料仍保留在本机。"}else{""},if kind=="model" && ui.state.with_untracked(|s|s.data.evolution.contains_key(&id)) {"该模型的训练样本和适配器也会一并删除。"}else{""})}</p>{save(ui,"确认移除")}</form>}.into_any()),
        Edit::Local=>("本地导入",view!{<form on:submit=move|e|{e.prevent_default();ui.edit(Edit::Install(Listing{source:input.get_untracked(),plugin:plugin.get_untracked(),name:"本地扩展".into(),..Default::default()}))}>
            <label>"扩展类型"<select on:change=move|e|plugin.set(event_target_value(&e)=="plugin")><option value="skill">"技能 · SKILL.md"</option><option value="plugin">"插件 · openclaw.plugin.json"</option></select></label>
            <label>"扩展目录"<input required placeholder="输入绝对路径" on:input=move|e|input.set(event_target_value(&e))/></label>
            <small>"仅复制指定的扩展目录。请先检查其中是否包含隐私文件。"</small>{save(ui,"下一步")}
        </form>}.into_any()),
        Edit::Config(id)=>("插件配置",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Configure{id:id.clone(),config:input.get_untracked()})}>
            <label>"pluginConfig"<textarea rows=7 required placeholder="{}" on:input=move|e|input.set(event_target_value(&e))></textarea></label>
            <small>"填写 JSON 对象，覆盖该插件的会话配置。后台服务停止后清除。"</small>{save(ui,"应用配置")}
        </form>}.into_any()),
        Edit::Install(item)=>("确认安装",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Install{source:item.source.clone(),plugin:item.plugin,trusted:true,icon:item.icon.clone()})}>
            <b>{item.name}</b><small>{item.source.clone()}</small><p>{item.summary}</p>
            <div class="notice">{if item.plugin{"插件可能执行本机代码。安装即接受该软件包声明的能力，请仅安装已核对来源的插件。安装后默认停用。"}else{"技能可能包含第三方指令和文件。安装后默认停用，仅在你启用后才会向模型提供技能内容。"}}</div>{save(ui,"信任并安装")}
        </form>}.into_any()),
        Edit::Enable(addon)=>("启用插件",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Toggle{agent:ui.agent.get_untracked(),id:addon.id.clone(),enable:true})}>
          <b>{addon.info.name}</b><small>{addon.info.source}</small><p>{format!("已声明的工具：{}",if addon.tools.is_empty(){"由插件动态注册".into()}else{addon.tools.join("、")})}</p>
          <div class="notice">"启用后，此智能体可自动调用插件。插件在本机只读沙箱中运行，不能联网、写文件或启动子进程。请只启用可信插件。"</div>{save(ui,"信任并启用")}
        </form>}.into_any()),
        Edit::Closed=>("",().into_any())
    };
    view! {<div class="overlay"><div role="dialog" aria-modal="true" aria-labelledby="modal-title" class="modal">
        <div class="title"><h2 id="modal-title">{title}</h2><button class="icon" disabled=move||ui.pending.get() aria-label="关闭" on:click=move|_|ui.edit(Edit::Closed)>{icon("close")}</button></div>
        {content}
    </div></div>}
}
