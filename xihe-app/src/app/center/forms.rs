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
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            ui.desk(DeskAction::Write{id:e.id.clone(),title:title.get_untracked(),body:body.get_untracked(),skill,pinned:pin.get_untracked()})
        }>
        <label>{if skill{"技能名"}else{"记忆标题"}}<input required maxlength="48" prop:value=title.get_untracked()
            placeholder=if skill{"例如 评审报告"}else{"例如 项目约定"} on:input=move|ev|title.set(event_target_value(&ev))/></label>
        <label>{if skill{"适用场景与步骤"}else{"记忆内容"}}<textarea required rows=6 prop:value=body.get_untracked() on:input=move|ev|body.set(event_target_value(&ev))></textarea></label>
        {if skill{view!{<small>"可通过 /技能名 调用，或由智能体按相关性引用。技能只能提供文字指引。"</small>}.into_any()}
            else{view!{<label class="inline"><input type="checkbox" prop:checked=e.pinned on:change=move|ev|pin.set(event_target_checked(&ev))/>"优先引用这条记忆"</label>}.into_any()}}
        <small>"保存后立即生效。引用的内容会发给当前模型，请勿填写凭据。"</small>
        <button class="primary save" disabled=move||ui.pending.get()>"保存并启用"</button>
        </form>
    }
}

pub(super) fn plan(ui: Ui) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let peers = RwSignal::new(Vec::<String>::new());
    let execute = RwSignal::new(false);
    let timed = RwSignal::new(false);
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
                        format!("{} · {}", a.name, m.name),
                    )
                })
            })
            .collect::<Vec<_>>()
    });
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            let plan=Plan{execute_peers:execute.get_untracked()&&!timed.get_untracked(),text:text.get_untracked(),peers:peers.get_untracked(),deliver:deliver.get_untracked()};
            if timed.get_untracked(){ui.desk(DeskAction::Schedule{plan,delay:delay.get_untracked(),minutes:minutes.get_untracked()})}
            else{ui.run_plan(plan)}
        }>
            <label>"任务内容"<textarea rows=4 required placeholder="描述目标和交付要求" on:input=move|e|text.set(event_target_value(&e))></textarea></label>
            {(!profiles.is_empty()).then(||view!{
                <div class="desk-choices"><b>"协作者（可选）"</b>
                {profiles.into_iter().map(|(key,label)|view!{<label class="inline"><input type="checkbox" on:change=move|ev|peers.update(|ids|{
                    if event_target_checked(&ev){ids.push(key.clone())}else{ids.retain(|v|*v!=key)}
                })/>{label}</label>}).collect_view()}
                <small>"任务会发给选中的模型，最多四位。协作者只读取本次问题和分工。"</small>
                <Show when=move||!timed.get()&&!peers.get().is_empty()>
                <label class="inline"><input type="checkbox" prop:checked=move||execute.get() on:change=move|e|execute.set(event_target_checked(&e))/>"允许协作者独立使用工具"</label>
                <small>"仅本次使用各自已批准的插件、MCP 与网页。工具结果会交给主助手，不共享聊天、设备或桌面权限。"</small>
                </Show></div>
            })}
            <label class="inline"><input type="checkbox" on:change=move|ev|timed.set(event_target_checked(&ev))/>"定时执行"</label>
            <Show when=move||timed.get()>
                <label>"首次延迟（分钟）"<input type="number" min="1" max="525600" required prop:value=delay.get_untracked().to_string() on:input=move|e|delay.set(event_target_value(&e).parse().unwrap_or_default())/></label>
                <label>"重复间隔（分钟，0 表示仅一次）"<input type="number" min="0" max="525600" required prop:value=minutes.get_untracked().to_string() on:input=move|e|minutes.set(event_target_value(&e).parse().unwrap_or_default())/></label>
                <small>"计划执行时将使用当前智能体的记忆和已授权工具，桌面操作除外。切换模型后暂停调度。"</small>
            </Show>
            {ui.connection().map(|c|view!{<label class="inline"><input type="checkbox" on:change=move|e|deliver.set(event_target_checked(&e))/>{format!("向已连接的 {} 发送任务结果",c.service)}</label>})}
            <button class="primary save" disabled=move||ui.pending.get()>{move||if timed.get(){"保存计划"}else{"立即执行"}}</button>
        </form>
    }
}

