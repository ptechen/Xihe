use super::*;
use crate::{LlmService, ToolRegistry};
/// 反思模型对某次失败的归因。保存枚举及工具名，不保存原始输入。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Diagnosis {
    /// 被分析的任务序号。
    pub task: u64,
    /// 模型提出的失败原因。
    pub cause: Reflection,
    /// 有合法的新工具路径时记录待验证策略。
    pub proposed: Option<Skill>,
    /// 同轮提出的额外候选，仅与首选方案一起接受独立对照评测。
    #[cfg_attr(feature = "persist", serde(default))]
    pub alternatives: Vec<Skill>,
}

/// 为需要独立评测的实体生成受约束的策略修订。仅分析未通过验收的任务。
pub struct ReflectionSystem {
    entity: Entity,
    model: LlmService,
    allowed: BTreeSet<String>,
    rounds: usize,
}
impl ReflectionSystem {
    /// 对同一失败逐轮审视不同解释和候选策略，单次最多四轮，默认一轮。
    pub fn with_rounds(mut self, rounds: usize) -> Self {
        self.rounds = rounds.clamp(1, 4);
        self
    }
    /// 只把工具名、错误数量及计费轮数交给模型。工具必须由宿主列出并已注册为只读。
    pub fn new(
        entity: Entity,
        model: LlmService,
        allowed: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            entity,
            model,
            allowed: allowed.into_iter().map(Into::into).collect(),
            rounds: 1,
        }
    }
}
#[async_trait::async_trait]
impl System for ReflectionSystem {
    fn name(&self) -> &str {
        "reflect"
    }
    fn access(&self) -> Access {
        Access::write_shard::<Learning>(Shard::of(self.entity)).and_read_resource::<ToolRegistry>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        let Some((identity, e, allowed,recent)) = ctx
            .world
            .with_existing(&self.access(), |w| {
                let l = w.get::<Learning>(self.entity)?;
                if !l.benchmark_required || l.trial.is_some(){return None}
                let e=l.records.iter().rev().find(|e|e.revision==l.evolution.revision() && !e.control && e.spend.denied==0
                    && matches!(e.feedback,Some(Feedback::Rejected|Feedback::Correct(_)))
                    && l.diagnosis.as_ref().is_none_or(|d|d.task!=e.id)
                    && !l.diagnosed.contains(&e.id))?;
                let recent:Vec<_>=l.records.iter().rev().filter(|s|!s.control && s.feedback.is_some() && s.id!=e.id).take(6).map(|s|
                    serde_json::json!({"passed":s.feedback==Some(Feedback::Accepted),"errors":s.tool_errors,"steps":s.skill.as_ref().map(Skill::tools)})
                ).collect();
                let reg = w.resource::<ToolRegistry>()?;
                let tools: Vec<_> = self
                    .allowed
                    .iter()
                    .filter(|n| reg.is_readonly(n))
                    .cloned()
                    .collect();
                Some((l.identity.clone(), e.clone(), tools,recent))
            })
            .await
        else {
            return Ok(());
        };
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Proposal {
            cause: String,
            steps: Vec<String>,
        }
        let mut proposals = Vec::new();
        let mut causes = 0;
        for round in 0..self.rounds {
            let data = serde_json::json!({"steps":e.skill.as_ref().map(Skill::tools),"turns":e.spend.turns,"errors":e.tool_errors,"allowed":allowed,"history":recent,"previous_candidates":proposals,"round":round});
            let messages = vec![
                ChatMessage::system(
                    "Diagnose a rejected task using previous successes and failures. Reconsider earlier candidates. Return only JSON with cause (arguments or verification) and steps (a different ordered list of allowed tool names, empty if uncertain).",
                ),
                ChatMessage::user(data.to_string()),
            ];
            let result = tokio::select! {_=ctx.stop_token().wait()=>return Ok(()),r=tokio::time::timeout(Duration::from_secs(15),self.model.client().complete(messages))=>r};
            let Some(p) = result
                .ok()
                .and_then(Result::ok)
                .filter(|r| {
                    r.tool_calls.is_empty()
                        && r.content.len() < 4096
                        && matches!(
                            r.finish_reason,
                            None | Some(crate::agent_llm::FinishReason::Stop)
                        )
                })
                .and_then(|r| serde_json::from_str::<Proposal>(&r.content).ok())
                .filter(|p| matches!(p.cause.as_str(), "arguments" | "verification"))
            else {
                break;
            };
            causes += if p.cause == "arguments" { 1 } else { -1 };
            if !p.steps.is_empty()
                && p.steps.iter().all(|s| allowed.contains(s))
                && !proposals.contains(&p.steps)
            {
                proposals.push(p.steps)
            }
        }
        ctx.world
            .with_existing(&self.access(), |w| {
                let mut choices = VecDeque::new();
                if let Some(reg) = w.resource::<ToolRegistry>() {
                    for steps in proposals {
                        if steps.iter().all(|s| reg.is_readonly(s))
                            && let Some(skill) =
                                Skill::sequence(steps).filter(|s| Some(s) != e.skill.as_ref())
                        {
                            choices.push_back(skill)
                        }
                    }
                }
                let cause = match (e.feedback, causes) {
                    (Some(Feedback::Correct(hint)), _) => hint,
                    (_, x) if x > 0 => Reflection::CheckArguments,
                    (_, x) if x < 0 => Reflection::VerifyResult,
                    _ => e.reflection().unwrap_or(Reflection::VerifyResult),
                };
                if let Some(l) = w.get_mut::<Learning>(self.entity).filter(|l| {
                    Arc::ptr_eq(&l.identity, &identity)
                        && l.trial.is_none()
                        && l.records.iter().any(|latest| latest.id == e.id)
                        && e.revision == l.evolution.revision()
                }) {
                    l.diagnosed
                        .retain(|id| l.records.iter().any(|s| s.id == *id));
                    l.diagnosed.push(e.id);
                    let proposed = choices
                        .pop_front()
                        .filter(|s| l.evolution.candidate().is_none() && l.propose(s.clone()));
                    l.diagnosis = Some(Diagnosis {
                        task: e.id,
                        cause,
                        alternatives: if proposed.is_some() {
                            choices.into()
                        } else {
                            vec![]
                        },
                        proposed,
                    });
                }
            })
            .await;
        Ok(())
    }
}
