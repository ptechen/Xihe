//! 可选的模型进化层。宿主通过 [`crate::LearningSystem::with_training_sink`] 显式授权采集。
//! 训练、模型验收和发布在运行时之外进行，推理提供方无需实现训练接口。

mod program;
pub use program::{TrainingAgent, TrainingProgram, TrainingSpec};

use crate::ecs_schedule::{SysResult, SystemError};
use crate::{Corpus, Entity, Partition};
use std::sync::{Arc, Mutex};

/// 经宿主批准并脱敏的训练问答，不携带会话、实体标识或工具日志。
#[non_exhaustive]
pub struct TrainingSample {
    /// 脱敏后的任务问题。
    pub question: String,
    /// 脱敏后的已验收答案。
    pub answer: String,
}

/// 接收训练样本。回调在释放 ECS 视图后同步执行，耗时工作应交给后台队列。
/// 写入失败只影响本次采集，不撤销 Agent 已收到的反馈。
pub trait TrainingSink: Send + Sync {
    /// 保存或入队一条样本。接收端负责去重和冲突处理。
    fn record(&self, sample: TrainingSample) -> SysResult;
}

impl TrainingSink for Mutex<Corpus> {
    fn record(&self, sample: TrainingSample) -> SysResult {
        self.lock()
            .map_err(|_| SystemError::new("model_evolution", "training corpus unavailable"))?
            .add_reviewed(&sample.question, &sample.answer)?;
        Ok(())
    }
}

/// 原始问答仅交给宿主的脱敏函数。所有接收端共用同一套分区规则。
#[derive(Clone)]
pub(crate) struct TrainingBridge {
    pub(crate) sink: Arc<dyn TrainingSink>,
    pub(crate) redact: Arc<dyn Fn(Entity, &str, &str) -> Option<(String, String)> + Send + Sync>,
}

impl TrainingBridge {
    pub(crate) fn capture(&self, id: Entity, question: &str, answer: &str) {
        if Corpus::partition(question) != Partition::Train {
            return;
        }
        let Some((question, answer)) = (self.redact)(id, question, answer) else {
            return;
        };
        if question.trim().is_empty()
            || answer.trim().is_empty()
            || Corpus::partition(&question) != Partition::Train
        {
            return;
        }
        // 接收端的报错可能包含样本内容。
        let sample = TrainingSample { question, answer };
        if self.sink.record(sample).is_err() {
            tracing::warn!("training sample rejected");
        }
    }
}
