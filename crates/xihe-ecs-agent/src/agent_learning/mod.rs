//! 可选的实体级学习。为负责同类任务的智能体附加 [`Learning`]，
//! 在 ReAct 之后运行 [`LearningSystem`]。只有宿主提交的验收结果可以产生技能。
//! 独立任务域应使用不同的实体。经验中不保存问题、回答、工具参数或返回值。

mod assessment;
mod automation;
mod evolution_system;
mod experience;
mod feedback;
mod host;
mod knowledge;
mod layers;
mod learning_system;
mod manifest;
mod meta;
mod mining;
mod policy;
mod reasoning;
mod recall_index;
#[cfg(feature = "persist")]
mod recall_store;
mod strategy;
mod team;

pub use assessment::{AnswerVerifier, Evaluator};
pub use automation::WorkflowSystem;
pub use evolution_system::EvolutionSystem;
pub use experience::{AnswerStyle, Experience, ExperienceId, Feedback, Reflection};
pub use feedback::{FeedbackOutcome, FeedbackReceiver};
pub use host::{HostLearning, HostTask};
pub use knowledge::{Claim, Recall, Scope, SemanticIndex};
pub use layers::{
    Fact, MigrationReport, MigrationVerifier, PriorEvidence, Procedure, WorkingMemory,
};
pub use learning_system::LearningSystem;
pub use manifest::EvolutionManifest;
pub use meta::{MetaRouter, MetaTrial, ModelPrice, RoutingCosts, Strategy};
pub use mining::SkillDiscovery;
pub use policy::{LearningPolicy, LearningStats};
pub use reasoning::{CognitionSystem, Diagnosis, ReflectionSystem};
pub use recall_index::RecallIndex;
#[cfg(feature = "persist")]
pub use recall_store::RecallStore;
pub use strategy::{StrategyPromotion, StrategyRollback};
pub use team::{TeamExchange, TeamFormation, TeamLibrary, TeamReport, TeamSystem};

pub(crate) use automation::WorkflowSchedule;
pub(crate) use experience::ExperienceRecorder;
pub(crate) use meta::Routing;

use experience::next_key;
use policy::Adaptive;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::agent::{AgentStatus, ReactAgent, Spend, ToolOutcome};
use crate::agent_evaluation::Journal;
use crate::agent_evolution::EvolutionHistory;
use crate::agent_llm::{ChatMessage, GenerationRequest, Role, ToolCall};
use crate::agent_runtime::{App, Plugin};
use crate::agent_skill::{Skill, ToolTrace};
use crate::ecs_core::{Entity, Shard};
use crate::ecs_schedule::{Access, SysResult, System, SystemContext, SystemSpec};
use crate::model_evolution::{TrainingBridge, TrainingSink};

// 每个任务开始时固定策略和提示。任务 ID 随检查点中绑定的智能体重映射。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
struct Trial {
    task: u64,
    revision: u64,
    reflection: Option<Reflection>,
    style: AnswerStyle,
    suggestion: Option<Skill>,
    trace: ToolTrace,
    #[cfg_attr(feature = "persist", serde(default))]
    failed_step: Option<usize>,
    replay: bool,
}

#[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
struct EvaluationStats {
    comparisons: u64,
    promotions: u64,
    gain: Option<f64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Canary {
    every: u64,
    required: usize,
    confirmed: usize,
    since: u64,
}

/// 可选 ECS 组件。一个实例对应一个智能体的同类任务，显式导入才能跨实体复用。
#[derive(Debug, Default)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Learning {
    #[cfg_attr(feature = "persist", serde(default))]
    stats: EvaluationStats,
    #[cfg_attr(feature = "persist", serde(default))]
    adaptive: Option<Box<Adaptive>>,
    #[cfg_attr(feature = "persist", serde(skip))]
    prepared: Option<Box<reasoning::Context>>,
    #[cfg_attr(feature = "persist", serde(default))]
    diagnosis: Option<Diagnosis>,
    #[cfg_attr(feature = "persist", serde(default))]
    diagnosed: Vec<u64>,
    #[cfg_attr(feature = "persist", serde(default))]
    imported: Option<Skill>,
    #[cfg_attr(feature = "persist", serde(default))]
    progress: Option<Journal>,
    #[cfg_attr(feature = "persist", serde(default))]
    canary: Option<Canary>,
    #[cfg_attr(feature = "persist", serde(default))]
    mining: Option<usize>,
    #[cfg_attr(feature = "persist", serde(default))]
    workflows: Option<Box<automation::Published>>,
    #[cfg_attr(feature = "persist", serde(default))]
    retirement: Option<(usize, u8, usize)>,
    #[cfg_attr(feature = "persist", serde(skip))]
    member: Arc<()>,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    knowledge: Option<Box<knowledge::Knowledge>>,
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    layers: Option<Box<layers::Layers>>,
    #[cfg_attr(feature = "persist", serde(default))]
    benchmark_required: bool,
    #[cfg_attr(feature = "persist", serde(skip))]
    identity: Arc<()>,
    policy: LearningPolicy,
    records: VecDeque<Experience>,
    evolution: EvolutionHistory,
    started: u64,
    trial: Option<Trial>,
}

impl Clone for Learning {
    fn clone(&self) -> Self {
        let mut records = self.records.clone();
        for record in &mut records {
            record.key = next_key();
        }
        Self {
            layers: self.layers.clone(),
            member: Arc::default(),
            stats: self.stats.clone(),
            adaptive: self.adaptive.clone(),
            prepared: None,
            diagnosis: self.diagnosis.clone(),
            diagnosed: self.diagnosed.clone(),
            imported: self.imported.clone(),
            canary: self.canary.clone(),
            mining: self.mining,
            workflows: self.workflows.clone(),
            retirement: self.retirement,
            progress: self
                .progress
                .as_ref()
                .map(|p| Arc::new(std::sync::Mutex::new(p.lock().unwrap().clone()))),
            knowledge: self.knowledge.clone(),
            benchmark_required: self.benchmark_required,
            identity: Arc::default(),
            policy: self.policy.clone(),
            records,
            evolution: self.evolution.clone(),
            started: self.started,
            trial: self.trial.clone(),
        }
    }
}

impl Learning {
    /// 创建独立的学习组件。
    pub fn new() -> Self {
        Self::default()
    }

    /// 指定采样和保留策略。
    pub fn with_policy(policy: LearningPolicy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }
}
