use super::*;
use crate::runtime::{Advisor, Job};
use std::time::Duration;
use xihe_ecs_agent::agent_llm::ToolCall;

pub(super) enum Work {
    Ask(Box<Advisor>),
    Managed(Box<(Session, Job)>),
    Tool(Box<Toolbox>, ToolCall),
}

trait Execute {
    async fn execute(self, content: &Content) -> Result<String>;
}

impl Execute for Work {
    async fn execute(self, content: &Content) -> Result<String> {
        match self {
            Self::Ask(a) if content.image.is_empty() => {
                a.ask(&a.system, content.text.clone()).await
            }
            Self::Ask(a) => a.vision(content).await,
            Self::Managed(mut run) => {
                let turn = run.1.run().await;
                if turn.error.is_empty() {
                    Ok(turn.answer)
                } else {
                    Err(turn.error)
                }
            }
            Self::Tool(tools, call) => tools.execute_approved(&call).await.map(|mut v| {
                if call.name == "read_page"
                    && let Some(obj) = v.as_object_mut()
                {
                    obj.remove("screenshot");
                }
                v.to_string()
            }),
        }
    }
}

impl Advisor {
    pub(crate) async fn vision(&self, content: &Content) -> Result<String> {
        let m = &self.model;
        let local = m.validate()?;
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(90));
        if local {
            builder = builder.no_proxy();
        }
        let client = builder.build().map_err(|_| "无法创建图像请求")?;
        let mut request = client.post(format!("{}/chat/completions", m.base.trim_end_matches('/')));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut response = request
            .json(&json!({"model":m.name,"max_tokens":m.reserve(),"messages":[
            {"role":"system","content":self.system},
            {"role":"user","content":[{"type":"text","text":content.text},
                {"type":"image_url","image_url":{"url":content.image}}]}]}))
            .send()
            .await
            .map_err(|_| "图像请求失败")?;
        if !response.status().is_success() {
            return Err("模型未接受图片，请核对视觉能力".into());
        }
        let mut raw = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "图像响应中断")? {
            if raw.len() + chunk.len() > 1024 * 1024 {
                return Err("图像响应过大".into());
            }
            raw.extend_from_slice(&chunk)
        }
        let data: Value = serde_json::from_slice(&raw).map_err(|_| "无效图像响应")?;
        let choice = &data["choices"][0];
        if choice["finish_reason"] != "stop" || !choice["message"]["tool_calls"].is_null() {
            return Err("图像响应未完成".into());
        }
        choice["message"]["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| "图像响应为空".into())
    }
}

impl Workspace {
    pub(super) fn check_model(&self, agent: &str, model: &str) -> Result<Advisor> {
        let state = self.lock()?;
        let mut a = state.advisor(agent, model)?;
        let name = a.model.name.to_lowercase();
        if name.starts_with("openclaw:")
            || name.starts_with("openclaw/")
            || a.model.base.contains(":18789")
        {
            return Err("设备任务请使用直接模型连接".into());
        }
        a.system = self.role(&a.agent)?;
        Ok(a)
    }
    pub(super) fn prepare(
        self: &Arc<Self>,
        content: &Content,
        agent: &str,
        model: &str,
    ) -> Result<Work> {
        match content.kind {
            Kind::Review | Kind::Ask => {
                let a = self.check_model(agent, model)?;
                if !content.image.is_empty() && a.model.anthropic {
                    return Err("图片需使用支持视觉的 OpenAI 兼容模型".into());
                }
                // The recipient approves the text request first. Never add local
                // plugins, conversation history or tools to released review requests.
                if content.kind == Kind::Ask
                    && content.image.is_empty()
                    && let Some(manager) =
                        FileTools::bind(self, &self.lock()?.saved.data, &a.agent, false)
                {
                    let (session, mut job) = Session::create(
                        a.agent,
                        a.model,
                        a.key,
                        vec![],
                        History::default(),
                        content.text.clone(),
                        self.market.clone(),
                    );
                    job.system = a.system;
                    job.interactive = false;
                    job.file_tools = Some(manager);
                    return Ok(Work::Managed(Box::new((session, job))));
                }
                Ok(Work::Ask(Box::new(a)))
            }
            Kind::Web | Kind::Draft => {
                let s = self.lock()?;
                let a = s.bound(agent, model)?;
                if a.scene != Scene::Standard {
                    return Err("当前场景不允许使用工具".into());
                }
                let c = &s
                    .saved
                    .data
                    .desk(agent, model)
                    .ok_or("请先配置本机工具")?
                    .connections;
                let (settings, call) = if content.kind == Kind::Web {
                    if c.page.is_empty() || content.text.len() > 2048 {
                        return Err("请先配置允许访问的网页，输入限 2 KiB".into());
                    }
                    (
                        Connections {
                            page: c.page.clone(),
                            steps: c.steps.clone(),
                            ..Default::default()
                        },
                        ToolCall::new("device", "read_page", json!({"value":content.text})),
                    )
                } else {
                    if !cfg!(target_os = "macos") || !c.desktop {
                        return Err("请先授权 macOS 桌面".into());
                    }
                    (
                        Connections {
                            desktop: true,
                            ..Default::default()
                        },
                        ToolCall::new("device", "desktop_draft", json!({"text":content.text})),
                    )
                };
                let mut tools = Toolbox::default();
                tools.connect_other(&self.market, &settings, true)?;
                Ok(Work::Tool(Box::new(tools), call))
            }
            _ => Err("分享内容不能直接执行".into()),
        }
    }

