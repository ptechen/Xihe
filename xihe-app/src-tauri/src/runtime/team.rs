use super::*;

pub(crate) struct Advisor {
    pub system: String,
    pub agent: Agent,
    pub model: Model,
    pub key: Option<String>,
    pub execution: Option<(Connections, Vec<(Addon, Value)>)>,
}
impl Advisor {
    pub async fn ask(&self, system: &str, text: String) -> Result<String> {
        self.measure(system, text).await.map(|r| r.0)
    }
    pub(crate) async fn measure(&self, system: &str, text: String) -> Result<(String, u64, u64)> {
        let start = std::time::Instant::now();
        let client = self.model.client(self.key.clone())?;
        let mut req = GenerationRequest::new(&self.model.name)
            .with_system(system.to_owned())
            .with_user(text);
        context::Window::default().fit(&mut req, &self.model, false)?;
        let answer = client.generate(&req).await.map_err(describe)?;
        check_finish(answer.finish_reason, false)?;
        if answer.content.trim().is_empty() || !answer.tool_calls.is_empty() {
            return Err("协作模型未返回有效文本".into());
        }
        Ok((
            answer.content,
            answer.usage.prompt_tokens as u64 + answer.usage.completion_tokens as u64,
            start.elapsed().as_millis() as u64,
        ))
    }
}

impl Advisor {
    async fn contribute(
        &self,
        text: &str,
        assignment: &str,
        market: &Market,
    ) -> Result<(String, Vec<String>)> {
        let input = json!({"question":text,"assignment":assignment}).to_string();
        let Some((connections, packages)) = &self.execution else {
            return Ok((self.ask(&self.system, input).await?, vec![]));
        };
        // No shared history, authority, local adapter or recursive delegation.
        let (_session, mut child) = Session::create(
            self.agent.clone(),
            self.model.clone(),
            self.key.clone(),
            packages.clone(),
            History::default(),
            input,
            market.clone(),
        );
        child.system.clone_from(&self.system);
        child.interactive = false;
        child.desk.connections = connections.clone();
        Box::pin(child.generate()).await?;
        let output = child.progress.lock().unwrap();
        Ok((output.answer.clone(), output.tools.clone()))
    }
}

impl Job {
    pub(crate) fn resume_team(&mut self, index: usize, branches: Vec<Consultation>) {
        let mut turn = self.progress.lock().unwrap();
        turn.consulted = branches;
        turn.resumed_from = Some(index);
    }

    async fn assignments(&self, text: &str) -> Result<Vec<Consultation>> {
        let names: Vec<_> = self.peers.iter().map(|a| &a.agent.name).collect();
        let lead = Advisor {
            system: String::new(),
            agent: self.agent.clone(),
            model: self.model.clone(),
            key: self.key.clone(),
            execution: None,
        };
        let plan = lead.ask(
            "根据协作者名称把任务分工。按输入顺序输出 JSON 字符串数组，每人一条具体子任务，不要调用工具。",
            json!({"question":text,"agents":names}).to_string(),
        ).await?;
        let steps = serde_json::from_str::<Vec<String>>(
            plan.trim()
                .trim_start_matches("```json")
                .trim_end_matches("```"),
        )
        .unwrap_or_default();
        Ok(self
            .peers
            .iter()
            .enumerate()
            .map(|(i, peer)| Consultation {
                name: peer.agent.name.clone(),
                peer: format!("{}:{}", peer.agent.id, peer.model.id),
                assignment: steps
                    .get(i)
                    .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
                    .cloned()
                    .unwrap_or_else(|| {
                        format!(
                            "请从{}的角度独立分析原问题，并核对关键假设。",
                            peer.agent.name
                        )
                    }),
                reply: String::new(),
                status: BranchStatus::Running,
                tools: vec![],
            })
            .collect())
    }

    pub(super) async fn consult(&self, text: &str) -> Result<Vec<Value>> {
        let mut branches = self.progress.lock().unwrap().consulted.clone();
        if branches.is_empty() {
            branches = self.assignments(text).await?;
        }
        // Write each result back as soon as it arrives, retaining input order.
        let mut pending = futures::stream::FuturesUnordered::new();
        for (index, (peer, branch)) in self.peers.iter().zip(&mut branches).enumerate() {
            if branch.status == BranchStatus::Completed {
                self.trace(RunEvent::Branch {
                    index,
                    reused: true,
                });
                continue;
            }
            branch.status = BranchStatus::Running;
            let assignment = branch.assignment.clone();
            let id = branch.peer.clone();
            let (tx, rx) = oneshot::channel();
            if self.can_retry_team {
                self.branches.lock().unwrap().insert(id.clone(), tx);
            }
            pending.push(async move {
                let result = tokio::select! {
                    result=peer.contribute(text,&assignment,&self.market)=>Some(result),
                    Ok(())=rx, if self.can_retry_team=>None,
                };
                self.branches.lock().unwrap().remove(&id);
                (index, result)
            });
        }
        self.progress.lock().unwrap().consulted = branches;
        while let Some((index, result)) = pending.next().await {
            let mut turn = self.progress.lock().unwrap();
            let branch = &mut turn.consulted[index];
            match result {
                Some(Ok((reply, tools))) => {
                    branch.reply = reply.chars().take(6000).collect();
                    branch.tools = tools;
                    branch.status = BranchStatus::Completed;
                }
                Some(Err(message)) => {
                    branch.status = BranchStatus::Failed;
                    branch.reply = message
                }
                None => branch.status = BranchStatus::Interrupted,
            }
            turn.trace.push(RunEvent::Branch {
                index,
                reused: false,
            });
        }
        let mut turn = self.progress.lock().unwrap();
        if turn
            .consulted
            .iter()
            .any(|c| c.status != BranchStatus::Completed)
        {
            turn.retry_team = self.can_retry_team;
            return Err("部分协作者未完成，已保留其他意见，未汇总或推送。".into());
        }
        // Keep local routing IDs and execution metadata out of the prompt.
        Ok(turn
            .consulted
            .iter()
            .map(|c| {
                json!({
                    "name":c.name,"assignment":c.assignment,"tools":c.tools,"reply":c.reply
                })
            })
            .collect())
    }
}
