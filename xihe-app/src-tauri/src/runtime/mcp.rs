use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use uuid::Uuid;
use xihe_ecs_agent::agent_llm::ToolCall;

/// A decision is single-use and scoped to a running room. Keep the arguments
/// out of the persisted turn, even if the task is cancelled during approval.
#[derive(Clone, Default)]
pub(super) struct Gate(Arc<Mutex<Option<Pending>>>);
struct Pending {
    id: String,
    reply: oneshot::Sender<bool>,
}

impl Session {
    pub(crate) fn decide(&self, id: &str, allow: bool) -> Result<()> {
        let mut pending = self.gate.0.lock().unwrap();
        if pending.as_ref().is_none_or(|p| p.id != id) {
            return Err("审批已失效".into());
        }
        pending
            .take()
            .unwrap()
            .reply
            .send(allow)
            .map_err(|_| "请求已结束".into())
    }
}

impl Job {
    async fn approve(&self, label: &str, call: &ToolCall) -> std::result::Result<(), ToolState> {
        self.await_approval(label, call, std::time::Duration::from_secs(90))
            .await
    }

    async fn await_approval(
        &self,
        label: &str,
        call: &ToolCall,
        timeout: std::time::Duration,
    ) -> std::result::Result<(), ToolState> {
        let arguments = call.arguments.to_string();
        if arguments.len() > 32000 {
            return Err(ToolState::Refused);
        }
        self.confirm(label, &call.name, arguments, timeout).await
    }

    async fn confirm(
        &self,
        label: &str,
        tool: &str,
        arguments: String,
        timeout: std::time::Duration,
    ) -> std::result::Result<(), ToolState> {
        if !self.interactive {
            return Err(ToolState::Unavailable);
        }
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        *self.gate.0.lock().unwrap() = Some(Pending {
            id: id.clone(),
            reply: tx,
        });
        self.progress.lock().unwrap().approval = Some(ToolApproval {
            id,
            name: label.into(),
            arguments,
        });
        let decision = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(ToolState::Refused),
            Ok(Err(_)) => Err(ToolState::Cancelled),
            Err(_) => Err(ToolState::Expired),
        };
        self.gate.0.lock().unwrap().take();
        let mut turn = self.progress.lock().unwrap();
        turn.approval = None;
        turn.trace.push(RunEvent::Approval {
            name: tool.into(),
            allowed: decision.is_ok(),
        });
        decision
    }

    async fn authorize(
        &self,
        tools: &Toolbox,
        call: &ToolCall,
    ) -> std::result::Result<(), ToolState> {
        if !tools.descriptors.iter().any(|t| t.name == call.name)
            || call.raw_arguments.as_ref().is_some_and(|raw| {
                serde_json::from_str::<Value>(raw).ok().as_ref() != Some(&call.arguments)
            })
        {
            return Err(ToolState::Refused);
        }
        if let Some(script) = tools.script(&call.name) {
            if call.arguments != json!({}) {
                return Err(ToolState::Refused);
            }
            let label = format!(
                "技能脚本 {}",
                tools
                    .script_file(&call.name)
                    .ok_or(ToolState::Unavailable)?
            );
            let preview = ToolCall::new(&call.id, &call.name, json!({"脚本":script}));
            let decision = self.approve(&label, &preview).await;
            self.progress.lock().unwrap().skill_log.push(format!(
                "{label} · {}",
                if decision.is_ok() {
                    "已批准一次"
                } else {
                    "未批准"
                }
            ));
            return decision;
        }
        let Some(route) = tools.route(&call.name) else {
            return Ok(());
        };
        if !route.automatic
            && let Err(reason) = self.approve(&route.label, call).await
        {
            self.progress
                .lock()
                .unwrap()
                .mcp_log
                .push(format!("{} · 未批准", route.label));
            return Err(reason);
        }
        match route
            .client
            .check_idle(std::time::Duration::from_secs(30))
            .await
        {
            Ok(true) => self
                .progress
                .lock()
                .unwrap()
                .mcp_log
                .push(format!("{} · 已重连并核对定义", route.label)),
            Ok(false) => {}
            Err(_) => {
                self.progress.lock().unwrap().mcp_log.push(format!(
                    "{} · 连接已失效，请核对上次调用并重新连接",
                    route.label
                ));
                return Err(ToolState::Disconnected);
            }
        }
        Ok(())
    }

    async fn dispatch_tool(&self, tools: &Toolbox, call: &ToolCall) -> Result<Value> {
        let Some(route) = tools.route(&call.name) else {
            if call.name == "read_page" {
                let mut data = tools.execute(call).await?;
                self.progress.lock().unwrap().collect_media(&mut data);
                return Ok(data);
            }
            return if tools.script(&call.name).is_some() {
                tools.execute_approved(call).await
            } else {
                tools.execute(call).await
            };
        };
        let mut status = route.client.progress();
        let task = tools.execute_approved(call);
        tokio::pin!(task);
        let mut result = loop {
            tokio::select! {
                outcome=&mut task=>break outcome,
                Ok(())=status.changed()=>{
                    let p=status.borrow_and_update();
                    let total=p.total.map(|t|format!(" / {t}")).unwrap_or_default();
                    self.progress.lock().unwrap().progress=format!("{} · {}{total} {}",route.label,p.progress,p.message);
                }
            }
        };
        let mut turn = self.progress.lock().unwrap();
        turn.progress.clear();
        match &mut result {
            Err(e) => turn.mcp_log.push(format!("{} · {e}", route.label)),
            Ok(payload) => turn.collect_media(payload),
        }
        result
    }
}