pub(super) fn connect(ui: Ui) -> impl IntoView {
    let c = ui.board().connections;
    let nodes = RwSignal::new(c.nodes.join("\n"));
    let entry = RwSignal::new(c.entry);
    let catalog = RwSignal::new(c.tools.clone());
    let picked = RwSignal::new(c.tools);
    let page = RwSignal::new(c.page);
    let steps = RwSignal::new(c.steps);
    let desktop = RwSignal::new(c.desktop);
    let probe = move |_| {
        ui.pending.set(true);
        ui.error.set(String::new());
        spawn_local(async move {
            match call::<Vec<RemoteTool>>(Request::ProbeMcp {
                entry: entry.get_untracked(),
            })
            .await
            {
                Ok(list) => {
                    picked.update(|v| v.retain(|t| list.contains(t)));
                    catalog.set(list);
                }
                Err(e) => ui.error.set(e),
            }
            ui.pending.set(false);
        });
    };
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            let connections=Connections{nodes:nodes.get_untracked().split_whitespace().map(String::from).collect(),entry:entry.get_untracked(),tools:picked.get_untracked(),page:page.get_untracked(),steps:steps.get_untracked(),desktop:desktop.get_untracked()};
            ui.desk(DeskAction::Connect{connections});
        }>
            <label>"MCP 服务入口"<input disabled=move||ui.pending.get() placeholder="/独立目录/server.mjs" prop:value=entry.get_untracked()
                on:input=move|e|{entry.set(event_target_value(&e));catalog.set(vec![]);picked.set(vec![])}/></label>
            <small>"发现工具会启动本机 Node.js 标准输入输出服务。只使用可信的独立目录，服务可读取该目录。清空路径可断开。"</small>
            <button type="button" class="probe" disabled=move||ui.pending.get()||entry.get().is_empty() on:click=probe>"发现工具"</button>
            {move||catalog.get().into_iter().map(|tool|{
                let key=tool.clone();
                let value=tool.clone();
                view!{<label class="inline"><input type="checkbox" prop:checked=move||picked.with(|p|p.contains(&key))
                    on:change=move|e|picked.update(|p|if event_target_checked(&e){p.push(value.clone())}else{p.retain(|t|t!=&value)})/>
                    {format!("{} · {}",tool.name,tool.description)}</label>}
            }).collect_view()}
            <label>"设备节点（每行一个 SSH 别名）"<textarea rows=2 placeholder="office-mac" prop:value=nodes.get_untracked() on:input=move|e|nodes.set(event_target_value(&e))></textarea></label>
            <small>"仅授权已核对主机密钥的设备。允许对话经 SSH 调用节点的状态、只读资料和问答。远端需安装 xihe-node。"</small>
            <label>"浏览器允许访问的页面"<input placeholder="https://example.com/" prop:value=page.get_untracked() on:input=move|e|page.set(event_target_value(&e))/></label>
            <Show when=move||!page.get().is_empty()>
                <label>"网页步骤（JSON 数组）"<textarea rows=3 placeholder=r#"[{"op":"read","selector":"body"}]"# prop:value=steps.get_untracked() on:input=move|e|steps.set(event_target_value(&e))></textarea></label>
                <small>"支持 read、wait、fill、click。留空读取正文。只允许指定网址的 GET 请求，禁用重定向和其他资源。需要 Chrome 与 ~/.local/share/xihe/browser 下的 Playwright。"</small>
            </Show>
            <label class="inline"><input type="checkbox" prop:checked=desktop.get_untracked() on:change=move|e|desktop.set(event_target_checked(&e))/>"允许桌面操作"</label>
            <small>"仅在手动任务和对话中允许打开计算器、日历、访达、文本编辑，或新建纯文本草稿。保存后模型可直接调用选中的工具。"</small>
            <button class="primary save" disabled=move||ui.pending.get()||(!entry.get().is_empty()&&picked.get().is_empty())>"保存工具权限"</button>
        </form>
    }
}

