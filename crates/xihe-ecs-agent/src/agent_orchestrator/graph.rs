//! 分派时按名字定位工作者，跟踪与回收时核对带世代的实体句柄。
//! GraphDriver 放在 React 之前或之后均可，状态保存在 World 的 TaskGraph 中。

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

fn invalid(reason: impl Into<String>) -> SystemError {
    SystemError::new("task_graph", reason)
}

/// 节点状态。依赖失败会阻止下游执行。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    /// 等待依赖或空闲工作者。
    Waiting,
    /// 已分派，可能正在等待人工审批。
    Running,
    /// 结果交给下游。
    Finished(String),
    /// 保存失败原因。
    Failed(String),
}

/// 一个节点仅向一个工作者分派。重试默认关闭。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GraphTask {
    id: String,
    worker: String,
    #[serde(default)]
    assigned: Option<Entity>,
    #[serde(default)]
    assigned_task: Option<u64>,
    #[serde(default)]
    checked: bool,
    question: String,
    dependencies: Vec<String>,
    state: TaskState,
    priority: i32,
    parent: Option<String>,
    retries: usize,
    #[serde(default)]
    attempt: usize,
    fallback: Option<String>,
}

impl GraphTask {
    /// 使用已注册到世界的智能体。
    pub fn new(
        id: impl Into<String>,
        worker: impl Into<String>,
        question: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            worker: worker.into(),
            assigned: None,
            assigned_task: None,
            checked: false,
            question: question.into(),
            dependencies: vec![],
            state: TaskState::Waiting,
            priority: 0,
            parent: None,
            retries: 0,
            attempt: 0,
            fallback: None,
        }
    }

    fn assigned_worker<'w>(&self, world: &'w World) -> Option<(Entity, &'w ReactAgent)> {
        let entity = self.assigned?;
        let agent = world.get::<ReactAgent>(entity)?;
        (agent.name() == self.worker && self.assigned_task == Some(agent.task_id()))
            .then_some((entity, agent))
    }

    fn use_fallback(&mut self, agents: &HashMap<String, Entity>) {
        if let Some(other) = self.fallback.take()
            && other != self.worker
            && agents.contains_key(&other)
        {
            self.worker = other;
            self.parent = None;
            self.state = TaskState::Waiting;
        }
    }

    /// 就绪时动态创建独立会话，继承父级模型和权限，结束后回收。
    pub fn child(
        id: impl Into<String>,
        parent: impl Into<String>,
        question: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let mut task = Self::new(&id, format!("child/{id}"), question);
        task.parent = Some(parent.into());
        task
    }

    /// 等待此前置任务，结果按声明顺序追加到问题。
    #[must_use]
    pub fn after(mut self, id: impl Into<String>) -> Self {
        self.dependencies.push(id.into());
        self
    }

    /// 数值越大越优先；同优先级按节点 ID 排序。
    #[must_use]
    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// 允许额外重试次数。仅用于可安全重复执行的工作。
    #[must_use]
    pub fn retries(mut self, retries: usize) -> Self {
        self.retries = retries;
        self
    }

    /// 重试耗尽后交给另一个常驻工作者一次。
    #[must_use]
    pub fn fallback(mut self, worker: impl Into<String>) -> Self {
        self.fallback = Some(worker.into());
        self
    }
}

/// 每个 World 一张任务图。所有节点以稳定 ID 索引。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskGraph {
    nodes: BTreeMap<String, GraphTask>,
    max_children: usize,
}

impl Default for TaskGraph {
    fn default() -> Self {
        Self::new(8)
    }
}

impl TaskGraph {
    /// 限制同时存在的动态子智能体数，至少一个。
    pub fn new(max_children: usize) -> Self {
        Self {
            nodes: BTreeMap::new(),
            max_children: max_children.max(1),
        }
    }

    /// 按任意顺序添加节点，首次运行前须补全依赖。
    pub fn add(&mut self, task: GraphTask) -> SysResult<&mut Self> {
        if task.id.trim().is_empty() || self.nodes.contains_key(&task.id) {
            return Err(invalid(format!("empty or duplicate task ID: {}", task.id)));
        }
        self.nodes.insert(task.id.clone(), task);
        Ok(self)
    }

    /// 按 ID 查询进度和输出。
    pub fn state(&self, id: &str) -> Option<&TaskState> {
        self.nodes.get(id).map(|node| &node.state)
    }

    /// 检查缺失依赖、重复边和环。分派前完成，错误不会部分启动图。
    pub fn validate(&self) -> SysResult {
        self.order().map(|_| ())
    }

