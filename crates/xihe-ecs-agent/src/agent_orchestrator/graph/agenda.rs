//! 跨帧目标队列。目标之间按依赖和优先级串行切换，单个目标内部复用并行任务图。
use super::*;

/// 一个长期目标的状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum GoalState {
    /// 等待前置目标或可用执行槽。
    Pending,
    /// 持有当前任务图。
    Running,
    /// 独立验收结果。
    Done(Result<(), String>),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Item {
    goal: SubGoal,
    after: Vec<u64>,
    priority: i32,
    revisions: usize,
    state: GoalState,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Rule {
    worker: String,
    goal: SubGoal,
    priority: i32,
    remaining: usize,
    consumed: std::collections::BTreeSet<u64>,
}

/// 保存在世界和检查点中的有界目标队列。序号不复用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agenda {
    next: u64,
    active: Option<u64>,
    items: BTreeMap<u64, Item>,
    rules: Vec<Rule>,
    capacity: usize,
    #[serde(skip)]
    names: crate::agent::names::Names,
}
impl Default for Agenda {
    fn default() -> Self {
        Self::new(64)
    }
}
impl Agenda {
    /// 容量包括可供依赖的已完成目标。
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            names: Default::default(),
            active: None,
            next: 0,
            items: BTreeMap::new(),
            rules: Vec::new(),
        }
    }
    /// 仅接受已有目标为前置依赖，从而禁止循环。
    pub fn enqueue(&mut self, goal: Goal, priority: i32, after: &[u64]) -> Option<u64> {
        if goal.first.target.trim().is_empty()
            || goal.first.request.trim().is_empty()
            || after.iter().any(|id| !self.items.contains_key(id))
        {
            return None;
        }
        while self.items.len() >= self.capacity {
            let old =
                self.items
                    .iter()
                    .find(|(id, item)| {
                        matches!(item.state, GoalState::Done(_))
                            && !after.contains(id)
                            && !self.items.values().any(|i| {
                                matches!(i.state, GoalState::Pending) && i.after.contains(id)
                            })
                    })?
                    .0
                    .to_owned();
            self.items.remove(&old);
        }
        self.next = self.next.checked_add(1)?;
        self.items.insert(
            self.next,
            Item {
                goal: goal.first,
                after: after.to_vec(),
                priority,
                revisions: goal.revisions,
                state: GoalState::Pending,
            },
        );
        Some(self.next)
    }
    /// 收到新的负反馈时自动生成宿主授权的补救目标。每条规则有独立上限。
    pub fn on_rejection(&mut self, worker: &str, goal: SubGoal, priority: i32, limit: usize) {
        self.rules.push(Rule {
            worker: worker.to_owned(),
            goal,
            priority,
            remaining: limit,
            consumed: Default::default(),
        });
    }
    /// 调整等待中目标的优先级，数字越大越优先。
    pub fn reprioritize(&mut self, id: u64, priority: i32) -> bool {
        let Some(item) = self
            .items
            .get_mut(&id)
            .filter(|i| i.state == GoalState::Pending)
        else {
            return false;
        };
        item.priority = priority;
        true
    }
    /// 查询保留的目标。
    pub fn state(&self, id: u64) -> Option<&GoalState> {
        self.items.get(&id).map(|i| &i.state)
    }
    /// 当前目标编号。
    pub fn active(&self) -> Option<u64> {
        self.active
    }
    /// 等待中的目标数量。
    pub fn pending(&self) -> usize {
        self.items
            .values()
            .filter(|i| i.state == GoalState::Pending)
            .count()
    }
    fn discover(&mut self, world: &World) {
        if self.rules.iter().all(|r| r.remaining == 0) {
            return;
        }
        self.names.refresh(world);
        for n in 0..self.rules.len() {
            let rule = &mut self.rules[n];
            if rule.remaining == 0 || self.names.duplicates.contains(&rule.worker) {
                continue;
            }
            let Some(l) = self
                .names
                .by_name
                .get(&rule.worker)
                .and_then(|id| world.get::<crate::Learning>(*id))
            else {
                continue;
            };
            let records = l.experiences();
            rule.consumed
                .retain(|id| records.front().is_some_and(|r| r.id <= *id));
            let pending: Vec<_> = records
                .iter()
                .filter(|e| {
                    !rule.consumed.contains(&e.id)
                        && matches!(
                            e.feedback,
                            Some(crate::Feedback::Rejected | crate::Feedback::Correct(_))
                        )
                })
                .take(rule.remaining)
                .map(|e| e.id)
                .collect();
            for id in pending {
                let rule = &self.rules[n];
                let goal = Goal {
                    first: rule.goal.clone(),
                    revisions: 0,
                };
                if self.enqueue(goal, rule.priority, &[]).is_none() {
                    break;
                }
                self.rules[n].consumed.insert(id);
                self.rules[n].remaining -= 1;
            }
        }
    }
    fn drive(&mut self, world: &mut World) -> SysResult {
        self.discover(world);
        let graph = world
            .resource::<TaskGraph>()
            .ok_or_else(|| invalid("install TaskGraph before AgendaDriver"))?;
        let mut run = graph.cluster_run.clone();
        if let Some(id) = self.active {
            let p = graph
                .progress
                .as_ref()
                .filter(|p| p.agenda_id == Some(id))
                .ok_or_else(|| invalid("agenda lost its task graph"))?;
            let Some(result) = p.outcome() else {
                return Ok(());
            };
            self.items
                .get_mut(&id)
                .ok_or_else(|| invalid("missing active goal"))?
                .state = GoalState::Done(result.clone());
            self.active = None;
        } else if !graph.nodes.is_empty()
            && graph
                .progress
                .as_ref()
                .is_none_or(|p| p.agenda_id.is_none() || p.outcome().is_none())
        {
            return Err(invalid("agenda cannot replace an unrelated graph"));
        }
        loop {
            let failed: Vec<_> = self
                .items
                .iter()
                .filter(|(_, i)| {
                    i.state == GoalState::Pending
                        && i.after
                            .iter()
                            .any(|d| matches!(self.state(*d), Some(GoalState::Done(Err(_)))))
                })
                .map(|(&id, _)| id)
                .collect();
            if !failed.is_empty() {
                for id in failed {
                    self.items.get_mut(&id).unwrap().state =
                        GoalState::Done(Err("prerequisite failed".into()));
                }
                continue;
            }
            let Some((&id, item)) = self
                .items
                .iter()
                .filter(|(_, i)| {
                    i.state == GoalState::Pending
                        && i.after
                            .iter()
                            .all(|d| matches!(self.state(*d), Some(GoalState::Done(Ok(())))))
                })
                .max_by_key(|(id, i)| (i.priority, std::cmp::Reverse(**id)))
            else {
                break;
            };
            let planned = Goal {
                first: item.goal.clone(),
                revisions: item.revisions,
            }
            .plan(world);
            let item = self.items.get_mut(&id).unwrap();
            match planned {
                Err(e) => item.state = GoalState::Done(Err(e.to_string())),
                Ok(mut graph) => {
                    graph.cluster_run = run.take();
                    graph.progress.as_mut().unwrap().agenda_id = Some(id);
                    *world.resource_mut::<TaskGraph>().unwrap() = graph;
                    self.active = Some(id);
                    item.state = GoalState::Running;
                    Work::ensure(world).begin_owned("task_graph", "task_graph");
                    break;
                }
            }
        }
        Ok(())
    }
}

/// 在 GraphDriver、GoalDriver 和经验收集之后安装，初始资源为 Agenda 与空 TaskGraph。
pub struct AgendaDriver;
#[async_trait]
impl System for AgendaDriver {
    fn name(&self) -> &str {
        "agenda"
    }
    fn access(&self) -> Access {
        Access::tracked_component::<ReactAgent>()
            .and_write_resource::<Agenda>()
            .and_write_resource::<TaskGraph>()
            .and_write_resource::<Work>()
            .and_read_component::<WorkerProfile>()
            .and_read_component::<crate::Learning>()
    }
    async fn run(&mut self, ctx: SystemContext) -> SysResult {
        ctx.world
            .with_existing(&self.access(), |world| {
                let Some(slot) = world.resource_mut::<Agenda>() else {
                    return Ok(());
                };
                let mut agenda = std::mem::take(slot);
                let result = agenda.drive(world);
                *world.resource_mut::<Agenda>().unwrap() = agenda;
                result
            })
            .await
    }
}
