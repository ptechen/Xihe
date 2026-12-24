use super::*;

pub(crate) struct Advisor {
    pub agent: Agent,
    pub model: Model,
    pub key: Option<String>,
    pub execution: Option<(Connections, Vec<(Addon, Value)>)>,
}
impl Advisor {
    pub async fn ask(&self, system: &str, text: String) -> Result<String> {
        let client = self.model.client(self.key.clone())?;
        let req = GenerationRequest::new(&self.model.name)
            .with_system(system.to_owned())
            .with_user(text);
        let answer = client.generate(&req).await.map_err(describe)?;
        check_finish(answer.finish_reason, false)?;
        if answer.content.trim().is_empty() || !answer.tool_calls.is_empty() {
            return Err("协作模型未返回有效文本".into());
        }
        Ok(answer.content)
    }
}

impl Job {
    pub(super) async fn consult(&self, text: &str) -> Result<Vec<Consultation>> {
        let names: Vec<_> = self.peers.iter().map(|a| &a.agent.name).collect();
        let lead = Advisor {
            agent: self.agent.clone(),
            model: self.model.clone(),
            key: self.key.clone(),
            execution: None,
        };
        let plan=lead.ask("根据协作者名称把任务分工。按输入顺序输出 JSON 字符串数组，每人一条具体子任务，不要调用工具。",json!({"question":text,"agents":names}).to_string()).await?;
        let steps = serde_json::from_str::<Vec<String>>(
            plan.trim()
                .trim_start_matches("```json")
                .trim_end_matches("```"),
        )
        .unwrap_or_default();
        let replies = self.peers.iter().enumerate().map(|(i, peer)| {
            let assignment = steps
                .get(i)
                .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
                .cloned()
                .unwrap_or_else(|| {
                    format!(
                        "请从{}的角度独立分析原问题，并核对关键假设。",
                        peer.agent.name
                    )
                });
            async move {
                let input = json!({"question":text,"assignment":assignment}).to_string();
                let (reply, tools) = if let Some((connections, packages)) = &peer.execution {
                    // No shared history, authority, local adapter or recursive delegation.
                    let (_session, mut child) = Session::create(
                        peer.agent.clone(),
                        peer.model.clone(),
                        peer.key.clone(),
                        packages.clone(),
                        vec![],
                        input,
                        self.market.clone(),
                    );
                    child.interactive = false;
                    child.desk.connections = connections.clone();
                    tokio::time::timeout(
                        std::time::Duration::from_secs(300),
                        Box::pin(child.generate()),
                    )
                    .await
                    .map_err(|_| format!("{} 执行超时", peer.agent.name))??;
                    let output = child.progress.lock().unwrap();
                    (output.answer.clone(), output.tools.clone())
                } else {
                    (peer.ask(&peer.agent.prompt, input).await?, vec![])
                };
                Ok::<_, String>(Consultation {
                    tools,
                    name: peer.agent.name.clone(),
                    assignment,
                    reply: reply.chars().take(6000).collect(),
                })
            }
        });
        futures::future::try_join_all(replies).await
    }
}
