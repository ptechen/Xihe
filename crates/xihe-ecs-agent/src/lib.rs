//! Xihe（羲和）是以模型无关的自主进化为核心的 Agent ECS Runtime。
//!
//! Agent 进化层通过 [`Learning`] 积累经验，由 [`EvolutionSystem`] 对照评测并选择工具流程。
//! 只需推理接口即可运行。可选的 [`model_evolution`] 层接收经授权的脱敏样本，
//! 由宿主独立训练、评测、发布和回退模型。策略变更不会自动更新模型权重。
//! [`TaskGraph`] 按能力组织多个智能体协作。宿主决定是否启用学习、工具权限和资源预算。
//!
//! 世界持有智能体、工具与记忆。调度器针对该世界运行系统。智能体是一个
//! 组件，而非一个线程：同一个 [`React`] 系统推进每个有工作量的智能体，
//! 而 [`Driver`] 持续运行直到它们落定。
//!
//! ```
//! use xihe_ecs_agent::prelude::*;
//! use xihe_ecs_agent::MockProvider;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let mut app = App::new();
//! app.add(ToolsPlugin).await?;
//! app.add(LlmPlugin::new(LlmService::from_provider(MockProvider::text("hello")))).await?;
//! app.add(ReactPlugin::new(4)).await?;
//! app.world_mut().spawn_with((ReactAgent::new("scribe", "be brief").ask("hi"),));
//! let reason = app.run(4).await?;
//! assert_eq!(reason, StopReason::Settled);
//! # Ok(())
//! # }
//! # tokio::runtime::Builder::new_current_thread()
//! #     .enable_all().build().unwrap().block_on(async { run().await.unwrap(); });
//! ```
//!
//! 一个团队就是一个调度器：路由、ReAct 循环与交接都是系统，
//! 一次 [`App::run`] 驱动它们直到世界落定。
//!
//! ```
//! use xihe_ecs_agent::prelude::*;
//! use xihe_ecs_agent::{Handoff, HandoffWhenFinished, MockProvider, Reply, Roster, RouteTask, Router};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let mut app = App::new();
//! app.add(ToolsPlugin).await?;
//! app.add(LlmPlugin::new(LlmService::from_provider(MockProvider::with_script([
//!     Reply::tool("echo", serde_json::json!({"text": "03:00"})),
//!     Reply::text("03:00"),
//!     Reply::text("It refreshes at 03:00."),
//! ])))).await?;
//! app.world_mut().resource_mut::<ToolRegistry>().unwrap().register(EchoTool);
//!
//! let mut roster = Roster::new();
//! roster.spawn(app.world_mut(), "looks facts up", ReactAgent::new("researcher", "find the fact"));
//! roster.spawn(app.world_mut(), "writes the answer", ReactAgent::new("scribe", "one sentence"));
//!
//! app.add_system(SystemSpec::new("route", RouteTask::new(
//!     Router::new().when_contains("export", "researcher"), roster.clone(), "when does the export refresh?")));
//! app.add(ReactPlugin::new(6)).await?;
//! app.add_system(SystemSpec::new("handoff", HandoffWhenFinished::new(
//!     Handoff::new("researcher", "scribe", "write this up"), roster.clone())));
//!
//! assert_eq!(app.run(8).await?, StopReason::Settled);
//! # Ok(())
//! # }
//! # tokio::runtime::Builder::new_current_thread()
//! #     .enable_all().build().unwrap().block_on(async { run().await.unwrap(); });
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[cfg(feature = "cluster")]
pub mod agent_cluster;
pub mod ecs_core;
pub mod ecs_schedule;
#[cfg(feature = "persist")]
mod effects;
#[cfg(feature = "persist")]
mod sql_worker;

pub mod agent;
pub mod agent_evaluation;
pub mod agent_evolution;
#[cfg(feature = "host")]
pub mod agent_host;
pub mod agent_learning;
pub mod agent_llm;
pub mod agent_memory;
pub mod agent_observer;
pub mod agent_orchestrator;
pub mod agent_runtime;
pub mod agent_skill;
#[cfg(feature = "tasks")]
pub mod agent_tasks;
pub mod agent_workspace;
pub mod model_evolution;

pub use crate::ecs_core::{Entity, Shard, World};
pub use crate::ecs_schedule::{
    Access, CommandBuffer, Schedule, System, SystemContext, SystemSpec, WakeQueue, Work,
    WorldHandle, WorldView,
};

#[cfg(feature = "persist")]
pub use crate::agent::react::snapshot::{RuntimeCheckpoint, SqliteCheckpoint};
pub use crate::agent::{
    AgentError, AgentStatus, EchoTool, ExecutionPool, FnTool, Guardrails, Journal, LlmService,
    LookupTool, MemoryService, React, ReactAgent, ReplayProvider, ResponseFormat, Tool,
    ToolContext, ToolOutcome, ToolRegistry,
};
pub use crate::agent_evaluation::{
    Benchmark, Case, Comparison, Competition, Corpus, Experiment, Measurement, Partition, Report,
};
pub use crate::agent_evolution::{Candidate, EvolutionHistory, Strategy};
pub use crate::agent_learning::{
    AnswerStyle, AnswerVerifier, CognitionSystem, Diagnosis, EvolutionSystem, Experience,
    ExperienceId, Fact, Feedback, FeedbackReceiver, Learning, LearningPolicy, LearningStats,
    LearningSystem, MigrationReport, MigrationVerifier, PriorEvidence, Procedure, Reflection,
    ReflectionSystem, SkillDiscovery, StrategyPromotion, StrategyRollback, TeamExchange,
    TeamFormation, TeamLibrary, TeamReport, TeamSystem, WorkflowSystem, WorkingMemory,
};
pub use crate::agent_llm::{ChatClient, MockProvider, Reply, StreamChunk};
pub use crate::agent_memory::{ConversationWindow, InMemoryStore, MemoryKind};
pub use crate::agent_observer::{EventKind, Observer, RuntimeHealth, RuntimeMonitor, Snapshot};
pub use crate::agent_orchestrator::{
    Agenda, AgendaDriver, Assessment, Blackboard, CapabilityScore, FanOut, FanOutResult,
    FanOutTask, Goal, GoalDiscovery, GoalDriver, GoalProgress, GoalState, GraphDriver, GraphTask,
    Handoff, HandoffWhenFinished, Initiative, PlanRevision, PlannedGoal, Planner, Roster,
    RouteTask, Router, SemanticRouter, SubGoal, Supervisor, SupervisorAssign, TaskEvidence,
    TaskGraph, TaskState, Verification, WorkerProfile,
};
pub use crate::agent_runtime::{
    AgentRuntime, App, Driver, LlmPlugin, ObserverPlugin, Plugin, ReactPlugin, RuntimeBuilder,
    StopReason, ToolsPlugin, WorldSnapshot,
};
pub use crate::agent_skill::{Skill, SkillPlan};
pub use crate::model_evolution::{TrainingSample, TrainingSink};

/// demo 或二进制通常希望引入作用域的名字。
pub mod prelude {
    pub use crate::{
        Access, App, CommandBuffer, Driver, EchoTool, Entity, Feedback, FeedbackReceiver, Learning,
        LearningPolicy, LearningSystem, LlmPlugin, LlmService, Observer, ObserverPlugin, React,
        ReactAgent, ReactPlugin, Shard, SkillDiscovery, StopReason, StrategyPromotion,
        StrategyRollback, StreamChunk, System, SystemContext, SystemSpec, ToolContext,
        ToolRegistry, ToolsPlugin, Work, World, WorldSnapshot, WorldView,
    };
}
