use super::*;

pub(super) fn write(ui: Ui, e: Knowledge) -> impl IntoView {
    let title = RwSignal::new(e.title);
    let body = RwSignal::new(if e.pending.is_empty() {
        e.body
    } else {
        e.pending
    });
    let pin = RwSignal::new(e.pinned);
    let skill = e.skill;
    let allowed = RwSignal::new(e.allowed.join(" "));
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            ui.desk(DeskAction::Write{id:e.id.clone(),title:title.get_untracked(),body:body.get_untracked(),skill,allowed:allowed.get_untracked().split_whitespace().map(String::from).collect(),pinned:pin.get_untracked()})
        }>
        <label>{if skill{tr(TextKey::SkillName)}else{tr(TextKey::MemoryTitle)}}<input required maxlength="48" prop:value=title.get_untracked()
            placeholder=if skill{tr(TextKey::SkillNameExample)}else{tr(TextKey::MemoryTitleExample)} on:input=move|ev|title.set(event_target_value(&ev))/></label>
        <label>{if skill{tr(TextKey::SkillInstructions)}else{tr(TextKey::MemoryContent)}}<textarea required rows=6 prop:value=body.get_untracked() on:input=move|ev|body.set(event_target_value(&ev))></textarea></label>
        {if skill{view!{<label>{tr(TextKey::AllowedTools)}<input placeholder=tr(TextKey::AllowedToolsHint) prop:value=allowed.get_untracked() on:input=move|e|allowed.set(event_target_value(&e))/></label>
                <small>{tr(TextKey::SkillUsageHint)}</small>}.into_any()}
            else{view!{<label class="inline"><input type="checkbox" prop:checked=e.pinned on:change=move|ev|pin.set(event_target_checked(&ev))/>{tr(TextKey::PrioritizeMemory)}</label>}.into_any()}}
        <small>{tr(TextKey::MemoryPrivacyHint)}</small>
        <button class="primary save" disabled=move||ui.pending.get()>{tr(TextKey::SaveAndEnable)}</button>
        </form>
    }
}

