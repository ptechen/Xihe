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

trait ModelForm {
    fn is_gateway(&self) -> bool;
    fn supports_evolution(&self) -> bool;
    fn protocol(&self) -> &'static str;
}

impl ModelForm for Model {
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
        tr(TextKey::NewAgent)
    } else {
        tr(TextKey::AddModel)
    };
    view! {
        {(!agents).then(||view!{
            <sidebar::SectionLinks ui>
                <button on:click=move|_|ui.edit(Edit::Model(Model::default()))>
                    {icon("plus")}{tr(TextKey::AddModel)}
                </button>
                {move||ui.state.with(|s|s.data.models.iter().map(|model|{
                    let model=model.clone();
                    let (glyph,_)=model.badge();
                    view!{
                        <button title=model.name.clone() on:click=move|_|ui.edit(Edit::Model(model.clone()))>
                            {icon(glyph)}<span class="cut">{model.name.clone()}</span>
                        </button>
                    }
                }).collect_view())}
            </sidebar::SectionLinks>
        })}
        <section class="scroll managed"><div class="content">
          <div class="hero manage">
            <div><h2>{if agents{tr(TextKey::Agents)}else{tr(TextKey::Models)}}</h2>
              <p>{if agents{tr(TextKey::AgentSettingsHint)}else{tr(TextKey::ModelSettingsHint)}}</p>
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
                    let model=models.iter().find(|m|m.id==a.model).map(|m|m.name.clone()).unwrap_or(tr(TextKey::NoModelConnected).into());
                    let edit=a.clone();let del=a.clone();let ext=a.id.clone();
                    let profile=a.id.clone();
                    let files=a.id.clone();
                    let details=a.id.clone();
                    let identity=a.id.clone();
                    let intro=ui.state.with(|s|s.identities.get(&a.id).cloned());
                    let count=ui.state.with(|s|s.extension_count(&a));
                    let paused=ui.state.with(|s|s.learning.get(&a.id).is_some_and(|p|p.paused));
                    view!{<div class="item card">
                      <div class="cardhead">
                        <div class=format!("tile tone{tone}")>{icon(glyph)}</div>
                        <div class="identity"><h3><button class="agent-name" title=tr(TextKey::ViewAgentDetails) aria-label=tr(FormatKey::AgentDetails(&a.display_name())) on:click=move|_|ui.detail(details.clone(),Route::Profile)>
                            <span class="cut">{a.display_name()}</span>{icon("right")}
                        </button></h3><div class="meta"><span class="cut">{model}</span></div></div>
                        <button class="get" on:click=move|_|ui.open(String::new(),a.id.clone())>{icon("chat")}{tr(TextKey::Chat)}</button>
                      </div>
                      <p class="clamp">{match intro {
                        Some(text)=>text.into_any(),
                        None=>view!{<button class="bindings" disabled=move||ui.pending.get()
                            on:click=move|_|ui.document(identity.clone(),"IDENTITY.md","")>{icon("plus")}{tr(TextKey::AddDescription)}</button>}.into_any()
                      }}</p>
                      <div class="actions agent-actions">
                        <button class="bindings" disabled=move||ui.pending.get() on:click=move|_|ui.detail(files.clone(),Route::Workspace)>{icon("folder")}{tr(TextKey::Workspace)}</button>
                        <button class="bindings" title=tr(FormatKey::EnabledExtensions { enabled: count.enabled, total: count.total }) on:click=move|_|ui.detail(ext.clone(),Route::Skills)>
                            {icon("pack")}{tr(TextKey::Extensions)}<span>{format!("{}/{}",count.enabled,count.total)}</span>
                        </button>
                        <button class="bindings learn-link" class:paused=paused on:click=move|_|ui.detail(profile.clone(),Route::Learning)>{icon("brain")}{if paused{tr(TextKey::LearningPaused)}else{tr(TextKey::SelfLearning)}}</button>
                        <div class="agent-management">
                          <button class="icon" title=tr(TextKey::EditAgent) aria-label=tr(TextKey::EditAgent) on:click=move|_|ui.edit(Edit::Agent(edit.clone()))>{icon("pen")}</button>
                          <button class="icon destructive" disabled={del.id=="main"} title=tr(TextKey::DeleteAgent) aria-label=tr(TextKey::DeleteAgent) on:click=move|_|ui.edit(Edit::Delete("agent".into(),del.id.clone(),del.display_name()))>{icon("delete")}</button>
                        </div>
                      </div>
                    </div>}
                }).collect_view().into_any()
            }else if models.is_empty(){
                view!{<div class="blank">{icon("layers")}<h3>{tr(TextKey::NoModelsConnected)}</h3><p>{tr(TextKey::SupportedModelsHint)}</p><p>{tr(TextKey::FirstModelHint)}</p></div>}.into_any()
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
                        <button class="get" on:click=move|_|ui.edit(Edit::Model(edit.clone()))>{icon("tune")}{if locked{tr(TextKey::EnterCredentials)}else{tr(TextKey::Settings)}}</button>
                      </div>
                      <p class="clamp">{m.base}</p>
                      <div class="desk-buttons">{model_check(ui,m.id.clone())}{m.needs_key.then(||ui.remember_button(m.id.clone()))}</div>
                      <div class="actions"><div class="grow"><small>{if locked{tr(TextKey::ReenterCredentials)}else if m.stream{tr(TextKey::Streaming)}else{tr(TextKey::FullReplies)}}</small></div>
                        {local.then(||view!{<button class="bindings evolve-link" class:enabled=enabled
                            aria-label=tr(TextKey::LocalModelEvolution) on:click=move|_|ui.open_evolution(model.clone(),enabled)>
                            {icon("trend")}{if enabled{tr(TextKey::EvolutionEnabled)}else{tr(TextKey::EvolutionDisabled)}}</button>})}
                        <button class="icon destructive" title=tr(TextKey::DeleteModel) aria-label=tr(TextKey::DeleteModel) on:click=move|_|ui.edit(Edit::Delete("model".into(),del.id.clone(),del.name.clone()))>{icon("delete")}</button>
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
    view! {<button type="submit" class="primary save" disabled=move||ui.pending.get()>{move||if ui.pending.get(){tr(TextKey::Processing)}else{name}}</button>}
}

