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
        use xihe_ecs_agent::agent_host::desk::Expected;
        let checks = items
            .iter()
            .map(|c| {
                Expected::new(if c.rule.is_empty() { "exact" } else { &c.rule }, &c.answer)
                    .map_err(|_| "无效的评测规则或 JSON 标准答案".to_owned())
            })
            .collect::<Result<Vec<_>>>()?;
        let (advisor, mut desk, profile, addons) = {
            let s = self.skill_state()?;
            let mut advisor = s.advisor(&agent, &model)?;
            advisor.system = self.role(&advisor.agent)?;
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
            let addons = s.saved.data.active_packages(&advisor.agent);
            (advisor, d, p, addons)
        };
        desk.entries.retain(|e| e.active && !e.body.is_empty());
        let mut scores = vec![];
        for (index, (example, check)) in items.into_iter().zip(checks).enumerate() {
            let question = example.question;
            if SkillSequence::parse(&question)?.queries.len() > 1 {
                return Err("对照评测一次只能验证一个技能，请将串联拆成单独问题".into());
            }
            let mut turn = Turn::default();
            let catalog = SkillCatalog::build(desk.clone(), &addons, &question)?;
            let dense = tokio::time::timeout(
                std::time::Duration::from_secs(6),
                catalog.desk.vectors(&question),
            )
            .await
            .ok()
            .flatten();
            if dense.is_none() && !desk.embedding.is_empty() {
                return Err("向量服务未响应，请修复后重新评测".into());
            }
            let recall = catalog.resolve(
                &question,
                &mut turn,
                &dense.unwrap_or_default(),
                &self.market,
                &mut Toolbox::default(),
                false,
            )?;
            let question = catalog.user_message(&question);
            let system = &advisor.system;
            let mut request = GenerationRequest::new(&advisor.model.name)
                .with_system(format!("{system}{recall}"))
                .with_user(question.clone());
            if let Some(mut task) = profile.clone().begin() {
                task.guide(&mut request)
            }
            let learned = &request.messages[0].content;

            let (before, after) = if index % 2 == 0 {
                (
                    advisor.measure(system, question.clone()).await?,
                    advisor.measure(learned, question.clone()).await?,
                )
            } else {
                let last = advisor.measure(learned, question.clone()).await?;
                (advisor.measure(system, question.clone()).await?, last)
            };
            let ((before, a, t), (after, b, u)) = (before, after);
            scores.push(Evaluation {
                tokens: [a, b],
                millis: [t, u],
                baseline: check.passes(&before),
                guided: check.passes(&after),
                before,
                after,
                question,
                recalled: turn.recalled,
            });
        }
        Ok(json!(scores))
    }
}
