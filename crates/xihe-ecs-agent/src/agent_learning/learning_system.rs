use super::*;

use super::assessment::{AssessAnswer, Assessment};
use super::experience::ExperienceRecorder;
/// 在 ReAct 之后、重用或回收实体之前采集终态。也可通过 [`App::add`] 作为插件安装。
#[derive(Clone, Default)]
pub struct LearningSystem {
    evaluator: Option<Assessment>,
    pub(crate) workflows: WorkflowSchedule,
    training: Option<TrainingBridge>,
    extractor: Option<Arc<dyn Fn(Entity, &Experience, &str) -> Vec<Claim> + Send + Sync>>,
    revisions: [Option<Arc<()>>; Shard::COUNT],
    trials: [std::collections::BTreeSet<Entity>; Shard::COUNT],
    cursors: [crate::ecs_core::storage::Cursor; Shard::COUNT],
    pending: u16,
}

impl LearningSystem {
    /// 只采集经验，交由宿主异步验收。
    pub fn new() -> Self {
        Self::default()
    }

    /// 启用可选的模型进化层。仅将同步验收通过且无工具错误、无拒绝记录的训练分区问答交给宿主脱敏。
    /// 返回 None 时丢弃该项，脱敏后的问题也须属于训练分区。每次配置替换前一个接收端。
    pub fn with_training_sink(
        mut self,
        sink: Arc<dyn TrainingSink>,
        redact: impl Fn(Entity, &str, &str) -> Option<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        self.training = Some(TrainingBridge {
            sink,
            redact: Arc::new(redact),
        });
        self
    }
    /// 将脱敏样本写入内置语料库，由语料库检查重复和冲突。
    pub fn with_training_corpus(
        self,
        corpus: Arc<std::sync::Mutex<crate::Corpus>>,
        redact: impl Fn(Entity, &str, &str) -> Option<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        self.with_training_sink(corpus, redact)
    }
    /// 从已通过独立验收的答案抽取事实。回调在 ECS 视图之外运行。
    pub fn with_extractor(
        mut self,
        extract: impl Fn(Entity, &Experience, &str) -> Vec<Claim> + Send + Sync + 'static,
    ) -> Self {
        self.extractor = Some(Arc::new(extract));
        self
    }

    /// 使用宿主的快速同步验收器，参数为实体、执行指标和本次回答。
    pub fn with_evaluator(
        mut self,
        evaluator: impl Fn(Entity, &Experience, &str) -> Option<Feedback> + Send + Sync + 'static,
    ) -> Self {
        self.evaluator = Some(Assessment::Single(Arc::new(evaluator)));
        self
    }

    /// 默认单一验收器可由独立交叉验收替换。门槛必须严格过半，未决任务留给宿主复核。
    pub fn with_verifiers(
        mut self,
        checks: Vec<Arc<dyn AnswerVerifier>>,
        quorum: usize,
    ) -> SysResult<Self> {
        let mut names = std::collections::BTreeSet::new();
        if checks.len() < 2
            || quorum <= checks.len() / 2
            || quorum > checks.len()
            || checks
                .iter()
                .any(|v| v.name().trim().is_empty() || !names.insert(v.name().trim()))
        {
            return Err(crate::ecs_schedule::SystemError::new(
                "learning",
                "invalid verifier panel or quorum",
            ));
        }
        self.evaluator = Some(Assessment::Panel { checks, quorum });
        Ok(self)
    }
}

#[async_trait::async_trait]
impl System for LearningSystem {
    fn name(&self) -> &str {
        "learning"
    }

