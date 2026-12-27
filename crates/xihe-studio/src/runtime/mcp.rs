use super::approval::{Operation, Permit};
use super::*;
use crate::workspace::FileDecision;
use base64::{Engine, engine::general_purpose::STANDARD};
use xihe_ecs_agent::agent_llm::ToolCall;

impl Job {
    async fn authorize(
        &self,
        tools: &Toolbox,
        call: &ToolCall,
    ) -> std::result::Result<Permit, ToolState> {
        if !tools.descriptors.iter().any(|t| t.name == call.name)
            || call.raw_arguments.as_ref().is_some_and(|raw| {
                serde_json::from_str::<Value>(raw).ok().as_ref() != Some(&call.arguments)
            })
        {
            return Err(ToolState::Refused);
        }
        if self.mode == PermissionMode::Plan
            && !tools.local_tools.contains_key(&call.name)
            && !tools.agent_tools.contains_key(&call.name)
            && call.name != "read_skill_file"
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
            let decision = self.approve(Operation::Script, &label, &preview).await;
            self.progress.lock().unwrap().skill_log.push(format!(
                "{label} · {}",
                if decision.is_ok() {
                    "已批准"
                } else {
                    "未批准"
                }
            ));
            return decision;
        }
        let Some(route) = tools.route(&call.name) else {
            // File operations are checked against their own grants below.
            if self.manual.is_some()
                && !tools.local_tools.contains_key(&call.name)
                && !tools.agent_tools.contains_key(&call.name)
                && !tools.is_builtin_read(call)
            {
                return self.approve(Operation::Tool, &call.name, call).await;
            }
            return Ok(Permit::Once);
        };
        let ask = if self.manual.is_some() {
            !route.read_only
        } else {
            !route.automatic
        };
        let permit = if ask {
            self.approve(Operation::Tool, &route.label, call)
                .await
                .inspect_err(|_| {
                    self.progress
                        .lock()
                        .unwrap()
                        .mcp_log
                        .push(format!("{} · 未批准", route.label));
                })?
        } else {
            Permit::Once
        };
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
        Ok(permit)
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

impl ToolLog {
    fn begin(&self, name: &str) {
        let mut turn = self.turn.lock().unwrap();
        if let Some(index) = self.branch {
            turn.consulted[index].tools.push(name.to_owned());
        } else {
            turn.tools.push(name.to_owned());
        }
        turn.trace.push(RunEvent::Tool {
            branch: self.branch,
            name: name.to_owned(),
            state: ToolState::Waiting,
            reused_approval: false,
            issue: None,
        });
    }

    // Calls are serial within a branch. Other branches may move their
    // completed entries to the end of the log while this call is awaiting I/O.
    fn active(&self, turn: &Turn) -> usize {
        turn.trace
            .iter()
            .rposition(|event| {
                matches!(event,
                    RunEvent::Tool { branch, state: ToolState::Waiting | ToolState::Running, .. }
                        if *branch == self.branch
                )
            })
            .expect("a tool must begin before its state changes")
    }

    fn running(&self, reused: bool) {
        let mut turn = self.turn.lock().unwrap();
        let index = self.active(&turn);
        if let RunEvent::Tool {
            state,
            reused_approval,
            ..
        } = &mut turn.trace[index]
        {
            *state = ToolState::Running;
            *reused_approval = reused;
        }
    }

    fn finish(&self, result: ToolState, issue: Option<FileIssue>) {
        let mut turn = self.turn.lock().unwrap();
        let index = self.active(&turn);
        let mut event = turn.trace.remove(index);
        if let RunEvent::Tool {
            state,
            issue: reason,
            ..
        } = &mut event
        {
            *state = result;
            *reason = issue;
        }
        turn.trace.push(event);
    }
}

pub(super) trait ToolInterruption {
    fn interrupt_tools(&mut self, only: Option<usize>) -> bool;
}

impl ToolInterruption for Turn {
    // Stopping a single contributor must leave its siblings' requests alone.
    // Only a cancelled leader prompt counts against the leader's learning task.
    fn interrupt_tools(&mut self, only: Option<usize>) -> bool {
        let mut leader_denied = false;
        for event in &mut self.trace {
            if let RunEvent::Tool { state, branch, .. } = event
                && (only.is_none() || only == *branch)
            {
                match state {
                    ToolState::Waiting => {
                        *state = ToolState::Cancelled;
                        leader_denied |= branch.is_none();
                    }
                    ToolState::Running => *state = ToolState::Unknown,
                    _ => {}
                }
            }
        }
        leader_denied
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
        self.tool_log.begin(&call.name);
        let files = self
            .file_tools
            .as_ref()
            .zip(tools.local_tools.get(&call.name));
        let decision = files.map(|(access, name)| access.permission(name, call));
        let mut file_approval = None;
        let authorization = match (self.authorize(tools, call).await, files) {
            (Ok(_), _) if decision == Some(FileDecision::Deny) => Err(ToolState::Refused),
            (Ok(_), Some((access, name)))
                if decision == Some(FileDecision::Ask)
                    || (self.manual.is_some() && !FileTools::is_read(name)) =>
            {
                let label = format!("文件操作 · {}", call.name);
                match access.approval_scope(name, &call.arguments) {
                    Ok(scope) => {
                        let bound = file_approval.insert(scope);
                        self.approve(Operation::File(bound), &label, call).await
                    }
                    Err(_) => Err(ToolState::Unavailable),
                }
            }
            (other, _) => other,
        };
        let mut issue = None;
        let result = match (authorization, files) {
            (Err(state), _) => Invocation::blocked(state),
            (Ok(permit), Some((access, name))) => {
                self.tool_log.running(authorization == Ok(Permit::Reused));
                Invocation::executed(
                    access
                        .execute(name, call, file_approval.as_ref())
                        .map(|out| {
                            if permit != Permit::Once
                                && let Some(id) = out.created_agent
                            {
                                self.remember_created_agent(access, &id);
                            }
                            out.payload
                        })
                        .map_err(|error| {
                            issue = error.issue;
                            error.message
                        }),
                )
            }
            (Ok(_), None) => {
                self.tool_log.running(authorization == Ok(Permit::Reused));
                if let Some(&tool) = tools.agent_tools.get(&call.name) {
                    self.invoke_agent(tool, call)
                        .await
                        .unwrap_or_else(|e| Invocation::executed(Err(e)))
                } else {
                    Invocation::executed(self.dispatch_tool(tools, call).await)
                }
            }
        };
        self.tool_log.finish(result.state, issue);
        steps.tool_error |= result.failed();
        if let Some(task) = &mut self.learning {
            match result.state {
                ToolState::Completed | ToolState::Failed => {
                    task.record_tool(&call.name, !result.failed())
                }
                ToolState::Disconnected | ToolState::Interrupted | ToolState::Skipped => {}
                _ => task.record_denial(),
            }
        }
        Ok(result)
    }
}

trait CollectMedia {
    fn collect_media(&mut self, value: &mut Value);
}

impl CollectMedia for Turn {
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
}