pub(super) fn plan(ui: Ui) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let peers = RwSignal::new(Vec::<String>::new());
    let review = RwSignal::new(false);
    let source = RwSignal::new(String::new());
    let keyword = RwSignal::new(String::new());
    let execute = RwSignal::new(false);
    let schema = RwSignal::new(String::new());
    let timed = RwSignal::new(false);
    let frequency = RwSignal::new(String::from("interval"));
    let clock = RwSignal::new(String::from("09:00"));
    let zone = RwSignal::new(String::new());
    let cron = RwSignal::new("0 9 * * MON".to_string());
    let preview = RwSignal::new(String::new());
    let rule = move || {
        let value = clock.get_untracked();
        let mode = frequency.get_untracked();
        let (hour, minute) = value
            .split_once(':')
            .and_then(|(h, m)| Some((h.parse().ok()?, m.parse().ok()?)))?;
        let cron = if mode == "cron" {
            cron.get_untracked().trim().to_string()
        } else {
            String::new()
        };
        if mode == "cron" && cron.is_empty() {
            return None;
        }
        Some(Calendar {
            hour,
            minute,
            weekdays: mode == "weekdays",
            timezone: zone.get_untracked(),
            cron,
        })
    };
    let delay = RwSignal::new(10);
    let minutes = RwSignal::new(0);
    let deliver = RwSignal::new(false);
    let current = ui.current().id;
    let profiles = ui.state.with_untracked(|s| {
        s.data
            .agents
            .iter()
            .filter(|a| a.id != current)
            .filter_map(|a| {
                s.data.models.iter().find(|m| m.id == a.model).map(|m| {
                    (
                        format!("{}:{}", a.id, m.id),
                        format!("{} · {}", a.display_name(), m.name),
                    )
                })
            })
            .collect::<Vec<_>>()
    });
    let reviewers = profiles
        .iter()
        .take(2)
        .map(|v| v.0.clone())
        .collect::<Vec<_>>();
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            let raw = schema.get_untracked();
            let output_schema = if raw.trim().is_empty() || peers.with_untracked(Vec::is_empty) {
                None
            } else {
                match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(value) if value.is_object() => Some(value),
                    _ => {
                        ui.error.set(tr(TextKey::InvalidSchemaObject).into());
                        return;
                    }
                }
            };
            let plan=Plan{output_schema,review_last:review.get_untracked()&&peers.with_untracked(|p|p.len()>=2),execute_peers:execute.get_untracked()&&!timed.get_untracked(),text:text.get_untracked(),peers:peers.get_untracked(),deliver:deliver.get_untracked()};
            if timed.get_untracked(){
                let (calendar, delay, minutes) = match frequency.get_untracked().as_str() {
                    "interval" => (None,delay.get_untracked(),minutes.get_untracked()),
                    _ => {
                        let Some(calendar)=rule() else {
                            ui.error.set(tr(TextKey::InvalidRunTime).into()); return;
                        };
                        (Some(calendar),1,0)
                    }
                };
                let source=source.get_untracked();
                let watch=(!source.trim().is_empty()).then(||Watch{source,contains:keyword.get_untracked(),..Default::default()});
                ui.desk(DeskAction::Schedule{watch,plan,calendar,delay,minutes})
            }
            else{ui.run_plan(plan)}
        }>
            <label>{tr(TextKey::TaskContent)}<textarea rows=4 required prop:value=move||text.get() placeholder=tr(TextKey::TaskPlaceholder) on:input=move|e|text.set(event_target_value(&e))></textarea></label>
            {(!profiles.is_empty()).then(||view!{
                <div class="desk-choices"><b>{tr(TextKey::OptionalCollaborators)}</b>
                {(reviewers.len()==2).then(||view!{
                    <button type="button" on:click=move|_|{
                        peers.set(reviewers.clone());review.set(false);execute.set(false);deliver.set(false);
                        text.update(|t|t.push_str(tr(TextKey::ReviewSteps)));
                    }>{tr(TextKey::ReviewTemplate)}</button>
                })}
                {profiles.into_iter().map(|(key,label)|{let value=key.clone();view!{<label class="inline"><input type="checkbox" prop:checked=move||peers.with(|v|v.contains(&value)) on:change=move|ev|peers.update(|ids|{
                    if event_target_checked(&ev){ids.push(key.clone())}else{ids.retain(|v|*v!=key)}
                })/>{label}</label>}}).collect_view()}
                <small>{tr(TextKey::CollaboratorPermissionsHint)}</small>
                <Show when=move||!peers.with(Vec::is_empty)>
                    <label>{tr(TextKey::OutputSchema)}
                        <textarea rows=3 spellcheck="false" placeholder=r#"{"type":"object","required":["summary"],"properties":{"summary":{"type":"string"}}}"#
                            prop:value=move||schema.get() on:input=move|e|schema.set(event_target_value(&e))></textarea>
                    </label>
                    <small>{tr(TextKey::OutputSchemaHint)}</small>
                </Show>
                <Show when=move||peers.with(|v|v.len()>=2)>
                    <label class="inline"><input type="checkbox" prop:checked=move||review.get() on:change=move|e|{review.set(event_target_checked(&e));execute.set(false)}/>{tr(TextKey::ReviewLast)}</label>
                    <small>{tr(TextKey::ReviewLastHint)}</small>
                </Show>
                <Show when=move||!timed.get()&&!peers.get().is_empty()&&(!review.get()||peers.get().len()<2)>
                <label class="inline"><input type="checkbox" prop:checked=move||execute.get() on:change=move|e|execute.set(event_target_checked(&e))/>{tr(TextKey::AllowCollaboratorTools)}</label>
                <small>{tr(TextKey::CollaboratorToolsHint)}</small>
                </Show></div>
            })}
            <label class="inline"><input type="checkbox" on:change=move|ev|timed.set(event_target_checked(&ev))/>{tr(TextKey::ScheduleTask)}</label>
            <Show when=move||timed.get()>
                <label>{tr(TextKey::WatchSource)}<input maxlength=2048 placeholder="https://… · /path/to/file · event:build" prop:value=move||source.get() on:input=move|e|source.set(event_target_value(&e))/></label>
                <Show when=move||!source.get().trim().is_empty()>
                    <small>{tr(TextKey::WatchHint)}</small>
                    <label>{tr(TextKey::WatchKeyword)}<input maxlength=512 prop:value=move||keyword.get() on:input=move|e|keyword.set(event_target_value(&e))/></label>
                </Show>
                <label>{tr(TextKey::CalendarMode)}
                    <select prop:value=move||frequency.get() on:change=move|e|frequency.set(event_target_value(&e))>
                      <option value="interval">{tr(TextKey::CalendarInterval)}</option>
                      <option value="daily">{tr(TextKey::CalendarDaily)}</option>
                      <option value="cron">{tr(TextKey::CronMode)}</option><option value="weekdays">{tr(TextKey::CalendarWeekdays)}</option>
                    </select>
                </label>
                <Show when=move||frequency.get()=="interval" fallback=move||view!{
                    <Show when=move||frequency.get()=="cron" fallback=move||view!{
                    <label>{tr(TextKey::CalendarTime)}<input type="time" required prop:value=move||clock.get() on:input=move|e|clock.set(event_target_value(&e))/></label>}>
                      <label>"Cron · 0 9 * * MON"<input required maxlength=128 prop:value=move||cron.get() on:input=move|e|cron.set(event_target_value(&e))/></label>
                    </Show>
                    <label>{tr(TextKey::ZoneName)}<input placeholder="Asia/Shanghai" prop:value=move||zone.get() on:input=move|e|zone.set(event_target_value(&e))/></label>
                    <button type="button" on:click=move|_|{
                        if let Some(calendar)=rule(){spawn_local(async move{
                            preview.set(call::<Vec<u64>>(Request::PreviewSchedule{calendar}).await.map(|ts|ts.into_iter().map(i18n::local_time).collect::<Vec<_>>().join(" · ")).unwrap_or_else(|e|e))
                        })}
                    }>{tr(TextKey::NextThree)}</button><small>{move||preview.get()}</small>
                }>
                <label>{tr(TextKey::InitialDelay)}<input type="number" min="1" max="525600" required prop:value=delay.get_untracked().to_string() on:input=move|e|delay.set(event_target_value(&e).parse().unwrap_or_default())/></label>
                <label>{tr(TextKey::RepeatInterval)}<input type="number" min="0" max="525600" required prop:value=minutes.get_untracked().to_string() on:input=move|e|minutes.set(event_target_value(&e).parse().unwrap_or_default())/></label>
                </Show>
                <small>{tr(TextKey::SchedulePermissionsHint)}</small>
            </Show>
            {ui.connection().map(|c|view!{<label class="inline"><input type="checkbox" prop:checked=move||deliver.get() on:change=move|e|deliver.set(event_target_checked(&e))/>{tr(FormatKey::DeliverToChannel(&c.service))}</label>})}
            <button class="primary save" disabled=move||ui.pending.get()>{move||if timed.get(){tr(TextKey::SaveSchedule)}else{tr(TextKey::RunNow)}}</button>
        </form>
    }
}

