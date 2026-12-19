//! 从宿主给出的能力及前置条件构造任务图。代价相同时按工作者名称稳定选择。
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Offer {
    cost: u32,
    needs: Vec<String>,
    instruction: String,
}

/// 附加到常驻 ReactAgent 的能力。声明只用于路由，不能授予工具访问权。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkerProfile {
    offers: BTreeMap<String, Offer>,
}

impl WorkerProfile {
    /// 一个能力在本工作者上的成本、前置能力和具体指令。成本最小为一。
    pub fn offer(
        mut self,
        capability: impl Into<String>,
        cost: u32,
        needs: &[&str],
        instruction: impl Into<String>,
    ) -> Self {
        self.offers.insert(
            capability.into(),
            Offer {
                cost: cost.max(1),
                needs: needs.iter().map(|s| s.to_string()).collect(),
                instruction: instruction.into(),
            },
        );
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Goal {
    target: String,
    request: String,
    remaining: usize,
    round: usize,
    excluded: BTreeSet<(String, String)>,
    selected: BTreeMap<String, Offer>,
}

impl TaskGraph {
    /// 根据当前实体构造依赖图。每个能力只执行一次，共享上游输出。
    /// 只有可安全重复的工作才应指定正数重规划预算。
    pub fn plan(
        world: &World,
        target: impl Into<String>,
        request: impl Into<String>,
        replans: usize,
    ) -> SysResult<Self> {
        let goal = Goal {
            target: target.into(),
            request: request.into(),
            remaining: replans,
            round: 0,
            excluded: BTreeSet::new(),
            selected: BTreeMap::new(),
        };
        goal.solve(world, &Self::default())
    }

    /// 查看目标或子任务当前使用的工作者。
    pub fn worker(&self, id: &str) -> Option<&str> {
        self.nodes.get(id).map(|n| n.worker.as_str())
    }

    /// 此图已经实际切换计划的次数。
    pub fn replans(&self) -> usize {
        self.goal.as_ref().map_or(0, |g| g.round)
    }

    pub(super) fn check_offers(&mut self, world: &World, agents: &HashMap<String, Entity>) {
        let Some(goal) = self.goal.as_ref() else {
            return;
        };
        for task in self
            .nodes
            .values_mut()
            .filter(|t| t.state == TaskState::Waiting)
        {
            let offer = agents
                .get(&task.worker)
                .and_then(|&id| world.get::<WorkerProfile>(id))
                .and_then(|profile| profile.offers.get(&task.id));
            if offer.is_none() || offer != goal.selected.get(&task.id) {
                task.state = TaskState::Failed("worker capability changed".into());
            }
        }
    }

    pub(super) fn failed_goal(&self) -> Option<&Goal> {
        self.goal
            .as_ref()
            .filter(|goal| matches!(self.state(&goal.target), Some(TaskState::Failed(_))))
    }

    pub(super) fn replan(&mut self, world: &World) -> bool {
        let Some(goal) = self.failed_goal() else {
            return false;
        };
        if goal.remaining == 0 || self.nodes.values().any(|n| n.state == TaskState::Running) {
            return false;
        }
        let mut goal = goal.clone();
        for node in self.nodes.values() {
            if matches!(node.state, TaskState::Failed(_)) && self.failed_dependency(node).is_none()
            {
                goal.excluded.insert((node.id.clone(), node.worker.clone()));
            }
        }
        goal.remaining -= 1;
        goal.round += 1;
        if let Ok(next) = goal.solve(world, self) {
            *self = next;
            return true;
        }
        false
    }
}

impl Goal {
    pub(super) fn block_retries(&mut self) {
        self.remaining = 0;
    }

    fn solve(mut self, world: &World, previous: &TaskGraph) -> SysResult<TaskGraph> {
        let mut offers = Vec::new();
        let mut names = HashSet::new();
        for (id, agent) in world.query::<(Entity, &ReactAgent)>() {
            if !names.insert(agent.name()) {
                return Err(invalid("duplicate agent names"));
            }
            let Some(profile) = world.get::<WorkerProfile>(id) else {
                continue;
            };
            for (cap, offer) in &profile.offers {
                if cap.trim().is_empty()
                    || offer.needs.iter().collect::<HashSet<_>>().len() != offer.needs.len()
                {
                    return Err(invalid("invalid capability or repeated prerequisite"));
                }
                if !self
                    .excluded
                    .contains(&(cap.clone(), agent.name().to_owned()))
                {
                    offers.push((cap.as_str(), agent.name(), offer));
                }
            }
        }
        // 正成本使已选路径上的代价严格递减。只含环且没有可行入口的目标无法求解。
        let mut best: BTreeMap<&str, (u64, &str, &Offer)> = BTreeMap::new();
        let completed = |cap: &str| matches!(previous.state(cap), Some(TaskState::Finished(_)));
        for _ in 0..offers.len() {
            let mut changed = false;
            for &(cap, worker, offer) in &offers {
                if completed(cap) {
                    continue;
                }
                let Some(cost) = offer
                    .needs
                    .iter()
                    .try_fold(u64::from(offer.cost), |sum, dep| {
                        if completed(dep) {
                            Some(sum)
                        } else {
                            sum.checked_add(best.get(dep.as_str())?.0)
                        }
                    })
                else {
                    continue;
                };
                if best
                    .get(cap)
                    .is_none_or(|&(old, name, _)| (cost, worker) < (old, name))
                {
                    best.insert(cap, (cost, worker, offer));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut graph = TaskGraph::new(previous.max_children);
        graph.run_id = previous.run_id;
        for (id, node) in &previous.nodes {
            if completed(id) {
                graph.nodes.insert(id.clone(), node.clone());
            }
        }
        self.selected.clear();
        let mut todo = vec![self.target.clone()];
        while let Some(cap) = todo.pop() {
            if graph.nodes.contains_key(&cap) {
                continue;
            }
            let &(_, worker, offer) = best
                .get(cap.as_str())
                .ok_or_else(|| invalid(format!("no feasible plan for {cap}")))?;
            let mut task = GraphTask::new(
                &cap,
                worker,
                format!("{}\n{}", offer.instruction, self.request),
            );
            task.attempt = self.round;
            task.dependencies.clone_from(&offer.needs);
            todo.extend(offer.needs.iter().cloned());
            graph.add(task)?;
            self.selected.insert(cap, offer.clone());
        }
        graph.validate()?;
        graph.goal = Some(self);
        Ok(graph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_write_blocks_replanning_even_with_an_alternative() {
        let mut world = World::new();
        let [first, second] = ["a", "b"].map(|worker| {
            world.spawn_with((
                ReactAgent::new(worker, ""),
                WorkerProfile::default().offer("goal", 1, &[], "write"),
            ))
        });
        let mut graph = TaskGraph::plan(&world, "goal", "work", 2).unwrap();
        graph.tick(&mut world).unwrap();
        assert_eq!(graph.state("goal"), Some(&TaskState::Running));
        graph.nodes["goal"].effect_pending.set(true);
        world
            .get_mut::<ReactAgent>(first)
            .unwrap()
            .fail_with("interrupted");
        graph.tick(&mut world).unwrap();
        assert!(matches!(graph.state("goal"), Some(TaskState::Failed(_))));
        assert_eq!(graph.replans(), 0);
        assert_eq!(
            world.get::<ReactAgent>(second).unwrap().status(),
            AgentStatus::Idle
        );
    }
}