fn agent_form(ui: Ui, a: Agent) -> impl IntoView {
    let scene = RwSignal::new(a.scene);
    let avatar = RwSignal::new(a.avatar);
    let name = RwSignal::new(a.name);
    let english = RwSignal::new(a.english_name);
    let main = a.id == "main";
    let id = a.id;
    let editing_current = !id.is_empty() && id == ui.session.agent.get_untracked();
    let initial = a.model.clone();
    let models = ui.state.get_untracked().data.models;
    let model = RwSignal::new(if a.model.is_empty() {
        models.first().map(|m| m.id.clone()).unwrap_or_default()
    } else {
        a.model
    });
    view! {
        <form on:submit=move|e|{e.prevent_default();ui.apply(Request::SaveAgent{agent:Agent{id:id.clone(),english_name:english.get_untracked(),scene:scene.get_untracked(),avatar:avatar.get_untracked(),name:name.get_untracked(),model:model.get_untracked(),..Default::default()}})}>
          <label>{tr(TextKey::Name)}<input required maxlength="40" placeholder=tr(TextKey::AgentNameExample) prop:value=name.get_untracked() on:input=move|e|name.set(event_target_value(&e))/></label>
          <label>{tr(TextKey::AgentEnglishName)}<input readonly=main maxlength="64" placeholder="product-researcher" prop:value=english.get_untracked() on:input=move|e|english.set(event_target_value(&e))/></label>
          {(!main).then(||view!{<small>{tr(TextKey::AgentEnglishHint)}</small>})}
          <div class="avatar-options" role="group" aria-label=tr(TextKey::Avatar)>
            {[(None,"bot",tr(TextKey::Auto)),(Some(Avatar::Bot),"bot",tr(TextKey::Assistant)),(Some(Avatar::Code),"code",tr(TextKey::Developer)),(Some(Avatar::Research),"trend",tr(TextKey::Researcher)),(Some(Avatar::Writing),"pen",tr(TextKey::Writer))].into_iter().map(|(value,glyph,title)|view!{
                <button type="button" title=title aria-label=title aria-pressed=move||(avatar.get()==value).to_string()
                    on:click=move|_|avatar.set(value)>{if value.is_some(){icon(glyph).into_any()}else{title.into_any()}}</button>
            }).collect_view()}
          </div>
          <label>{tr(TextKey::DefaultModel)}<select on:change=move|e|model.set(event_target_value(&e))>
              {models.is_empty().then(||view!{<option value="">{tr(TextKey::AddModelFirst)}</option>})}
              {models.into_iter().map(|m|view!{<option value=m.id.clone() selected=model.get_untracked()==m.id>{format!("{} · {}",m.name,m.base)}</option>}).collect_view()}
          </select></label>
          {move||(editing_current&&model.get()!=initial).then(||ui.switch_impact())}
          <label>{tr(TextKey::AgentMode)}<select on:change=move|e|scene.set(match event_target_value(&e).as_str(){
              "knowledge"=>Scene::Knowledge, "isolated"=>Scene::Isolated, _=>Scene::Standard
          })>
            <option value="standard" selected=a.scene==Scene::Standard>{tr(TextKey::Collaboration)}</option>
            <option value="knowledge" selected=a.scene==Scene::Knowledge>{tr(TextKey::KnowledgeQa)}</option>
            <option value="isolated" selected=a.scene==Scene::Isolated>{tr(TextKey::IsolatedQa)}</option>
          </select></label>
          <small>{move||match scene.get(){
            Scene::Standard=>tr(TextKey::CollaborationHint),
            Scene::Knowledge=>tr(TextKey::KnowledgeQaHint),
            Scene::Isolated=>tr(TextKey::IsolatedQaHint),
          }}</small>
          <small>{tr(TextKey::WorkspaceSettingsHint)}</small>
          {save(ui,tr(TextKey::SaveAgent))}
        </form>
    }
}
fn model_check(ui: Ui, id: String) -> impl IntoView {
    let label = RwSignal::new(String::new());
    let running = RwSignal::new(false);
    view! {<button disabled=move||running.get() on:click=move|_|{
        if !window().confirm_with_message(tr(TextKey::ProbeWarning)).unwrap_or(false){return}
        running.set(true);
        let id=id.clone();
        spawn_local(async move{
            match call::<[bool;3]>(Request::CheckModel{id}).await{
                Ok([stream,tools,vision])=>{label.try_set(format!("✓ · SSE {} · tools {} · image {}",if stream{"✓"}else{"?"},if tools{"✓"}else{"?"},if vision{"✓"}else{"?"}));}
                Err(e)=>ui.error.set(e)
            }
            running.try_set(false);
        })
    }>{tr(TextKey::ProbeConnection)}</button><small>{move||label.get()}</small>}
}
fn model_form(ui: Ui, m: Model) -> impl IntoView {
    let window = RwSignal::new(m.context_tokens);
    let reserve = RwSignal::new(m.output_tokens);
    let fixed = !m.id.is_empty();
    let fallback = RwSignal::new(m.fallback.clone());
    let options = ui.state.with_untracked(|s| {
        s.data
            .models
            .iter()
            .filter(|other| other.id != m.id && !other.is_gateway())
            .cloned()
            .collect::<Vec<_>>()
    });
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
        e.prevent_default();ui.apply(Request::SaveModel{model:Model{id:m.id.clone(),fallback:if gateway.get_untracked(){String::new()}else{fallback.get_untracked()},name:name.get_untracked(),base:base.get_untracked(),anthropic:anthropic.get_untracked(),bearer:anthropic.get_untracked()&&bearer.get_untracked(),stream:stream.get_untracked(),context_tokens:window.get_untracked(),output_tokens:reserve.get_untracked(),needs_key:false},key:key.get_untracked()})
      }>
        <label>{tr(TextKey::Protocol)}<select disabled=fixed on:change=move|e|{
            let choice=event_target_value(&e);
            let native=choice=="anthropic";anthropic.set(native);gateway.set(choice=="gateway");
            if gateway.get_untracked(){base.set(gw.into());name.set("openclaw:main".into());}
            else {
                if [local,claude,gw,""].contains(&base.get_untracked().as_str()){base.set(if native{claude}else{local}.into())}
                name.set(String::new());
            }
            key.set(String::new());bearer.set(false)
        }><option value="openai" selected=!m.anthropic&&!gateway.get_untracked()>"OpenAI · Chat Completions"</option><option value="anthropic" selected=m.anthropic>"Anthropic · Messages"</option><option value="gateway" selected=gateway.get_untracked()>"OpenClaw Gateway"</option></select></label>
        <Show when=move||gateway.get()><small>{tr(TextKey::OpenClawConnectionHint)}</small></Show>
        <label>{tr(TextKey::ServiceUrl)}<input required type="url" readonly=fixed prop:value=move||base.get() on:input=move|e|{base.set(event_target_value(&e));key.set(String::new())}/></label>
        <label>{tr(TextKey::ModelId)}<input required readonly=fixed placeholder=tr(TextKey::ModelIdHint) prop:value=move||name.get() on:input=move|e|name.set(event_target_value(&e))/></label>
        <Show when=move||anthropic.get()>
            <label>{tr(TextKey::Authentication)}<select disabled=fixed on:change=move|e|{bearer.set(event_target_value(&e)=="bearer");key.set(String::new())}><option selected=!bearer.get_untracked() value="key">"x-api-key"</option><option selected=bearer.get_untracked() value="bearer">"Bearer Token"</option></select></label>
        </Show>
        <label>{move||if gateway.get(){tr(TextKey::GatewayToken)}else if bearer.get(){tr(TextKey::AccessToken)}else{tr(TextKey::ApiKey)}}<input autocomplete="new-password" type="password" prop:value=move||key.get() placeholder=tr(TextKey::CredentialsHint) on:input=move|e|key.set(event_target_value(&e))/></label>
        <label class="inline"><input type="checkbox" prop:checked=stream.get_untracked() on:change=move|e|stream.set(event_target_checked(&e))/>{tr(TextKey::StreamingHint)}</label>
        <details class="model-window"><summary>{tr(TextKey::TokenBudget)}</summary>
          <label>{tr(TextKey::ContextWindow)}<input type="number" min="1024" max="4194304" placeholder=tr(TextKey::DefaultContextWindow)
             prop:value=token_value(m.context_tokens)
             on:input=move|e|window.set(event_target_value(&e).parse().unwrap_or_default())/></label>
          <label>{tr(TextKey::ReservedOutput)}<input type="number" min="1" max="4194303" placeholder=tr(TextKey::DefaultReservedOutput)
             prop:value=token_value(m.output_tokens)
             on:input=move|e|reserve.set(event_target_value(&e).parse().unwrap_or_default())/></label>
          <small>{tr(TextKey::TokenBudgetHint)}</small>
        </details>
        {(!options.is_empty()).then(||view!{
            <label>{tr(TextKey::FallbackModel)}<select disabled=move||gateway.get() prop:value=move||fallback.get() on:change=move|e|fallback.set(event_target_value(&e))>
            <option value="">"—"</option>
            {options.into_iter().map(|o|view!{<option value=o.id>{o.name}</option>}).collect_view()}</select></label>
            <small>{tr(TextKey::FallbackHint)}</small>
        })}
        {save(ui,tr(TextKey::SaveModel))}
      </form>
    }
}
#[component]
pub(super) fn Editor(ui: Ui, edit: Edit) -> impl IntoView {
    let input = RwSignal::new(String::new());
    let plugin = RwSignal::new(false);
    let (title,content)= match edit{
        Edit::AppUpdate(version)=>(tr(TextKey::CheckAppUpdate),updater::panel(ui,version).into_any()),
        Edit::Center(panel)=>center::editor(ui,panel),
        Edit::Learning(id)=>(tr(TextKey::SelfLearning),learning::panel(ui,id).into_any()),
        Edit::Feedback(room,index)=>(tr(TextKey::CorrectionsAndPreferences),learning::options(ui,room,index).into_any()),
        Edit::ConfirmLearning(id,action)=>(tr(TextKey::ConfirmAction),learning::confirm(ui,id,action).into_any()),
        Edit::Agent(a)=>(if a.id.is_empty(){tr(TextKey::NewAgent)}else{tr(TextKey::EditAgent)},agent_form(ui,a).into_any()),
        Edit::Evolution(id)=>(tr(TextKey::LocalModelEvolution),evolution::panel(ui,id).into_any()),
        Edit::ImportSamples(id)=>(tr(TextKey::ImportReviewedSamples),evolution::import_form(ui,id).into_any()),
        Edit::ConfirmEvolution(id,action)=>(tr(TextKey::ModelEvolution),evolution::confirm(ui,id,action).into_any()),
        Edit::Model(m)=>(if m.id.is_empty(){tr(TextKey::AddModel)}else{tr(TextKey::ModelSettings)},model_form(ui,m).into_any()),
        Edit::Delete(kind,id,label)=>(tr(TextKey::ConfirmRemoval),view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Delete{kind:kind.clone(),id:id.clone()})}><p>{tr(FormatKey::RemoveItem { label: &label, data_warning: if kind=="model" || kind=="agent" {tr(TextKey::DeleteAgentDataWarning)}else{""}, training_warning: if kind=="model" && ui.state.with_untracked(|s|s.data.evolution.contains_key(&id)) {tr(TextKey::DeleteModelTrainingWarning)}else{""} })}</p>{save(ui,tr(TextKey::ConfirmRemoval))}</form>}.into_any()),
        Edit::Binding(id)=>(tr(TextKey::BindingSettings),skills::binding(ui,id)),
        Edit::RemoveBinding(id)=>(tr(TextKey::RemoveBinding),skills::remove(ui,id,false)),
        Edit::Uninstall(id)=>(tr(TextKey::UninstallGlobally),skills::remove(ui,id,true)),
        Edit::Skills(id)=>(tr(TextKey::SkillsAndVersions),skills::details(ui,id)),
        Edit::Compare(id,preview,rollback)=>(tr(TextKey::CompareVersions),skills::comparison(ui,id,*preview,rollback)),
        Edit::PublishSkill(id)=>(tr(TextKey::PublishGlobalSkill),skills::publish(ui,id)),
        Edit::Export(source)=>(tr(TextKey::ExportSkill),skills::export(ui,source)),
        Edit::Local=>(tr(TextKey::LocalImport),view!{<form on:submit=move|e|{e.prevent_default();ui.edit(Edit::Install(Listing{source:input.get_untracked(),plugin:plugin.get_untracked(),name:tr(TextKey::LocalExtension).into(),..Default::default()}))}>
            <label>{tr(TextKey::ExtensionType)}<select on:change=move|e|plugin.set(event_target_value(&e)=="plugin")><option value="skill">{tr(TextKey::SkillManifest)}</option><option value="plugin">{tr(TextKey::PluginManifest)}</option></select></label>
            <label>{tr(TextKey::ExtensionDirectory)}<input required placeholder=tr(TextKey::AbsolutePath) on:input=move|e|input.set(event_target_value(&e))/></label>
            <small>{tr(TextKey::ImportDirectoryHint)}</small>{save(ui,tr(TextKey::Next))}
        </form>}.into_any()),
        Edit::Config(id)=>{
            let agent=ui.current();
            let version=agent.bindings.get(&id).map(|b|b.version.clone()).unwrap_or_default();
            (tr(TextKey::PluginSettings),view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Configure{agent:agent.id.clone(),id:id.clone(),version:version.clone(),config:input.get_untracked()})}>
            <b>{agent.display_name()}</b>
            <label>"pluginConfig"<textarea rows=7 required placeholder="{}" on:input=move|e|input.set(event_target_value(&e))></textarea></label>
            <small>{tr(TextKey::PluginSettingsHint)}</small>{save(ui,tr(TextKey::ApplySettings))}
        </form>}.into_any())},
        Edit::Install(item)=>(tr(TextKey::ConfirmInstall),view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::Install{source:item.source.clone(),plugin:item.plugin,trusted:true,icon:item.icon.clone()})}>
            <b>{item.display_name()}</b><small>{item.source.clone()}</small><p>{item.display_summary()}</p>
            <div class="notice">{if item.plugin{tr(TextKey::InstallPluginWarning)}else{tr(TextKey::InstallSkillWarning)}}</div>{save(ui,tr(TextKey::TrustAndInstall))}
        </form>}.into_any()),
        Edit::Enable(addon)=>{let version=addon.version_id().to_owned();let agent=ui.current();(tr(TextKey::EnablePlugin),view!{<form on:submit=move|e|{e.prevent_default();ui.apply(Request::EnableVersion{agent:agent.id.clone(),id:addon.id.clone(),version:version.clone()})}>
          <b>{format!("{} · {}",agent.display_name(),addon.info.display_name())}</b><small>{addon.info.source}</small><p>{tr(FormatKey::DeclaredPluginTools(&if addon.tools.is_empty(){tr(TextKey::RegisteredByPlugin).into()}else{addon.tools.join(tr(TextKey::ListSeparator))}))}</p>
          <div class="notice">{tr(TextKey::EnablePluginWarning)}</div>{save(ui,tr(TextKey::TrustAndEnable))}
        </form>}.into_any())},
        Edit::Closed=>("",().into_any())
    };
    view! {<div class="overlay"><div role="dialog" aria-modal="true" aria-labelledby="modal-title" class="modal">
        <div class="title"><h2 id="modal-title">{title}</h2><button class="icon" disabled=move||ui.pending.get() aria-label=tr(TextKey::Close) on:click=move|_|ui.edit(Edit::Closed)>{icon("close")}</button></div>
        {content}
    </div></div>}
}
