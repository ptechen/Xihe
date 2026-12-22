//! 将常用系统按因果顺序装配。所有模型、工具和评测权限由宿主提供。
use crate::{
    ecs_schedule::{SysResult, SystemError},
    *,
};

/// 持有一个 App 的运行时，提供任务、验收、回滚及事件循环入口。
pub struct AgentRuntime {
    app: App,
}
/// 同一阶段中的多个实体可以各自注册系统，运行顺序由构建器统一处理。
pub struct RuntimeBuilder {
    app: App,
    names: std::collections::HashSet<String>,
    react: React,
    learning: LearningSystem,
    routing: Option<SystemSpec>,
    before: Vec<SystemSpec>,
    critics: Vec<SystemSpec>,
    evaluators: Vec<SystemSpec>,
    graph: Option<SystemSpec>,
    agenda: Option<GoalDriver>,
    team: Option<TeamFormation>,
    after: Vec<SystemSpec>,
    #[cfg(feature = "persist")]
    checkpoint: Option<crate::RuntimeCheckpoint>,
}
fn err(msg: &str) -> SystemError {
    SystemError::new("agent_runtime", msg)
}
impl AgentRuntime {
    /// 从未安装 ReAct 的 App 开始。恢复时先恢复 World，再按实体句柄配置系统。
    pub fn builder(app: App) -> RuntimeBuilder {
        RuntimeBuilder {
            names: app
                .world()
                .query::<&ReactAgent>()
                .map(|a| a.name().to_owned())
                .collect(),
            app,
            react: React::new(),
            learning: LearningSystem::new(),
            routing: None,
            before: vec![],
            critics: vec![],
            evaluators: vec![],
            graph: None,
            agenda: None,
            team: None,
            after: vec![],
            #[cfg(feature = "persist")]
            checkpoint: None,
        }
    }
    /// 空运行时，使用宿主注册的工具和服务。
    pub fn configure(service: LlmService, tools: ToolRegistry) -> RuntimeBuilder {
        let mut app = App::new();
        app.insert_resource(service).insert_resource(tools);
        Self::builder(app)
    }
    /// 返回底层应用，保留所有已安装系统。
    pub fn into_app(self) -> App {
        self.app
    }
    /// 查询世界、指标和调度状态。
    pub fn app(&self) -> &App {
        &self.app
    }
    /// 宿主在帧之间可继续装配应用。
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }
    pub(crate) fn check_submit(&self, id: Entity, question: &str) -> SysResult {
        let world = self.app.world();
        let a = world
            .get::<ReactAgent>(id)
            .ok_or_else(|| err("unknown agent"))?;
        if question.trim().is_empty()
            || (a.status().is_open() && a.status() != AgentStatus::Idle)
            || world
                .resource::<TaskGraph>()
                .is_some_and(|g| g.dispatch_order(id, a).is_some())
        {
            return Err(err("empty task or agent busy"));
        }
        Ok(())
    }
    /// 提交新任务。拒绝覆盖正在执行、等待授权或尚未被任务图回收的任务。
    pub fn submit(&mut self, id: Entity, question: &str) -> SysResult {
        self.check_submit(id, question)?;
        self.app
            .world_mut()
            .get_mut::<ReactAgent>(id)
            .expect("checked agent")
            .push_question(question);
        Ok(())
    }
    /// 在帧边界取消当前任务。已提交的外部副作用无法撤销。
    pub fn cancel(&mut self, id: Entity) -> bool {
        let Some(a) = self.app.world_mut().get_mut::<ReactAgent>(id).filter(|a| {
            matches!(
                a.status(),
                AgentStatus::Working | AgentStatus::AwaitingApproval
            )
        }) else {
            return false;
        };
        a.fail_with("cancelled by host");
        true
    }
    /// 为指定经验提供一次验收结论。下一帧会触发反思、学习和评测。
    pub fn review(&mut self, id: Entity, key: ExperienceId, verdict: Feedback) -> bool {
        self.app
            .world_mut()
            .get_mut::<Learning>(id)
            .is_some_and(|l| l.feedback(key, verdict))
    }
    /// 撤回指定实体的当前策略。
    pub fn rollback(&mut self, id: Entity) -> bool {
        self.app
            .world_mut()
            .get_mut::<Learning>(id)
            .is_some_and(Learning::rollback)
    }
    /// 推进有限帧，授予模型及工具的权限由各实体 Guardrails 约束。
    pub async fn run(&mut self, frames: u64) -> SysResult<StopReason> {
        self.app.run(frames).await
    }
    /// 等待定时和外部事件。
    pub async fn listen(&mut self, frames: u64) -> SysResult<StopReason> {
        self.app.run_events(frames).await
    }
}
impl RuntimeBuilder {
    /// 安装一个有学习能力的工作者并返回其分片句柄。
    pub fn register(
        &mut self,
        agent: ReactAgent,
        learning: Learning,
        profile: WorkerProfile,
    ) -> SysResult<Entity> {
        if agent.name().trim().is_empty() || !self.names.insert(agent.name().to_owned()) {
            return Err(err("invalid or duplicate worker"));
        }
        Ok(self.app.world_mut().spawn_with((agent, learning, profile)))
    }
    /// 配置调用、流式输出和审批。
    pub fn react(mut self, react: React) -> Self {
        self.react = react;
        self
    }
    /// 自定义经验抽取或验收规则。
    pub fn learning(mut self, system: LearningSystem) -> Self {
        self.learning = system;
        self
    }
    /// 自动为普通提交和图派发选择策略。一个运行时共享一个路由统计资源。
    pub fn routing(
        mut self,
        router: crate::agent_learning::MetaRouter,
        trials: Vec<crate::agent_learning::MetaTrial>,
    ) -> SysResult<Self> {
        if self.routing.is_some() {
            return Err(err("duplicate router"));
        }
        let system = crate::agent_learning::Routing::new(&router, trials)?;
        self.app.insert_resource(router);
        self.routing = Some(SystemSpec::new("routing", system));
        Ok(self)
    }
    /// 推理之前准备只读工作流。
    pub fn workflow(mut self, system: WorkflowSystem) -> Self {
        self.before.push(SystemSpec::new(
            format!("workflow-{}", self.before.len()),
            system,
        ));
        self
    }
    /// 推理之前选择授权知识。
    pub fn cognition(mut self, system: CognitionSystem) -> Self {
        self.before.push(SystemSpec::new(
            format!("recall-{}", self.before.len()),
            system,
        ));
        self
    }
    /// 在采集反馈后启动反思。
    pub fn reflection(mut self, system: ReflectionSystem) -> Self {
        self.critics.push(SystemSpec::new(
            format!("critic-{}", self.critics.len()),
            system,
        ));
        self
    }
    /// 处理经过验收的任务，自动向同一运行时的队列提交授权目标。
    pub fn discovery(mut self, system: GoalDiscovery) -> Self {
        self.critics.push(SystemSpec::new(
            format!("discovery-{}", self.critics.len()),
            system,
        ));
        self
    }
    /// 在有可用队列槽位时主动探索宿主授权的目标。
    pub fn initiative(mut self, system: Initiative) -> Self {
        self.critics.push(SystemSpec::new(
            format!("initiative-{}", self.critics.len()),
            system,
        ));
        self
    }
    /// 在反思之后按独立基准进行候选对照实验。
    pub fn evolution(mut self, system: EvolutionSystem) -> Self {
        self.evaluators.push(SystemSpec::new(
            format!("eval-{}", self.evaluators.len()),
            system,
        ));
        self
    }
    /// 安装自动组队和交换。沿用已经恢复的团队。
    pub fn team(mut self, formation: TeamFormation, exchange: TeamExchange) -> Self {
        if !self.app.world().has_resource::<TeamExchange>() {
            self.app.insert_resource(exchange);
        }
        self.team = Some(formation);
        self
    }
    /// 启用目标队列。已恢复的队列优先。
    pub fn agenda(mut self, agenda: Agenda, verify: GoalDriver) -> Self {
        if !self.app.world().has_resource::<Agenda>() {
            self.app.insert_resource(agenda);
        }
        if !self.app.world().has_resource::<TaskGraph>() {
            self.app.insert_resource(TaskGraph::default());
        }
        self.agenda = Some(verify);
        self
    }
    /// 让外部 Agenda 驱动这个独立的本地执行槽。
    pub fn lane(mut self, verify: GoalDriver) -> Self {
        if !self.app.world().has_resource::<TaskGraph>() {
            self.app.insert_resource(TaskGraph::default());
        }
        self.agenda = Some(verify);
        self
    }
    /// 安装初始任务图，恢复的任务图优先。
    pub fn task_graph(mut self, graph: TaskGraph) -> Self {
        if !self.app.world().has_resource::<TaskGraph>() {
            self.app.insert_resource(graph);
        }
        self
    }
    /// 绑定共享队列，替代本地任务图驱动。
    #[cfg(feature = "cluster")]
    pub fn cluster(
        mut self,
        leader: crate::agent_cluster::Coordinator,
        run: &str,
        interval: std::time::Duration,
    ) -> SysResult<Self> {
        let driver = crate::agent_cluster::ClusterDriver::new(&self.app, leader, run, interval)?;
        self.graph = Some(SystemSpec::new("graph", driver));
        Ok(self.task_graph(TaskGraph::default()))
    }
    /// 在知识准备之前运行宿主系统，例如技能订阅或自动发现。
    pub fn before(mut self, spec: SystemSpec) -> Self {
        self.before.push(spec);
        self
    }
    /// 在团队交换之后、持久化之前运行宿主系统。
    pub fn after(mut self, spec: SystemSpec) -> Self {
        self.after.push(spec);
        self
    }
    /// 将检查点安装在帧末，同时保护有副作用的调用。
    #[cfg(feature = "persist")]
    pub fn checkpoint(mut self, cp: RuntimeCheckpoint) -> Self {
        self.checkpoint = Some(cp);
        self
    }
    /// 完成装配，返回可执行的运行时。
    pub async fn build(mut self) -> SysResult<AgentRuntime> {
        let app = &mut self.app;
        if let Some(spec) = self.graph {
            app.add_system(spec);
        } else if self.agenda.is_some() || app.world().has_resource::<TaskGraph>() {
            app.add_system(SystemSpec::new("graph", GraphDriver));
        }
        if let Some(spec) = self.routing {
            app.add_system(spec);
        }
        for spec in self.before {
            app.add_system(spec);
        }
        app.add_system(SystemSpec::new("react", self.react));
        app.add(self.learning).await?;
        for spec in self.critics.into_iter().chain(self.evaluators) {
            app.add_system(spec);
        }
        if let Some(team) = self.team {
            app.add_system(SystemSpec::new("formation", team))
                .add_system(SystemSpec::new("exchange", TeamSystem));
        }
        if let Some(verify) = self.agenda {
            app.add_system(SystemSpec::new("verify", verify));
            if app.world().has_resource::<Agenda>() {
                app.add_system(SystemSpec::new("agenda", AgendaDriver));
            }
        }
        for spec in self.after {
            app.add_system(spec);
        }
        #[cfg(feature = "persist")]
        if let Some(cp) = self.checkpoint {
            app.add_system(SystemSpec::new("checkpoint", cp));
        }
        Ok(AgentRuntime { app: self.app })
    }
}
