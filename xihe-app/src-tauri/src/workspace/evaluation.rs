//! Paired evaluation uses the same provider, model, role and prompt on both
//! sides. It does not persist prompts, execute tools, or update a learner.
use super::*;
use xihe_ecs_agent::agent_llm::GenerationRequest;

impl Workspace {
    pub(super) async fn evaluate(
        &self,
        agent: String,
        model: String,
        items: Vec<Case>,
    ) -> Result<Value> {
        if !(1..=8).contains(&items.len())
            || items.iter().any(|i| {
                i.question.trim().is_empty()
                    || i.answer.trim().is_empty()
                    || i.question.len() > 2048
                    || i.answer.len() > 4096
            })
        {
            return Err("请提供 1 至 8 条有效问题和标准答案".into());
        }
        let (advisor, mut desk, profile) = {
            let s = self.lock()?;
            let advisor = s.advisor(&agent, &model)?;
            let mut d = s
                .saved
                .data
                .desk(&agent, &model)
                .cloned()
                .unwrap_or_default();
            let p = s.saved.learning.get(&agent).cloned().unwrap_or_default();
            if p.summary().paused {
                return Err("请先恢复学习".into());
            }
            d.history(&s.saved.data, "");
            (advisor, d, p)
        };
        desk.entries.retain(|e| e.active && !e.body.is_empty());
        let mut scores = vec![];
        for (index, example) in items.into_iter().enumerate() {
            let question = example.question;
            let mut turn = Turn::default();
            let dense =
                tokio::time::timeout(std::time::Duration::from_secs(6), desk.vectors(&question))
                    .await
                    .ok()
                    .flatten();
            if dense.is_none() && !desk.embedding.is_empty() {
                return Err("向量服务未响应，请修复后重新评测".into());
            }
            let recall = desk.recall_ranked(&question, &mut turn, &dense.unwrap_or_default());
            let system = &advisor.agent.prompt;
            let mut request = GenerationRequest::new(&advisor.model.name)
                .with_system(format!("{system}{recall}"))
                .with_user(question.clone());
            if let Some(mut task) = profile.clone().begin() {
                task.guide(&mut request)
            }
            let learned = &request.messages[0].content;

            let (before, after) = if index % 2 == 0 {
                (
                    advisor.ask(system, question.clone()).await?,
                    advisor.ask(learned, question.clone()).await?,
                )
            } else {
                let last = advisor.ask(learned, question.clone()).await?;
                (advisor.ask(system, question.clone()).await?, last)
            };
            scores.push(Evaluation {
                baseline: before.trim() == example.answer.trim(),
                guided: after.trim() == example.answer.trim(),
                before,
                after,
                question,
                recalled: turn.recalled,
            });
        }
        Ok(json!(scores))
    }
}