    // A peer can release only a pre-existing local text request. Local tools must
    // start with the exact invocation constructed during interactive approval.
    pub(super) fn run_approved(self: &Arc<Self>, hub: &mut Hub) -> Result<()> {
        if hub.running.len() >= 4 {
            return Ok(());
        }
        let Some(mut item) = hub.node.db()?.ready()? else {
            return Ok(());
        };
        if item.incoming || item.content.kind != Kind::Review {
            item.phase = Phase::Interrupted;
            item.pending = true;
            return hub.node.db()?.save(&item);
        }
        match self.prepare(&item.content, &item.agent, &item.model) {
            Ok(work) => self.launch_work(hub, item, work),
            Err(e) => {
                item.phase = Phase::Failed;
                item.pending = true;
                hub.node.issue = e;
                hub.node.db()?.save(&item)
            }
        }
    }

    pub(super) fn launch_work(
        self: &Arc<Self>,
        hub: &mut Hub,
        mut item: Item,
        work: Work,
    ) -> Result<()> {
        if hub.running.len() >= 4 {
            return Err("已有 4 个设备任务运行，请稍后批准".into());
        }
        item.phase = Phase::Running;
        item.pending = true;
        hub.node.db()?.save(&item)?;
        let host = Arc::downgrade(self);
        let id = item.id.clone();
        let handle = tokio::spawn(async move {
            let result =
                tokio::time::timeout(Duration::from_secs(120), work.execute(&item.content))
                    .await
                    .unwrap_or_else(|_| Err("设备任务超时".into()));
            let Some(ws) = host.upgrade() else { return };
            let Ok(mut hub) = ws.devices.lock() else {
                return;
            };
            if hub.running.remove(&item.id).is_none() {
                return;
            }
            match result {
                Ok(answer) if answer.len() <= ledger::MAX_TEXT => {
                    item.phase = Phase::Completed;
                    item.answer = answer;
                }
                other => {
                    item.phase = Phase::Failed;
                    // Never return local diagnostics, credential names or file paths to a peer.
                    hub.node.issue = other
                        .err()
                        .unwrap_or_else(|| "设备任务结果超过 64 KiB".into());
                }
            }
            if let Err(e) = hub
                .node
                .db()
                .and_then(|db| db.save(&item))
                .and_then(|_| hub.node.changed())
            {
                hub.node.issue = e
            }
        });
        hub.running.insert(id, handle);
        Ok(())
    }
}

#[tokio::test]
async fn approved_device_text_uses_the_recipient_scope_but_reviews_remain_read_only() {
    let (dir, server) = validation::fixture(vec!["done"]).await;
    let host = Arc::new(Workspace::open(dir.path().into()).unwrap());
    let mut content = Content {
        kind: Kind::Ask,
        text: "hello".into(),
        ..Default::default()
    };
    assert!(matches!(
        host.prepare(&content, "main", "m").unwrap(),
        Work::Managed(_)
    ));
    host.lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .agent_writes = AgentWriteScope::Own;
    let work = host.prepare(&content, "main", "m").unwrap();
    assert_eq!(work.execute(&content).await.unwrap(), "done");
    let requests = server.await.unwrap();
    let tools = requests[0]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 8);
    assert!(tools.iter().any(|t| t["function"]["name"] == "write"));
    host.lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .agent_writes = AgentWriteScope::Off;
    assert!(matches!(
        host.prepare(&content, "main", "m").unwrap(),
        Work::Ask(_)
    ));
    host.lock()
        .unwrap()
        .saved
        .data
        .desk_mut("main", "m")
        .connections
        .agent_writes = AgentWriteScope::All;
    content.kind = Kind::Review;
    assert!(matches!(
        host.prepare(&content, "main", "m").unwrap(),
        Work::Ask(_)
    ));
}