pub(super) fn channel(ui: Ui) -> impl IntoView {
    let service = RwSignal::new("telegram".to_string());
    let secret = RwSignal::new(String::new());
    let chat = RwSignal::new(String::new());
    let service_label = move || match service.get().as_str() {
        "weixin" => "iLink 机器人令牌",
        "feishu_app" => "App ID:App Secret",
        "telegram" => "机器人 Token",
        _ => "机器人 Webhook 地址",
    };
    let tg = move || service.get() == "telegram";
    view! {
        <form on:submit=move|ev|{
            ev.prevent_default();
            let a=ui.current();ui.apply(Request::Channel{agent:a.id,model:a.model,service:service.get_untracked(),secret:secret.get_untracked(),chat:chat.get_untracked()})
        }>
            <label>"服务"<select on:change=move|e|{service.set(event_target_value(&e));secret.set(String::new());chat.set(String::new())}>
                <option value="telegram">"Telegram"</option><option value="weixin">"微信 iLink"</option><option value="feishu_app">"飞书自建应用"</option><option value="feishu">"飞书群机器人"</option>
            </select></label>
            <label>{service_label}<input type="password" required autocomplete="off" prop:value=move||secret.get() on:input=move|e|secret.set(event_target_value(&e))/></label>
            <Show when=move||matches!(service.get().as_str(),"weixin"|"feishu_app")>
                <label>{move||if service.get()=="weixin"{"允许的微信用户（…@im.wechat）"}else{"飞书会话与发送者（oc_…:ou_…）"}}
                <input required prop:value=move||chat.get() on:input=move|e|chat.set(event_target_value(&e))/></label>
                <small>"使用专属机器人。只接收连接后指定用户的文本，自动回复到原会话，不接入本机工具、记忆和历史。飞书群内回复对群成员可见。微信推送前需先私聊。"</small>
            </Show>
            <Show when=tg>
                <label>"允许的私聊用户 ID"<input required inputmode="numeric" on:input=move|e|chat.set(event_target_value(&e))/></label>
                <small>"请使用专用机器人。连接后会轮询新消息，将指定用户的私聊发给当前模型并自动回复。每条消息独立处理，不使用本机记忆、工具或会话历史。"</small>
            </Show>
            <small>"只有明确勾选推送的任务才会发送结果。凭据不会写入工作空间。"</small>
            <label class="inline"><input required type="checkbox"/>"已核对接收方并授权此连接"</label>
            <button class="primary save" disabled=move||ui.pending.get()>"确认连接"</button>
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
            <label>"本机嵌入服务（端口/模型）"<input placeholder="8000/bge-m3" prop:value=embedding.get_untracked() on:input=move|e|embedding.set(event_target_value(&e))/></label>
            <small>"填写后将问题和候选内容发送至本机指定端口的 /v1/embeddings。留空或服务超时时使用关键词与字符匹配。"</small>
            <label class="inline"><input type="checkbox" prop:checked=history.get_untracked() on:change=move|e|history.set(event_target_checked(&e))/>"检索同一智能体和模型的其他会话"</label>
            <small>"最多从 64 条历史问答选取片段，与记忆合计引用 5 条。引用内容会发送给当前模型。"</small>
            <label class="inline"><input type="checkbox" prop:checked=lora.get_untracked() on:change=move|e|lora.set(event_target_checked(&e))/>"启用本地 LoRA 工具建议"</label>
            <small>"需要在模型进化中训练并通过评测。适配器只建议已授权的工具和参数，当前模型会收到建议并决定是否调用。"</small>
            <button class="primary save">"保存检索设置"</button>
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
            ui.error.set("请检查每行的 question、answer 字段".into());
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
          <label>"评测题（每行一个 JSON，最多 8 题）"<textarea rows=4 required disabled=move||ui.pending.get()
            placeholder=r#"{"question":"预发布环境的标记颜色？","answer":"蓝色"}"#
            on:input=move|e|{data.set(event_target_value(&e));results.set(vec![])}></textarea></label>
          <small>"每题向当前模型发两次请求，比较仅用角色指令和加入学习提示、相关记忆与技能后的答案。可能产生费用。标准答案只在本机作精确匹配，不执行本机工具、不记录学习。"</small>
          <button disabled=move||ui.pending.get() class="primary save">{move||if ui.pending.get(){"正在评测…"}else{"开始对照评测"}}</button>
          {move||{
              let items=results.get();
              let total=items.len();
              let before=items.iter().filter(|v|v.baseline).count();
              let after=items.iter().filter(|v|v.guided).count();
              let lost=items.iter().filter(|v|v.baseline&&!v.guided).count();
              (total>0).then(||view!{
                  <strong>{format!("基础 {before}/{total}　学习后 {after}/{total}　退步 {lost} 题")}</strong>
                  {items.into_iter().map(|r|view!{<details class="consult"><summary>{r.question}</summary><p>{format!("基础　{}\n学习后　{}\n引用　{}",r.before,r.after,r.recalled.join("、"))}</p></details>}).collect_view()}
              })
          }}
        </form>
    }
}