    fn order(&self) -> SysResult<Vec<String>> {
        let mut degree = HashMap::new();
        let mut edges = HashMap::<&str, Vec<&str>>::new();
        let mut ready = VecDeque::new();
        for (id, node) in &self.nodes {
            let mut seen = HashSet::new();
            if node.worker.is_empty() || node.id != *id || self.max_children == 0 {
                return Err(invalid(format!("invalid task {id}")));
            }
            for dep in &node.dependencies {
                if !self.nodes.contains_key(dep) || !seen.insert(dep) {
                    return Err(invalid(format!(
                        "missing or duplicate dependency {dep} of {id}"
                    )));
                }
                edges.entry(dep).or_default().push(id);
            }
            degree.insert(id.as_str(), seen.len());
            if seen.is_empty() {
                ready.push_back(id.as_str());
            }
        }
        let mut order = Vec::new();
        while let Some(id) = ready.pop_front() {
            order.push(id.to_owned());
            for &target in edges.get(id).into_iter().flatten() {
                let d = degree.get_mut(target).expect("indexed task");
                *d -= 1;
                if *d == 0 {
                    ready.push_back(target);
                }
            }
        }
        if order.len() != self.nodes.len() {
            return Err(invalid("cyclic dependencies"));
        }
        Ok(order)
    }

    #[cfg(feature = "persist")]
    pub(crate) fn remap_workers(
        &mut self,
        world: &World,
        ids: &HashMap<Entity, Entity>,
        saved_tasks: &HashMap<Entity, u64>,
    ) {
        for node in self.nodes.values_mut() {
            if node.state != TaskState::Running {
                continue;
            }
            let (Some(old), Some(old_task)) = (node.assigned.take(), node.assigned_task.take())
            else {
                // 旧检查点缺少身份信息，无法判断上一次写操作是否已执行。
                node.state = TaskState::Failed("unverified assignment in checkpoint".into());
                continue;
            };
            // 同一个槽位可能在保存前就已开始新任务。不能把过期分派重新绑定到它。
            if saved_tasks.get(&old) != Some(&old_task) {
                continue;
            }
            if let Some(&entity) = ids.get(&old)
                && let Some(agent) = world.get::<ReactAgent>(entity)
                && agent.name() == node.worker
            {
                node.assigned = Some(entity);
                node.assigned_task = Some(agent.task_id());
                if agent.interrupted_effect() {
                    node.retries = 0;
                    node.fallback = None;
                }
            }
        }
    }

    fn needs_structure(&self, world: &World) -> bool {
        let mut running = 0;
        let mut waiting = false;
        for task in self.nodes.values().filter(|task| task.parent.is_some()) {
            match task.state {
                TaskState::Waiting => waiting = true,
                TaskState::Running => {
                    if !task.assigned_worker(world).is_some_and(|(_, agent)| {
                        matches!(
                            agent.status(),
                            AgentStatus::Working | AgentStatus::AwaitingApproval
                        )
                    }) {
                        return true;
                    }
                    running += 1;
                }
                _ => {}
            }
        }
        waiting && running < self.max_children
    }