pub(super) fn connect(ui: Ui) -> impl IntoView {
    let c = ui.board().connections;
    let servers = mcp::Servers::new(c.mcp_servers());
    let nodes = RwSignal::new(c.nodes.join("\n"));
    let search = RwSignal::new(c.search);
    let page = RwSignal::new(c.page);
    let steps = RwSignal::new(c.steps);
    let desktop = RwSignal::new(c.desktop);
    let folders = RwSignal::new(c.file_roots.join("\n"));
    let chat_files = RwSignal::new(c.chat_files);
    let agent_writes = RwSignal::new(c.agent_writes);
    let delegation = RwSignal::new(c.delegation);
    let delegated_tools = RwSignal::new(c.delegated_tools);
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            let file_roots=folders.get_untracked().lines().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect();
            let connections=Connections{file_roots,delegation:delegation.get_untracked(),delegated_tools:delegated_tools.get_untracked(),chat_files:chat_files.get_untracked(),agent_writes:agent_writes.get_untracked(),search:search.get_untracked().trim().to_owned(),nodes:nodes.get_untracked().split_whitespace().map(String::from).collect(),servers:servers.saved(),page:page.get_untracked(),steps:steps.get_untracked(),desktop:desktop.get_untracked(),..Default::default()};
            ui.desk(DeskAction::Connect{connections});
        }>
            <label class="inline">
                <input type="checkbox" prop:checked=move||delegation.get()==DelegationScope::Automatic
                    on:change=move|e|delegation.set(if event_target_checked(&e){DelegationScope::Automatic}else{DelegationScope::Off})/>
                {tr(TextKey::AgentDelegation)}
            </label>
            <small>{tr(TextKey::DelegationHint)}</small>
            <label class="inline">
                <input type="checkbox" prop:checked=move||delegated_tools.get()
                    on:change=move|e|delegated_tools.set(event_target_checked(&e))/>
                {tr(TextKey::DelegatedTools)}
            </label>
            <small>{tr(TextKey::DelegatedToolsHint)}</small>
            <small>{tr(TextKey::BasicFiles)}</small>
            <label>{tr(TextKey::ChatFileAccess)}
                <select on:change=move|e|chat_files.set(match event_target_value(&e).as_str(){
                    "own"=>ChatFileScope::Own,"all"=>ChatFileScope::All,_=>ChatFileScope::Ask,
                })>
                    <option value="ask" selected=c.chat_files==ChatFileScope::Ask>{tr(TextKey::AskBeforeChanges)}</option>
                    <option value="own" selected=c.chat_files==ChatFileScope::Own>{tr(TextKey::OwnAgentFiles)}</option>
                    <option value="all" selected=c.chat_files==ChatFileScope::All>{tr(TextKey::AllAgentFiles)}</option>
                </select>
            </label>
            <small>{tr(TextKey::ChatFileHint)}</small>
            <label>{tr(TextKey::AutomaticAgentWrites)}
                <select on:change=move|e|agent_writes.set(match event_target_value(&e).as_str(){
                    "own"=>AgentWriteScope::Own,"all"=>AgentWriteScope::All,_=>AgentWriteScope::Off,
                })>
                    <option value="off" selected=c.agent_writes==AgentWriteScope::Off>{tr(TextKey::Off)}</option>
                    <option value="own" selected=c.agent_writes==AgentWriteScope::Own>{tr(TextKey::OwnAgentFiles)}</option>
                    <option value="all" selected=c.agent_writes==AgentWriteScope::All>{tr(TextKey::AllAgentFiles)}</option>
                </select>
            </label>
            <small>{tr(TextKey::AutomaticAgentHint)}</small>
            <label>{tr(TextKey::FileRoots)}<textarea rows=2 placeholder="~/Documents/Xihe" prop:value=folders.get_untracked() on:input=move|e|folders.set(event_target_value(&e))></textarea></label>
            <small>{tr(TextKey::FileRootsHint)}</small>
            {servers.editor(ui)}
            <label>{tr(TextKey::DeviceAliases)}<textarea rows=2 placeholder="office-mac" prop:value=nodes.get_untracked() on:input=move|e|nodes.set(event_target_value(&e))></textarea></label>
            <small>{tr(TextKey::DeviceAuthorizationHint)}</small>
            <label>{tr(TextKey::SearchUrl)}<input placeholder="https://example.org/search?format=json" prop:value=search.get_untracked() on:input=move|e|search.set(event_target_value(&e))/></label>
            <label>{tr(TextKey::AllowedPages)}<input placeholder="https://example.com/" prop:value=page.get_untracked() on:input=move|e|page.set(event_target_value(&e))/></label>
            <Show when=move||!page.get().is_empty()>
                <small>"read · snapshot · screenshot · fill · click · click_if_visible · wait"</small>
                <label>{tr(TextKey::BrowserSteps)}<textarea rows=3 placeholder=r#"[{"op":"read","selector":"body"}]"# prop:value=steps.get_untracked() on:input=move|e|steps.set(event_target_value(&e))></textarea></label>
                <small>{tr(TextKey::BrowserStepsHint)}</small>
            </Show>
            <label class="inline"><input type="checkbox" prop:checked=desktop.get_untracked() on:change=move|e|desktop.set(event_target_checked(&e))/>{tr(TextKey::AllowDesktop)}</label>
            <small>{tr(TextKey::DesktopActionsHint)}</small>
            <button class="primary save" disabled=move||ui.pending.get()>{tr(TextKey::SaveToolPermissions)}</button>
        </form>
    }
}