/// Only the host can mark a call as blocked. Tool payloads never grant
/// authority or turn an actual execution into a refusal.
pub(super) struct Invocation {
    pub state: ToolState,
    pub output: Value,
}

impl Invocation {
    fn blocked(state: ToolState) -> Self {
        let reason = match state {
            ToolState::Expired => "审批超时，未执行，请勿重试",
            ToolState::Cancelled => "审批已取消，未执行，请勿重试",
            ToolState::Disconnected => "MCP 连接已失效，未发送本次调用，请勿重试",
            ToolState::Unavailable => "当前无法审批，未执行，请勿重试",
            _ => "本轮未授权或用户未批准该操作，请勿重试",
        };
        Self {
            state,
            output: json!({"error":reason}),
        }
    }

    pub(super) fn executed(result: Result<Value>) -> Self {
        let mut output = result.unwrap_or_else(|e| json!({"error":e}));
        if output.to_string().len() > 96000 {
            output = json!({"error":"工具输出超过 96 KB"});
        }
        let state = if output.get("error").is_some() || output["isError"] == true {
            ToolState::Failed
        } else {
            ToolState::Completed
        };
        Self { state, output }
    }

    pub fn failed(&self) -> bool {
        self.state != ToolState::Completed
    }
}

impl Job {
    pub(super) async fn invoke_one(
        &mut self,
        tools: &Toolbox,
        call: &ToolCall,
        steps: &mut Steps,
    ) -> Result<Invocation> {
        self.invoked
            .store(true, std::sync::atomic::Ordering::Relaxed);
        steps.budget.record_call()?;
        let index = {
            let mut turn = self.progress.lock().unwrap();
            turn.tools.push(call.name.clone());
            turn.trace.push(RunEvent::Tool {
                name: call.name.clone(),
                state: ToolState::Waiting,
                issue: None,
            });
            turn.trace.len() - 1
        };
        let update = |next| {
            let mut turn = self.progress.lock().unwrap();
            if let RunEvent::Tool { state, .. } = &mut turn.trace[index] {
                *state = next;
            }
        };
        let files = self
            .file_tools
            .as_ref()
            .zip(tools.local_tools.get(&call.name));
        let needs_approval = files.is_some_and(|(access, name)| access.needs_approval(name, call));
        let authorization = match self.authorize(tools, call).await {
            Ok(()) if needs_approval => {
                let label = format!("文件操作 · {}", call.name);
                self.approve(&label, call).await
            }
            other => other,
        };
        let mut issue = None;
        let result = match (authorization, files) {
            (Err(state), _) => Invocation::blocked(state),
            (Ok(()), Some((access, name))) => {
                update(ToolState::Running);
                Invocation::executed(access.execute(name, call, needs_approval).map_err(|error| {
                    issue = error.issue;
                    error.message
                }))
            }
            (Ok(()), None) => {
                update(ToolState::Running);
                Invocation::executed(self.dispatch_tool(tools, call).await)
            }
        };
        {
            let mut turn = self.progress.lock().unwrap();
            turn.trace.remove(index);
            turn.trace.push(RunEvent::Tool {
                name: call.name.clone(),
                state: result.state,
                issue,
            });
        }
        steps.tool_error |= result.failed();
        if let Some(task) = &mut self.learning {
            match result.state {
                ToolState::Completed | ToolState::Failed => {
                    task.record_tool(&call.name, !result.failed())
                }
                ToolState::Disconnected => {}
                _ => task.record_denial(),
            }
        }
        Ok(result)
    }
}