    fn tick(&mut self, world: &mut World) -> SysResult {
        let order = self.order()?;
        let mut agents = HashMap::new();
        for (agent, entity) in world.query::<(&ReactAgent, Entity)>() {
            if agents.insert(agent.name().to_owned(), entity).is_some() {
                return Err(invalid("duplicate agent names"));
            }
        }
        // 新节点首次分派前统一预检。运行期间工作者离开只影响相关节点。
        let reserved: HashSet<_> = self
            .nodes
            .values()
            .filter(|node| node.parent.is_some())
            .map(|node| node.worker.as_str())
            .collect();
        for task in self
            .nodes
            .values()
            .filter(|task| task.state == TaskState::Waiting && !task.checked)
        {
            if task.parent.is_some() && agents.contains_key(&task.worker) {
                return Err(invalid(format!(
                    "child name already in use: {}",
                    task.worker
                )));
            }
            let permanent = task.parent.as_ref().unwrap_or(&task.worker);
            for name in std::iter::once(permanent).chain(task.fallback.iter()) {
                if reserved.contains(name.as_str()) || !agents.contains_key(name) {
                    return Err(invalid(format!("unknown or temporary worker {name}")));
                }
            }
        }
        for node in self.nodes.values_mut() {
            node.checked = true;
        }
        let mut children = 0;
        let mut wake = false;
        // 先回收已完成的子任务，再分派；审批挂起本身不消耗帧预算。
        for task in self
            .nodes
            .values_mut()
            .filter(|n| n.state == TaskState::Running)
        {
            let assignment = task.assigned_worker(world);
            let assigned = assignment.map(|(entity, _)| entity);
            let worker = assignment.map(|(_, agent)| agent);
            let interrupted = worker.is_some_and(ReactAgent::interrupted_effect);
            task.state = match worker {
                None => TaskState::Failed("worker disappeared".into()),
                Some(worker) => match worker.status() {
                    AgentStatus::Finished => {
                        TaskState::Finished(worker.answer().unwrap_or_default().into())
                    }
                    AgentStatus::Failed | AgentStatus::Idle => {
                        TaskState::Failed(worker.error().unwrap_or("worker inactive").into())
                    }
                    AgentStatus::Working | AgentStatus::AwaitingApproval => {
                        if task.parent.is_some() {
                            children += 1;
                        }
                        wake |= worker.awaits_model() || worker.has_decision();
                        continue;
                    }
                },
            };
            task.assigned = None;
            task.assigned_task = None;
            if task.parent.is_some()
                && let Some(entity) = assigned
            {
                agents.remove(&task.worker);
                world.despawn(entity);
            }
            if !interrupted && matches!(task.state, TaskState::Failed(_)) {
                // 同名实体已被其他任务占用时不能覆盖它，转入备用工作者或保留失败。
                let can_retry = match &task.parent {
                    Some(parent) => {
                        agents.contains_key(parent) && !agents.contains_key(&task.worker)
                    }
                    None => assigned.is_some(),
                };
                if task.retries > 0 && can_retry {
                    task.retries -= 1;
                    task.attempt += 1;
                    task.state = TaskState::Waiting;
                } else {
                    task.use_fallback(&agents);
                }
            }
        }
        let mut ready = Vec::new();
        for id in &order {
            let node = &self.nodes[id];
            if node.state != TaskState::Waiting {
                continue;
            }
            if let Some(dep) = node
                .dependencies
                .iter()
                .find(|d| matches!(self.nodes[*d].state, TaskState::Failed(_)))
            {
                let reason = format!("dependency {dep} failed");
                self.nodes.get_mut(id).unwrap().state = TaskState::Failed(reason);
            } else if node
                .dependencies
                .iter()
                .all(|d| matches!(self.nodes[d].state, TaskState::Finished(_)))
            {
                let unavailable = match &node.parent {
                    Some(parent) => {
                        !agents.contains_key(parent) || agents.contains_key(&node.worker)
                    }
                    None => !agents.contains_key(&node.worker),
                };
                if unavailable {
                    let node = self.nodes.get_mut(id).unwrap();
                    node.state = TaskState::Failed("worker unavailable".into());
                    node.use_fallback(&agents);
                    if node.state != TaskState::Waiting {
                        continue;
                    }
                }
                ready.push(id);
            }
        }
        ready.sort_by_key(|id| (std::cmp::Reverse(self.nodes[*id].priority), *id));
        for id in ready {
            let node = &self.nodes[id];
            let mut question = node.question.clone();
            for dep in &node.dependencies {
                if let TaskState::Finished(answer) = &self.nodes[dep].state {
                    question.push_str(&format!("\n[{dep}] {answer}"));
                }
            }
            let worker = node.worker.clone();
            let entity = if let Some(parent) = &node.parent {
                if children >= self.max_children {
                    continue;
                }
                if agents.contains_key(&worker) {
                    return Err(invalid(format!("child name already in use: {worker}")));
                }
                let parent = agents
                    .get(parent)
                    .and_then(|e| world.get::<ReactAgent>(*e))
                    .ok_or_else(|| invalid(format!("missing parent {parent}")))?;
                let child = parent.child(&worker).with_attempt(node.attempt);
                let entity = world.spawn_with((child,));
                agents.insert(worker.clone(), entity);
                children += 1;
                entity
            } else {
                *agents
                    .get(&worker)
                    .ok_or_else(|| invalid(format!("unknown worker {worker}")))?
            };
            let agent = world.get_mut::<ReactAgent>(entity).expect("indexed worker");
            if matches!(
                agent.status(),
                AgentStatus::Working | AgentStatus::AwaitingApproval
            ) {
                wake |= agent.awaits_model() || agent.has_decision();
                continue;
            }
            agent.push_question(question);
            let task = self.nodes.get_mut(id).unwrap();
            task.assigned = Some(entity);
            task.assigned_task = Some(agent.task_id());
            task.state = TaskState::Running;
            wake = true;
            if let Some(observer) = world.resource_mut::<Observer>() {
                observer.note("task_graph", format!("{id} assigned to {worker}"));
            }
        }
        Work::ensure(world).set_owned("task_graph", wake, "task_graph");
        Ok(())
    }
}

/// 将任务图作为普通系统接入调度器。
pub struct GraphDriver;

#[async_trait]
impl System for GraphDriver {
    fn name(&self) -> &str {
        "task_graph"
    }
    fn access(&self) -> Access {
        agent_events()
            .and_write_resource::<TaskGraph>()
            .and_write_resource::<Work>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        // 常驻智能体只需原地更新。子任务的分派和回收必须与图状态一起提交，
        // 保证同一阶段的后续系统立即可见，且取消等待不会留下半个任务。
        let result = ctx
            .world
            .with_existing(&self.access(), |world| {
                let Some(graph) = world.resource::<TaskGraph>() else {
                    return Some(Err(invalid("missing TaskGraph")));
                };
                if world.resource::<Work>().is_none() || graph.needs_structure(world) {
                    return None;
                }
                Some(run_graph(world))
            })
            .await;
        match result {
            Some(result) => result,
            None => ctx.with_world_mut(run_graph).await,
        }
    }
}

fn run_graph(world: &mut World) -> SysResult {
    let slot = world
        .resource_mut::<TaskGraph>()
        .ok_or_else(|| invalid("missing TaskGraph"))?;
    let mut graph = std::mem::take(slot);
    let result = graph.tick(world);
    *world
        .resource_mut::<TaskGraph>()
        .expect("graph slot retained") = graph;
    result
}