pub(super) fn channel(ui: Ui) -> impl IntoView {
    let service = RwSignal::new("telegram".to_string());
    let secret = RwSignal::new(String::new());
    let chat = RwSignal::new(String::new());
    let service_label = move || match service.get().as_str() {
        "weixin" => tr(TextKey::IlinkBotToken),
        "feishu_app" => "App ID:App Secret",
        "telegram" => tr(TextKey::BotToken),
        _ => tr(TextKey::BotWebhook),
    };
    let tg = move || service.get() == "telegram";
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            let a=ui.current();ui.apply(Request::Channel{agent:a.id,model:a.model,service:service.get_untracked(),secret:secret.get_untracked(),chat:chat.get_untracked()})
        }>
            <label>{tr(TextKey::Service)}<select on:change=move|e|{service.set(event_target_value(&e));secret.set(String::new());chat.set(String::new())}>
                <option value="telegram">"Telegram"</option><option value="weixin">{tr(TextKey::WechatIlink)}</option><option value="feishu_app">{tr(TextKey::FeishuApp)}</option><option value="feishu">{tr(TextKey::FeishuGroupBot)}</option><option value="webhook">{tr(TextKey::Enterprise)}</option>
            </select></label>
            <Show when=move||service.get()=="weixin">{wechat_pairing(secret,chat)}</Show>
            <label>{service_label}<input type="password" required autocomplete="off" prop:value=move||secret.get() on:input=move|e|secret.set(event_target_value(&e))/></label>
            <Show when=move||matches!(service.get().as_str(),"weixin"|"feishu_app")>
                <label>{move||if service.get()=="weixin"{tr(TextKey::WechatUser)}else{tr(TextKey::FeishuChatAndSender)}}
                <input required prop:value=move||chat.get() on:input=move|e|chat.set(event_target_value(&e))/></label>
                <small>{tr(TextKey::ChannelBotHint)}</small>
            </Show>
            <Show when=move||service.get()=="webhook"><small>{tr(TextKey::EnterpriseHint)}</small></Show>
            <Show when=tg>
                <label>{tr(TextKey::PrivateChatUserId)}<input required inputmode="numeric" on:input=move|e|chat.set(event_target_value(&e))/></label>
                <small>{tr(TextKey::PrivateChatHint)}</small>
            </Show>
            <small>{tr(TextKey::TaskDeliveryHint)}</small>
            <label class="inline"><input required type="checkbox"/>{tr(TextKey::AuthorizeConnection)}</label>
            <button class="primary save" disabled=move||ui.pending.get()>{tr(TextKey::ConfirmConnection)}</button>
        </form>
    }
}

