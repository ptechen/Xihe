//! 每轮先回收终态，再按依赖和优先级派发。
use super::*;

trait RetryPolicy {
    fn retry_or_fallback(&mut self, assigned: Option<Entity>, agents: &HashMap<String, Entity>);
}

impl RetryPolicy for GraphTask {
    fn retry_or_fallback(&mut self, assigned: Option<Entity>, agents: &HashMap<String, Entity>) {
        // 同名实体已被其他任务占用时不能覆盖它，转入备用工作者或保留失败。
        let can_retry = match &self.parent {
            Some(parent) => agents.contains_key(parent) && !agents.contains_key(&self.worker),
            None => assigned.is_some(),
        };
        if self.retries > 0 && can_retry {
            self.retries -= 1;
            self.attempt += 1;
            self.state = TaskState::Waiting;
        } else {
            self.use_fallback(agents);
        }
    }
}

impl TaskGraph {
    fn collect_finished(
        &mut self,
        world: &mut World,
        agents: &mut HashMap<String, Entity>,
        frontier: &Frontier,
    ) -> (usize, bool) {
        let mut children = 0;
        let mut wake = false;
        for id in frontier.active.values() {
            let task = self.nodes.get_mut(id).expect("indexed node");
            if task.state != TaskState::Running {
                continue;
            }
            if task.remote.is_some() {
                continue;
            }
            let assignment = task.assigned_worker(world);
            let assigned = assignment.map(|(entity, _)| entity);
            let worker = assignment.map(|(_, agent)| agent);
            let cancelled = worker.is_some_and(ReactAgent::host_cancelled);
            let interrupted =
                task.effect_pending.get() || worker.is_some_and(ReactAgent::interrupted_effect);
            task.state = match worker {
                None if interrupted => {
                    TaskState::Failed("worker disappeared during an interrupted write".into())
                }
                None => TaskState::Failed("worker disappeared".into()),
                Some(worker) => match worker.status() {
                    AgentStatus::Finished => {
                        if self
                            .progress
                            .as_ref()
                            .is_some_and(|p| p.current().target == task.id)
                        {
                            task.receipt = Some((worker.spend(), worker.elapsed()));
                        }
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
            if (interrupted || cancelled || task.assignment_lost)
                && let Some(goal) = &mut self.goal
            {
                goal.block_retries();
            }
            task.assigned = None;
            task.assigned_task = None;
            task.assignment_lost = false;
            task.effect_pending.set(false);
            if task.parent.is_some()
                && let Some(entity) = assigned
            {
                agents.remove(&task.worker);
                world.despawn(entity);
            }
            if !interrupted && !cancelled && matches!(task.state, TaskState::Failed(_)) {
                task.retry_or_fallback(assigned, agents);
            }
        }
        (children, wake)
    }

    pub(super) fn advance(
        &mut self,
        world: &mut World,
        id_scope: u64,
        owners: &HashMap<Entity, u64>,
        agents: &mut HashMap<String, Entity>,
        renamed: bool,
    ) -> SysResult<bool> {
        if self.progress().is_some_and(|p| p.outcome().is_some()) {
            return Ok(false);
        }
        if self.frontier.is_none() {
            self.frontier = Some(Frontier::build(self.order()?, &self.nodes));
        }
        if self.goal.is_some() {
            let changed = if world.tracks_component::<WorkerProfile>() {
                world.changed_shards::<WorkerProfile>(&mut self.profiles, |_, _| {}) != 0
            } else {
                self.profiles = Default::default();
                true
            };
            if renamed || changed || !self.preflight {
                self.check_offers(world, agents);
            }
        }
        // 新节点首次分派前统一预检。运行期间工作者离开只影响相关节点。
        if !self.preflight {
            let reserved: HashSet<_> = self
                .nodes
                .values()
                .filter(|node| node.parent.is_some())
                .map(|node| node.worker.as_str())
                .collect();
            for task in self.nodes.values().filter(|task| {
                task.state == TaskState::Waiting && !task.checked && task.remote.is_none()
            }) {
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
            self.preflight = true;
        }
        // 先回收已完成的子任务，再分派；审批挂起本身不消耗帧预算。
        let mut frontier = match self.frontier.take() {
            Some(f) => f,
            None => Frontier::build(self.order()?, &self.nodes),
        };
        let (mut children, mut wake) = self.collect_finished(world, agents, &frontier);
        let mut inspect = std::mem::take(&mut frontier.active);
        let mut ready = Vec::new();
        while let Some((rank, key)) = inspect.pop_first() {
            let id = &key;
            let node = &self.nodes[id];
            if node.state == TaskState::Running {
                frontier.active.insert(rank, key);
                continue;
            }
            if node.state != TaskState::Waiting {
                inspect.extend(frontier.downstream.get(id).into_iter().flatten().cloned());
                continue;
            }
            if let Some(dep) = self.failed_dependency(node) {
                let reason = format!("dependency {dep} failed");
                self.nodes.get_mut(id).unwrap().state = TaskState::Failed(reason);
                inspect.extend(frontier.downstream.get(id).into_iter().flatten().cloned());
            } else if self.dependencies_finished(node) {
                let unavailable = match &node.parent {
                    Some(parent) => {
                        !agents.contains_key(parent) || agents.contains_key(&node.worker)
                    }
                    None => !agents.contains_key(&node.worker),
                };
                if unavailable && node.remote.is_none() {
                    let node = self.nodes.get_mut(id).unwrap();
                    node.state = TaskState::Failed("worker unavailable".into());
                    node.use_fallback(agents);
                    if node.state != TaskState::Waiting {
                        inspect.extend(frontier.downstream.get(id).into_iter().flatten().cloned());
                        continue;
                    }
                }
                frontier.active.insert(rank, key.clone());
                ready.push(key);
            }
        }
        self.frontier = Some(frontier);
        // 目标失效后只收取在途结果。新计划的工作者可能位于其他分片，留到下一帧分派。
        if self.failed_goal().is_some() {
            ready.clear();
            wake |= self.replan(world);
        }
        ready.sort_by(|a, b| {
            self.nodes[b]
                .priority
                .cmp(&self.nodes[a].priority)
                .then(a.cmp(b))
        });
        for id in &ready {
            let node = &self.nodes[id];
            let mut question = node.question.clone();
            for dep in &node.dependencies {
                if let TaskState::Finished(answer) = &self.nodes[dep].state {
                    question.push_str(&format!("\n[{dep}] {answer}"));
                }
            }
            if node.remote.is_some() {
                let node = self.nodes.get_mut(id).unwrap();
                let remote = node.remote.as_mut().unwrap();
                remote.prompt = Some(question);
                remote.dispatched = false;
                node.state = TaskState::Running;
                wake = true;
                continue;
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
                let child = parent.child(&worker);
                let entity = world.spawn_with((child,));
                agents.insert(worker.clone(), entity);
                children += 1;
                entity
            } else {
                *agents
                    .get(&worker)
                    .ok_or_else(|| invalid(format!("unknown worker {worker}")))?
            };
            let agent = world.get::<ReactAgent>(entity).expect("indexed worker");
            if owners.get(&entity).is_some_and(|owner| *owner != id_scope) {
                wake |= !matches!(
                    agent.status(),
                    AgentStatus::Working | AgentStatus::AwaitingApproval
                );
                continue;
            }
            if matches!(
                agent.status(),
                AgentStatus::Working | AgentStatus::AwaitingApproval
            ) {
                wake |= agent.awaits_model() || agent.has_decision();
                continue;
            }
            // 首次实际分派时编号。复用已借用的 Work 列，常驻任务无需结构写锁。
            let run = *self.run_id.get_or_insert_with(|| {
                let work = Work::ensure(world);
                let run = work.next_run;
                work.next_run += 1;
                run
            });
            let agent = world.get_mut::<ReactAgent>(entity).expect("indexed worker");
            agent.push_question(question);
            let task = self.nodes.get_mut(id).unwrap();
            task.assigned = Some(entity);
            task.assigned_task = Some(agent.task_id());
            agent.assign_graph_node(&task.id, run, task.attempt, task.parent.is_some());
            task.state = TaskState::Running;
            wake = true;
            if let Some(observer) = world.resource_mut::<Observer>() {
                observer.note("task_graph", format!("{id} assigned to {worker}"));
            }
        }
        Ok(wake)
    }
}