    fn access(&self) -> Access {
        let access = Access::read_component::<ReactAgent>().and_write_component::<Learning>();
        if self.workflows.enabled() {
            access.and_write_resource::<crate::Work>()
        } else {
            access
        }
    }

    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        // 只独占含待收集任务的学习分片，其他智能体的学习记录仍可读取。
        static TRIALS: LazyLock<Access> = LazyLock::new(Access::tracked_component::<Learning>);
        let mask = ctx
            .world
            .with_access(&TRIALS, |view| {
                let mut active = 0;
                let changed =
                    view.changed_shards::<Learning>(&mut self.revisions, |shard, part| {
                        let trials = &mut self.trials[shard.index()];
                        if let Some(ids) = part.updates(&mut self.cursors[shard.index()]) {
                            for id in ids {
                                if part.get(id).is_some_and(|l| l.trial.is_some()) {
                                    trials.insert(id);
                                } else {
                                    trials.remove(&id);
                                }
                            }
                        } else {
                            trials.clear();
                            trials.extend(
                                part.iter()
                                    .filter_map(|(id, l)| l.trial.is_some().then_some(*id)),
                            );
                        }
                        if !trials.is_empty() {
                            active |= shard.bit();
                        }
                    });
                self.pending = (self.pending & !changed) | active;
                self.pending
            })
            .await;
        if mask == 0 {
            return Ok(());
        }
        let access = Shard::all().filter(|shard| mask & shard.bit() != 0).fold(
            Access::empty(),
            |access, shard| {
                access
                    .and_read_shard::<ReactAgent>(shard)
                    .and_write_shard::<Learning>(shard)
            },
        );
        let checks = ctx
            .world
            .with_existing(&access, |world| {
                let mut checks = Vec::new();
                let ids: Vec<_> = Shard::all()
                    .filter(|s| mask & s.bit() != 0)
                    .flat_map(|s| self.trials[s.index()].iter().copied())
                    .collect();
                world.edit_selected::<Learning, _>(&ids, |entity, learning, others| {
                    if let Some(agent) = others.get::<ReactAgent>(entity)
                        && let Some(sample) = learning.collect(agent)
                        && sample.finished
                        && self.evaluator.is_some()
                        && let Some(answer) = agent.answer()
                    {
                        let question = if matches!(self.evaluator, Some(Assessment::Panel { .. }))
                            || (self.training.is_some()
                                && sample.tool_errors == 0
                                && sample.spend.denied == 0)
                        {
                            agent.conversation().task_question().map(str::to_owned)
                        } else {
                            None
                        };
                        checks.push((entity, sample.clone(), answer.to_owned(), question));
                    }
                });
                checks
            })
            .await;
        if let Some(evaluate) = &self.evaluator {
            for (entity, sample, answer, question) in checks {
                if let Some(feedback) =
                    evaluate.evaluate(entity, &sample, question.as_deref(), &answer)
                {
                    let claims = match (&self.extractor, feedback) {
                        (Some(extract), Feedback::Accepted) => extract(entity, &sample, &answer),
                        _ => Vec::new(),
                    };
                    let Some(wake) = ctx
                        .world
                        .with_component_mut::<Learning, _>(entity, |learning| {
                            let learning = learning?;
                            if !learning.feedback(sample.key(), feedback) {
                                return None;
                            }
                            for claim in claims {
                                learning.learn_fact(sample.key(), claim);
                            }
                            Some(
                                feedback == Feedback::Accepted
                                    && self.workflows.ready(entity, learning),
                            )
                        })
                        .await
                    else {
                        continue;
                    };
                    if wake {
                        ctx.world
                            .with_resource_or_default::<crate::Work, _>(|work| {
                                WorkflowSchedule::set(work, entity, true);
                            })
                            .await;
                    }
                    if feedback == Feedback::Accepted
                        && let (Some(bridge), Some(q)) = (&self.training, question)
                    {
                        bridge.capture(entity, &q, &answer);
                    }
                }
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl Plugin for LearningSystem {
    fn name(&self) -> &str {
        "learning"
    }

    async fn install(&self, app: &mut App) -> SysResult {
        app.add_system(SystemSpec::new("learning", self.clone()));
        Ok(())
    }
}