impl Turn {
    // Rich blocks are rendered locally. Never load a URI supplied by a service
    // or put its base64 bytes into the provider's text context.
    fn collect_media(&mut self, value: &mut Value) {
        match value {
            Value::Object(obj) => {
                if let Some(mime) = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    let key = if obj.contains_key("blob") {
                        "blob"
                    } else {
                        "data"
                    };
                    if obj.get(key).is_some_and(Value::is_string) {
                        let data = obj.get_mut(key).unwrap().take();
                        let data = data.as_str().unwrap();
                        let supported = matches!(
                            mime.as_str(),
                            "image/png"
                                | "image/jpeg"
                                | "image/webp"
                                | "image/gif"
                                | "audio/wav"
                                | "audio/mpeg"
                                | "audio/ogg"
                                | "audio/mp4"
                                | "audio/webm"
                        );
                        let show = supported
                            && self.media.len() < 8
                            && self.media.iter().map(|m| m.data.len()).sum::<usize>() + data.len()
                                <= 512000
                            && STANDARD.decode(data).is_ok();
                        if show {
                            self.media.push(Media {
                                mime,
                                data: data.to_string(),
                            });
                        }
                        obj.insert(
                            key.into(),
                            json!(if show {
                                "已在本机展示"
                            } else {
                                "已省略二进制内容"
                            }),
                        );
                    }
                }
                for v in obj.values_mut() {
                    self.collect_media(v);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.collect_media(item);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_payload_cannot_forge_an_approval_outcome() {
        let failed = Invocation::executed(Ok(json!({"error":"未批准", "state":"refused"})));
        assert_eq!(failed.state, ToolState::Failed);
        let completed = Invocation::executed(Ok(json!({"denied":true})));
        assert_eq!(completed.state, ToolState::Completed);
        assert_eq!(
            Invocation::executed(Ok(json!({"isError":true}))).state,
            ToolState::Failed
        );
    }

    #[tokio::test]
    async fn unavailable_and_expired_approvals_never_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let (session, mut job) = Session::create(
            Agent::default(),
            Model::default(),
            None,
            vec![],
            History::default(),
            String::new(),
            Market::new(root.path().to_owned()),
        );
        let call = ToolCall::new("id", "test", json!({}));
        job.interactive = false;
        assert_eq!(
            job.approve("test", &call).await,
            Err(ToolState::Unavailable)
        );
        assert!(session.progress.lock().unwrap().approval.is_none());
        job.interactive = true;
        let decision = job
            .await_approval("test", &call, std::time::Duration::ZERO)
            .await;
        assert_eq!(decision, Err(ToolState::Expired));
        assert!(session.gate.0.lock().unwrap().is_none());
        assert!(session.progress.lock().unwrap().approval.is_none());
    }

    #[test]
    fn media_is_local_and_resource_links_are_inert() {
        let mut turn = Turn::default();
        let mut data = json!({"content":[
            {"type":"text","text":"hello"},
            {"type":"image","mimeType":"image/png","data":"AQ=="},
            {"type":"audio","mimeType":"audio/wav","data":"Ag=="},
            {"type":"resource","resource":{"uri":"example://data","mimeType":"application/octet-stream","blob":"Aw=="}},
            {"type":"resource_link","uri":"https://example.invalid/doc"}
        ]});
        turn.collect_media(&mut data);
        assert_eq!(turn.media.len(), 2);
        assert_eq!(turn.media[0].data, "AQ==");
        assert!(!data.to_string().contains("=="));
        assert_eq!(data["content"][0]["text"], "hello");
        assert_eq!(data["content"][4]["uri"], "https://example.invalid/doc");
    }

    #[tokio::test]
    async fn decisions_are_bound_to_one_pending_call() {
        let (tx, rx) = oneshot::channel();
        let session = Session {
            branches: Default::default(),
            gate: Gate::default(),
            progress: Default::default(),
            cancel: None,
        };
        *session.gate.0.lock().unwrap() = Some(Pending {
            id: "first".into(),
            reply: tx,
        });
        assert!(session.decide("old", true).is_err());
        session.decide("first", false).unwrap();
        assert!(!rx.await.unwrap());
        assert!(session.decide("first", true).is_err());
    }
}