pub(super) fn intelligence(ui: Ui) -> impl IntoView {
    let current = ui.board();
    let embedding = RwSignal::new(current.embedding);
    let history = RwSignal::new(current.history_search);
    let lora = RwSignal::new(current.tool_lora);
    view! {
        <form on:submit=move|e|{e.prevent_default();ui.desk(DeskAction::Intelligence{embedding:embedding.get_untracked(),history:history.get_untracked(),tool_lora:lora.get_untracked()})}>
            <label>{tr(TextKey::LocalEmbeddingService)}<input placeholder="8000/bge-m3" prop:value=embedding.get_untracked() on:input=move|e|embedding.set(event_target_value(&e))/></label>
            <small>{tr(TextKey::EmbeddingServiceHint)}</small>
            <label class="inline"><input type="checkbox" prop:checked=history.get_untracked() on:change=move|e|history.set(event_target_checked(&e))/>{tr(TextKey::SearchOtherChats)}</label>
            <small>{tr(TextKey::HistoryRetrievalHint)}</small>
            <label class="inline"><input type="checkbox" prop:checked=lora.get_untracked() on:change=move|e|lora.set(event_target_checked(&e))/>{tr(TextKey::EnableToolSuggestions)}</label>
            <small>{tr(TextKey::ToolSuggestionsHint)}</small>
            <button class="primary save">{tr(TextKey::SaveRetrievalSettings)}</button>
        </form>
    }
}

