use super::*;

pub(super) trait CardIcon {
    fn badge(&self) -> (&'static str, u8);
}

impl CardIcon for Agent {
    fn badge(&self) -> (&'static str, u8) {
        if let Some(avatar) = self.avatar {
            return match avatar {
                Avatar::Bot => ("bot", 0),
                Avatar::Research => ("trend", 1),
                Avatar::Writing => ("pen", 2),
                Avatar::Code => ("code", 3),
            };
        }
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
    let page = ui.page.get_untracked();
    let agents = page == Route::Agents;
    let new = if agents {
        "新建智能体"
    } else {
        "添加模型"
    };
    view! {
        <section class="scroll managed"><div class="content">
          <div class="hero manage">
            <div><h2>{if agents{"智能体"}else{"模型服务"}}</h2>
              <p>{if agents{"配置模型、工作空间和工具权限"}else{"管理本机推理和远程模型连接"}}</p>
            </div>
            {page.illustration()}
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
                    let files=a.id.clone();
                    let details=a.id.clone();
                    let identity=a.id.clone();
                    let intro=ui.state.with(|s|s.identities.get(&a.id).cloned());
                    let paused=ui.state.with(|s|s.learning.get(&a.id).is_some_and(|p|p.paused));
                    view!{<div class="item card">
                      <div class="cardhead">
                        <div class=format!("tile tone{tone}")>{icon(glyph)}</div>
                        <div class="identity"><h3><button class="agent-name" title="查看智能体详情" aria-label=format!("查看{}的详情",a.name) on:click=move|_|ui.detail(details.clone(),Route::Profile)>
                            <span class="cut">{a.name.clone()}</span>{icon("right")}
                        </button></h3><div class="meta"><span class="cut">{model}</span></div></div>
                        <button class="get" on:click=move|_|ui.open(String::new(),a.id.clone())>{icon("chat")}"对话"</button>
                      </div>
                      <p class="clamp">{match intro {
                        Some(text)=>text.into_any(),
                        None=>view!{<button class="bindings" disabled=move||ui.pending.get()
                            on:click=move|_|ui.document(identity.clone(),"IDENTITY.md","")>{icon("plus")}"添加简介"</button>}.into_any()
                      }}</p>
                      <div class="actions agent-actions">
                        <button class="bindings" disabled=move||ui.pending.get() on:click=move|_|ui.detail(files.clone(),Route::Workspace)>{icon("folder")}"工作空间"</button>
                        <button class="bindings" title=format!("扩展 · 已启用 {}/{}",a.addons.len(),a.bindings.len()) on:click=move|_|ui.detail(ext.clone(),Route::Skills)>{icon("pack")}"扩展"<span>{format!("{}/{}",a.addons.len(),a.bindings.len())}</span></button>
                        <button class="bindings learn-link" class:paused=paused on:click=move|_|ui.detail(profile.clone(),Route::Learning)>{icon("brain")}{if paused{"学习已暂停"}else{"自我学习"}}</button>
                        <div class="agent-management">
                          <button class="icon" title="编辑智能体" aria-label="编辑智能体" on:click=move|_|ui.edit(Edit::Agent(edit.clone()))>{icon("pen")}</button>
                          <button class="icon" title="删除智能体" aria-label="删除智能体" on:click=move|_|ui.edit(Edit::Delete("agent".into(),del.id.clone(),del.name.clone()))>{icon("delete")}</button>
                        </div>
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
    let scene = RwSignal::new(a.scene);
    let avatar = RwSignal::new(a.avatar);
    let name = RwSignal::new(a.name);
    let id = a.id;
    let models = ui.state.get_untracked().data.models;
    let model = RwSignal::new(if a.model.is_empty() {
        models.first().map(|m| m.id.clone()).unwrap_or_default()
    } else {
        a.model
    });
    view! {
        <form on:submit=move|e|{e.prevent_default();ui.apply(Request::SaveAgent{agent:Agent{id:id.clone(),scene:scene.get_untracked(),avatar:avatar.get_untracked(),name:name.get_untracked(),model:model.get_untracked(),..Default::default()}})}>
          <label>"名称"<input required maxlength="40" placeholder="例如，产品研究员" prop:value=name.get_untracked() on:input=move|e|name.set(event_target_value(&e))/></label>
          <div class="avatar-options" role="group" aria-label="头像">
            {[(None,"bot","自动"),(Some(Avatar::Bot),"bot","助手"),(Some(Avatar::Code),"code","开发"),(Some(Avatar::Research),"trend","研究"),(Some(Avatar::Writing),"pen","写作")].into_iter().map(|(value,glyph,title)|view!{
                <button type="button" title=title aria-label=title aria-pressed=move||(avatar.get()==value).to_string()
                    on:click=move|_|avatar.set(value)>{if value.is_some(){icon(glyph).into_any()}else{title.into_any()}}</button>
            }).collect_view()}
          </div>
          <label>"默认模型"<select on:change=move|e|model.set(event_target_value(&e))>
              {models.is_empty().then(||view!{<option value="">"请先添加模型"</option>})}
              {models.into_iter().map(|m|view!{<option value=m.id.clone() selected=model.get_untracked()==m.id>{format!("{} · {}",m.name,m.base)}</option>}).collect_view()}
          </select></label>
          <label>"对话与任务场景"<select on:change=move|e|scene.set(match event_target_value(&e).as_str(){
              "knowledge"=>Scene::Knowledge, "isolated"=>Scene::Isolated, _=>Scene::Standard
          })>
            <option value="standard" selected=a.scene==Scene::Standard>"标准协作"</option>
            <option value="knowledge" selected=a.scene==Scene::Knowledge>"知识问答"</option>
            <option value="isolated" selected=a.scene==Scene::Isolated>"独立问答"</option>
          </select></label>
          <small>{move||match scene.get(){
            Scene::Standard=>"按当前绑定使用技能、记忆和已授权工具。",
            Scene::Knowledge=>"使用记忆、文本技能和技能资料。关闭外接工具、脚本和协作者工具。",
            Scene::Isolated=>"只使用角色和本次问题。关闭历史、个人资料、学习、技能、工具和协作。",
          }}</small>
          <small>"在智能体的工作空间里设置身份、人格和工作规则。"</small>
          {save(ui,"保存智能体")}
        </form>
    }
}
fn model_form(ui: Ui, m: Model) -> impl IntoView {
    let window = RwSignal::new(m.context_tokens);
    let reserve = RwSignal::new(m.output_tokens);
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
    let token_value = |n: u32| if n > 0 { n.to_string() } else { String::new() };
    view! {
      <form autocomplete="off" on:submit=move|e|{
        e.prevent_default();ui.apply(Request::SaveModel{model:Model{id:m.id.clone(),name:name.get_untracked(),base:base.get_untracked(),anthropic:anthropic.get_untracked(),bearer:anthropic.get_untracked()&&bearer.get_untracked(),stream:stream.get_untracked(),context_tokens:window.get_untracked(),output_tokens:reserve.get_untracked(),needs_key:false},key:key.get_untracked()})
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
        <details class="model-window"><summary>"上下文与输出预算"</summary>
          <label>"上下文窗口（token）"<input type="number" min="1024" max="4194304" placeholder="默认 32768"
             prop:value=token_value(m.context_tokens)
             on:input=move|e|window.set(event_target_value(&e).parse().unwrap_or_default())/></label>
          <label>"预留输出（token）"<input type="number" min="1" max="4194303" placeholder="默认取窗口的 1/4，最多 4096"
             prop:value=token_value(m.output_tokens)
             on:input=move|e|reserve.set(event_target_value(&e).parse().unwrap_or_default())/></label>
          <small>"按服务实际容量填写。窗口紧张时先压缩较早的对话，手动指定的输出预算也会限制生成长度。"</small>
        </details>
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
        Edit::Delete(kind,id,label)=>("确认移除",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Delete{kind:kind.clone(),id:id.clone()})}><p>{format!("从 Xihe 中移除「{label}」？{}{}此操作不可撤销。",if kind=="model" || kind=="agent" {"对应的模型专属记忆、技能、计划和工具授权也会删除。看板作业和智能体工作空间的 Markdown 文件仍保留在本机。"}else{""},if kind=="model" && ui.state.with_untracked(|s|s.data.evolution.contains_key(&id)) {"该模型的训练样本和适配器也会一并删除。"}else{""})}</p>{save(ui,"确认移除")}</form>}.into_any()),
        Edit::Binding(id)=>("绑定设置",skills::binding(ui,id)),
        Edit::RemoveBinding(id)=>("移除绑定",skills::remove(ui,id,false)),
        Edit::Uninstall(id)=>("全局卸载",skills::remove(ui,id,true)),
        Edit::Skills(id)=>("技能与版本",skills::details(ui,id)),
        Edit::Compare(id,preview,rollback)=>("比较版本",skills::comparison(ui,id,*preview,rollback)),
        Edit::PublishSkill(id)=>("发布到全局技能库",skills::publish(ui,id)),
        Edit::Export(source)=>("导出技能",skills::export(ui,source)),
        Edit::Local=>("本地导入",view!{<form on:submit=move|e|{e.prevent_default();ui.edit(Edit::Install(Listing{source:input.get_untracked(),plugin:plugin.get_untracked(),name:"本地扩展".into(),..Default::default()}))}>
            <label>"扩展类型"<select on:change=move|e|plugin.set(event_target_value(&e)=="plugin")><option value="skill">"技能 · SKILL.md"</option><option value="plugin">"插件 · openclaw.plugin.json"</option></select></label>
            <label>"扩展目录"<input required placeholder="输入绝对路径" on:input=move|e|input.set(event_target_value(&e))/></label>
            <small>"仅复制指定的扩展目录。请先检查其中是否包含隐私文件。"</small>{save(ui,"下一步")}
        </form>}.into_any()),
        Edit::Config(id)=>{
            let agent=ui.current();
            let version=agent.bindings.get(&id).map(|b|b.version.clone()).unwrap_or_default();
            ("插件配置",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Configure{agent:agent.id.clone(),id:id.clone(),version:version.clone(),config:input.get_untracked()})}>
            <b>{agent.name}</b>
            <label>"pluginConfig"<textarea rows=7 required placeholder="{}" on:input=move|e|input.set(event_target_value(&e))></textarea></label>
            <small>"JSON 对象仅用于此智能体。填入 {} 可清空配置。移除绑定、切换版本或停止服务后清除。"</small>{save(ui,"应用配置")}
        </form>}.into_any())},
        Edit::Install(item)=>("确认安装",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Install{source:item.source.clone(),plugin:item.plugin,trusted:true,icon:item.icon.clone()})}>
            <b>{item.name}</b><small>{item.source.clone()}</small><p>{item.summary}</p>
            <div class="notice">{if item.plugin{"插件可能执行本机代码。安装即接受该软件包声明的能力，请仅安装已核对来源的插件。安装后进入全局库，默认未绑定。"}else{"技能可能包含第三方指令和文件。安装后进入全局库，仅在你启用后才会向模型提供技能内容。"}}</div>{save(ui,"信任并安装")}
        </form>}.into_any()),
        Edit::Enable(addon)=>{let version=addon.version_id().to_owned();let agent=ui.current();("启用插件",view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::EnableVersion{agent:agent.id.clone(),id:addon.id.clone(),version:version.clone()})}>
          <b>{format!("{} · {}",agent.name,addon.info.name)}</b><small>{addon.info.source}</small><p>{format!("已声明的工具：{}",if addon.tools.is_empty(){"由插件动态注册".into()}else{addon.tools.join("、")})}</p>
          <div class="notice">"启用后，此智能体可自动调用插件。插件在本机只读沙箱中运行，不能联网、写文件或启动子进程。请只启用可信插件。"</div>{save(ui,"信任并启用")}
        </form>}.into_any())},
        Edit::Closed=>("",().into_any())
    };
    view! {<div class="overlay"><div role="dialog" aria-modal="true" aria-labelledby="modal-title" class="modal">
        <div class="title"><h2 id="modal-title">{title}</h2><button class="icon" disabled=move||ui.pending.get() aria-label="关闭" on:click=move|_|ui.edit(Edit::Closed)>{icon("close")}</button></div>
        {content}
    </div></div>}
}