pub(super) fn evaluate(ui: Ui) -> impl IntoView {
    let data = RwSignal::new(String::new());
    let results = RwSignal::new(Vec::<Evaluation>::new());
    let submit = move |e: web_sys::SubmitEvent| {
        e.prevent_default();
        let a = ui.current();
        let Ok(items) = data
            .get_untracked()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<Vec<Case>, _>>()
        else {
            ui.error.set(tr(TextKey::CheckEvaluationFields).into());
            return;
        };
        ui.error.set(String::new());
        ui.pending.set(true);
        spawn_local(async move {
            let response = call::<Vec<Evaluation>>(Request::Evaluate {
                agent: a.id,
                model: a.model,
                items,
            })
            .await;
            ui.pending.set(false);
            match response {
                Ok(scores) => {
                    let _ = results.try_set(scores);
                }
                Err(e) => ui.error.set(e),
            }
        });
    };
    view! {
        <form on:submit=submit>
          <label>{tr(TextKey::EvaluationQuestions)}<textarea rows=4 required disabled=move||ui.pending.get()
            placeholder=tr(TextKey::EvaluationExample)
            on:input=move|e|{data.set(event_target_value(&e));results.set(vec![])}></textarea></label>
          <small>{tr(TextKey::EvaluationHint)}</small>
          <button disabled=move||ui.pending.get() class="primary save">{move||if ui.pending.get(){tr(TextKey::Evaluating)}else{tr(TextKey::StartEvaluation)}}</button>
          {move||{
              let items=results.get();
              let total=items.len();
              let before=items.iter().filter(|v|v.baseline).count();
              let after=items.iter().filter(|v|v.guided).count();
              let lost=items.iter().filter(|v|v.baseline&&!v.guided).count();
              let cost=|i:usize,passed:usize|{
                  let tokens=items.iter().map(|v|v.tokens[i]).sum::<u64>();
                  let ms=items.iter().map(|v|v.millis[i]).sum::<u64>();
                  let per=tokens.checked_div(passed as u64).map(|x|x.to_string()).unwrap_or_else(||"—".into());
                  format!("{tokens} tokens · {ms} ms · {per} tokens/✓")
              };
              let spend=format!("{} → {}",cost(0,before),cost(1,after));
              (total>0).then(||view!{
                  <small>{spend}</small>
                  <strong>{tr(FormatKey::EvaluationScore { before, total, after, lost })}</strong>
                  {items.into_iter().map(|r|view!{<details class="consult"><summary>{if r.baseline&&!r.guided{"↓ "}else{""}}{r.question}</summary><p>{tr(FormatKey::EvaluationAnswers { before: &r.before, after: &r.after, references: &r.recalled.join(tr(TextKey::ListSeparator)) })}</p></details>}).collect_view()}
              })
          }}
        </form>
    }
}

fn wechat_pairing(secret: RwSignal<String>, chat: RwSignal<String>) -> impl IntoView {
    let code = RwSignal::new(String::new());
    let image = RwSignal::new(None::<String>);
    let pin = RwSignal::new(String::new());
    let needs_pin = RwSignal::new(false);
    let status = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |fresh: bool| {
        if busy.get_untracked() {
            return;
        }
        let ticket = if fresh {
            String::new()
        } else {
            code.get_untracked()
        };
        let digits = if fresh {
            String::new()
        } else {
            pin.get_untracked()
        };
        pin.set(String::new());
        if fresh {
            image.set(None);
            code.set(String::new());
            needs_pin.set(false);
            secret.set(String::new());
            chat.set(String::new());
        }
        busy.set(true);
        status.set(String::new());
        spawn_local(async move {
            let result = call::<serde_json::Value>(Request::WechatBind {
                code: ticket,
                pin: digits,
            })
            .await;
            if busy.try_set(false).is_some() {
                return;
            }
            match result {
                Err(e) => status.set(e),
                Ok(v) if v["code"].is_string() => {
                    code.set(v["code"].as_str().unwrap().into());
                    image.set(devices::render_qr(
                        v["content"].as_str().unwrap_or_default(),
                    ));
                }
                Ok(v) if v["user"].is_string() => {
                    chat.set(v["user"].as_str().unwrap().into());
                    secret.set(v["token"].as_str().unwrap().into());
                    image.set(None);
                    code.set(String::new());
                    needs_pin.set(false);
                    status.set(tr(TextKey::WechatReady).into());
                }
                Ok(v) => {
                    needs_pin.set(v["pin"] == true);
                    status.set(
                        tr(if v["pin"] == true {
                            TextKey::WechatPin
                        } else {
                            TextKey::WechatWait
                        })
                        .into(),
                    );
                }
            }
        });
    };
    view! {<div class="desk-entry">
        <button type="button" disabled=move||busy.get() on:click=move|_|submit(true)>{tr(TextKey::WechatQr)}</button>
        {move||image.get().map(|url|view!{<img width="200" src=url alt=tr(TextKey::WechatQr)/>})}
        <Show when=move||needs_pin.get()><input type="password" inputmode="numeric" autocomplete="off" prop:value=move||pin.get() on:input=move|e|pin.set(event_target_value(&e))/></Show>
        <Show when=move||!code.get().is_empty()><button type="button" disabled=move||busy.get() on:click=move|_|submit(false)>{tr(TextKey::WechatCheck)}</button></Show>
        <small>{move||status.get()}</small>
    </div>}
}
