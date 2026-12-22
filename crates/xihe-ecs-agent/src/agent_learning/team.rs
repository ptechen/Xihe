//! 一份注册表对应一个宿主信任域。只交换工具名和汇总票数。
#[cfg(test)]
use super::FeedbackReceiver;
#[cfg(test)]
use super::experience::ExperienceRecorder;
use super::{ExperienceId, Feedback, Learning, Skill};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

// 独立调用用实例身份。显式加入团队后，宿主注册名才可跨检查点恢复。
#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
enum Member {
    #[cfg_attr(feature = "persist", serde(skip))]
    Local(Arc<()>),
    Named(String),
}
impl PartialEq for Member {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => Arc::ptr_eq(a, b),
            (Self::Named(a), Self::Named(b)) => a == b,
            _ => false,
        }
    }
}

/// 一次验证中的接收者。按实例和任务序号隔离旧反馈。
#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
struct Transfer {
    recipient: Member,
    after: u64,
    vote: Option<bool>,
}

#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
struct Publication {
    version: u64,
    author: Member,
    skill: Skill,
    transfers: Vec<Transfer>,
}

/// 每个任务族独立保存的团队评测结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamReport {
    /// 发布版本。
    pub version: u64,
    /// 已发给多少不同实体。
    pub transfers: usize,
    /// 经本地验证启用的实体数。
    pub accepted: usize,
    /// 独立拒绝数。
    pub rejected: usize,
    /// 已达到团队验证阈值。
    pub verified: bool,
}

/// 同一团队的候选技能和可回退版本。接收者的学习策略始终独立。
#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct TeamLibrary {
    next: u64,
    quorum: usize,
    keep: usize,
    families: BTreeMap<String, VecDeque<Publication>>,
}

impl TeamLibrary {
    /// 达到 quorum 个独立通过或拒绝时，分别标记已验证或撤回。
    pub fn new(quorum: usize, keep: usize) -> Self {
        Self {
            next: 0,
            quorum: quorum.max(1),
            keep: keep.max(1),
            families: BTreeMap::new(),
        }
    }

    /// 发布本地已生效流程。重复发布不能清空当前投票。
    pub fn publish(&mut self, family: &str, author: &Learning) -> Option<u64> {
        self.publish_as(family, author, Member::Local(author.member.clone()))
    }
    fn publish_as(&mut self, family: &str, author: &Learning, member: Member) -> Option<u64> {
        let skill = &author.evolution().active()?.skill;
        if family.trim().is_empty() || family.len() > 128 {
            return None;
        }
        let history = self.families.entry(family.to_owned()).or_default();
        if history.back().is_some_and(|v| &v.skill == skill) {
            return None;
        }
        self.next = self.next.checked_add(1)?;
        history.push_back(Publication {
            version: self.next,
            author: member,
            skill: skill.clone(),
            transfers: Vec::new(),
        });
        while history.len() > self.keep {
            history.pop_front();
        }
        Some(self.next)
    }

    /// 发现当前版本。结果只描述技能，不携带提名者的授权或上下文。
    pub fn find(&self, family: &str) -> Option<&Skill> {
        Some(&self.families.get(family)?.back()?.skill)
    }

    /// 仅提名，不覆盖进行中的本地验证。
    pub fn offer_to(&mut self, family: &str, recipient: &mut Learning) -> bool {
        self.offer_as(family, Member::Local(recipient.member.clone()), recipient)
    }
    fn offer_as(&mut self, family: &str, member: Member, recipient: &mut Learning) -> bool {
        let Some(entry) = self.families.get_mut(family).and_then(|h| h.back_mut()) else {
            return false;
        };
        if entry.author == member
            || entry.transfers.iter().any(|t| t.recipient == member)
            || recipient.trial.is_some()
            || recipient.evolution().candidate().is_some()
            || !recipient.propose(entry.skill.clone())
        {
            return false;
        }
        entry.transfers.push(Transfer {
            recipient: member,
            after: recipient.started,
            vote: None,
        });
        true
    }

    /// 只计算接收者提名后的同流程证据，每个实体至多一票。拒绝达到阈值后停止传播。
    pub fn record(
        &mut self,
        family: &str,
        recipient: &Learning,
        key: ExperienceId,
    ) -> Option<TeamReport> {
        self.record_as(
            family,
            Member::Local(recipient.member.clone()),
            recipient,
            key,
        )
    }
    fn record_as(
        &mut self,
        family: &str,
        member: Member,
        recipient: &Learning,
        key: ExperienceId,
    ) -> Option<TeamReport> {
        let entry = self.families.get_mut(family)?.back_mut()?;
        let transfer = entry
            .transfers
            .iter_mut()
            .find(|t| t.vote.is_none() && t.recipient == member)?;
        let sample = recipient.experiences().iter().find(|e| {
            e.key() == key
                && !e.control
                && e.id > transfer.after
                && e.skill.as_ref() == Some(&entry.skill)
        })?;
        transfer.vote = Some(match sample.feedback? {
            Feedback::Accepted
                if recipient.canary_remaining() == 0
                    && recipient
                        .evolution()
                        .active()
                        .is_some_and(|s| s.skill == entry.skill) =>
            {
                true
            }
            Feedback::Rejected | Feedback::Correct(_) => false,
            _ => return None,
        });
        let report = self.report(family)?;
        if report.rejected >= self.quorum {
            self.rollback(family);
        }
        Some(report)
    }

    /// 当前传播及验证计数。
    pub fn report(&self, family: &str) -> Option<TeamReport> {
        let entry = self.families.get(family)?.back()?;
        let votes = |verdict| {
            entry
                .transfers
                .iter()
                .filter(|t| t.vote == Some(verdict))
                .count()
        };
        let accepted = votes(true);
        let rejected = votes(false);
        Some(TeamReport {
            version: entry.version,
            transfers: entry.transfers.len(),
            accepted,
            rejected,
            verified: accepted >= self.quorum && rejected < self.quorum,
        })
    }

    /// 恢复上一条团队发布。已经启动的本地任务不受影响。
    pub fn rollback(&mut self, family: &str) -> bool {
        self.families
            .get_mut(family)
            .and_then(|h| h.pop_back())
            .is_some()
    }
}

#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
struct Enrollment {
    #[cfg_attr(feature = "persist", serde(default))]
    suspended: bool,
    family: String,
    revision: Option<u64>,
    scored: std::collections::BTreeSet<u64>,
    // 迁移前最后启动的任务序号（含）及其角色，供进行中的任务和延迟反馈归因。
    #[cfg_attr(
        feature = "persist",
        serde(default, skip_serializing_if = "BTreeMap::is_empty")
    )]
    prior_families: BTreeMap<u64, String>,
    #[cfg_attr(feature = "persist", serde(default))]
    pending: Option<(u64, Skill)>,
}

impl Enrollment {
    // 迁移时仍在执行或等待验收的任务可以改变本地版本，但不能代替新角色的验证。
    fn can_publish(&self, learning: &Learning) -> bool {
        let Some((&through, _)) = self.prior_families.last_key_value() else {
            return true;
        };
        let Some(active) = learning.evolution.active() else {
            return true; // 撤销不需要任何新证据。
        };
        learning
            .records
            .iter()
            .rev()
            .take_while(|e| e.id > through)
            .any(|e| {
                !e.control
                    && e.feedback == Some(Feedback::Accepted)
                    && e.skill.as_ref() == Some(&active.skill)
            })
    }

    fn needs_publication_sync(&self, learning: &Learning) -> bool {
        learning.canary_remaining() == 0
            && self.revision != Some(learning.evolution.revision())
            // 版本变化时先清理旧发布。等待验证期间只在可以发布时唤醒其他成员。
            && (self.revision.is_some() || self.can_publish(learning))
    }
}

#[derive(Clone, Default)]
struct Changes {
    versions: [Option<Arc<()>>; crate::Shard::COUNT],
    cursors: [crate::ecs_core::storage::Cursor; crate::Shard::COUNT],
    roster: [BTreeMap<crate::Entity, String>; crate::Shard::COUNT],
    observed: BTreeMap<String, Arc<()>>,
    rebuild: bool,
    dirty: bool,
    pending: BTreeMap<String, crate::Entity>,
}
impl Changes {
    fn update(
        &mut self,
        world: &crate::World,
        changed: u16,
        touched: &[Option<Vec<crate::Entity>>],
    ) {
        if self.dirty {
            return;
        }
        let team = world.resource::<TeamExchange>().unwrap();
        for shard in crate::Shard::all().filter(|s| changed & s.bit() != 0) {
            let roster = &self.roster[shard.index()];
            let ids: Box<dyn Iterator<Item = &crate::Entity> + '_> = match &touched[shard.index()] {
                Some(ids) => Box::new(ids.iter()),
                None => Box::new(roster.keys()),
            };
            for id in ids {
                let Some(name) = roster.get(id) else { continue };
                let current = world.get::<Learning>(*id);
                let same = match (current, self.observed.get(name)) {
                    (None, None) => true,
                    (Some(l), Some(v)) => Arc::ptr_eq(v, &l.identity),
                    _ => false,
                };
                if same {
                    continue;
                }
                self.pending.insert(name.clone(), *id);
                // 只有潜在的发布、投票和撤回需要其他接收者参与。
                let e = &team.members[name];
                if let Some(l) = current {
                    let publishing = e.needs_publication_sync(l);
                    let voting = team
                        .library
                        .families
                        .get(&e.family)
                        .and_then(|h| h.back())
                        .is_some_and(|v| {
                            v.transfers.iter().any(|t| {
                                t.vote.is_none()
                                    && matches!(&t.recipient,Member::Named(n) if n==name)
                            })
                        });
                    if publishing || voting {
                        self.dirty = true;
                        return;
                    }
                }
            }
        }
    }
    fn write_mask(&self) -> u16 {
        use crate::Shard;
        if self.dirty {
            Shard::all()
                .filter(|s| !self.roster[s.index()].is_empty())
                .fold(0, |m, s| m | s.bit())
        } else {
            self.pending
                .values()
                .fold(0, |m, id| m | Shard::of(*id).bit())
        }
    }
    fn take_agents(&mut self) -> BTreeMap<String, crate::Entity> {
        if self.dirty {
            self.pending.clear();
            self.roster
                .iter()
                .flatten()
                .map(|(id, n)| (n.clone(), *id))
                .collect()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}
/// 显式注册的团队。名称是检查点中的稳定身份，不能在不同主体之间复用。
#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct TeamExchange {
    library: TeamLibrary,
    #[cfg_attr(feature = "persist", serde(skip))]
    names: crate::agent::names::Names,
    #[cfg_attr(feature = "persist", serde(skip))]
    changes: Changes,
    members: BTreeMap<String, Enrollment>,
    #[cfg_attr(feature = "persist", serde(default))]
    discovered: std::collections::BTreeSet<String>,
    #[cfg_attr(feature = "persist", serde(skip))]
    preferred: BTreeMap<String, String>,
    #[cfg_attr(feature = "persist", serde(skip))]
    formation: Arc<()>,
}

impl TeamExchange {
    /// 指定独立验证票数和每个任务族的历史长度。
    pub fn new(quorum: usize, keep: usize) -> Self {
        Self {
            library: TeamLibrary::new(quorum, keep),
            names: Default::default(),
            changes: Default::default(),
            members: BTreeMap::new(),
            discovered: Default::default(),
            preferred: Default::default(),
            formation: Arc::default(),
        }
    }
    /// 将唯一的工作者名绑定到一个任务族，同时作为 WorkerProfile 中的能力名。
    pub fn enroll(&mut self, name: &str, family: &str) -> bool {
        if name.trim().is_empty()
            || family.trim().is_empty()
            || family.len() > 128
            || self.members.contains_key(name)
        {
            return false;
        }
        self.changes.rebuild = true;
        Arc::make_mut(&mut self.formation);
        self.members.insert(
            name.to_owned(),
            Enrollment {
                suspended: false,
                family: family.to_owned(),
                revision: None,
                scored: Default::default(),
                prior_families: Default::default(),
                pending: None,
            },
        );
        true
    }
    /// 查看当前发布和团队验证进度。
    pub fn library(&self) -> &TeamLibrary {
        &self.library
    }

    fn sync(&mut self, world: &mut crate::World, agents: BTreeMap<String, crate::Entity>) {
        for (name, id) in &agents {
            let Some(l) = world.get::<Learning>(*id) else {
                continue;
            };
            let entry = self.members.get_mut(name).unwrap();
            if entry.needs_publication_sync(l) {
                let publish = entry.can_publish(l);
                let owner = Member::Named(name.clone());
                if let Some(history) = self.library.families.get_mut(&entry.family) {
                    history.retain(|p| {
                        p.author != owner
                            || (publish && l.evolution.active().is_some_and(|s| s.skill == p.skill))
                    });
                }
                entry.revision = publish.then_some(l.evolution.revision());
                if publish {
                    self.library.publish_as(&entry.family, l, owner);
                }
            }
        }
        for (name, id) in &agents {
            let Some(l) = world.get::<Learning>(*id) else {
                continue;
            };
            let entry = self.members.get_mut(name).unwrap();
            let family = &entry.family;
            if self
                .changes
                .observed
                .get(name)
                .is_some_and(|v| Arc::ptr_eq(v, &l.identity))
            {
                continue;
            }
            entry
                .scored
                .retain(|n| l.records.front().is_some_and(|e| e.id <= *n) && *n <= l.started);
            let first = l
                .records
                .front()
                .map(|e| e.id)
                .or_else(|| l.trial.as_ref().map(|_| l.started));
            // 最近一次迁移同时界定当前角色的验证窗口，即使旧记录已被淘汰也要保留。
            let latest = entry.prior_families.keys().next_back().copied();
            entry.prior_families.retain(|&end, _| {
                end <= l.started && (Some(end) == latest || first.is_some_and(|start| start <= end))
            });
            let mut scores = Vec::new();
            for e in &l.records {
                let Some(verdict) = e.feedback.filter(|v| !matches!(v, Feedback::Prefer(_))) else {
                    continue;
                };
                let prior = entry.prior_families.range(e.id..).next();
                if prior.is_none() {
                    self.library
                        .record_as(family, Member::Named(name.clone()), l, e.key());
                }
                if entry.scored.insert(e.id) {
                    let role = prior.map_or(family, |(_, role)| role);
                    scores.push((
                        role,
                        verdict == Feedback::Accepted,
                        e.spend.turns,
                        e.elapsed,
                    ));
                }
            }
            if !scores.is_empty()
                && let Some(profile) = world.get_mut::<crate::WorkerProfile>(*id)
            {
                for (role, ok, turns, elapsed) in scores {
                    profile.record(role, ok, u32::try_from(turns).unwrap_or(u32::MAX), elapsed);
                }
            }
        }
        for (name, id) in agents {
            let entry = self.members.get_mut(&name).unwrap();
            let family = &entry.family;
            let current = self.library.families.get(family).and_then(|h| h.back());
            if let Some((version, skill)) = &entry.pending {
                let still_pending = world
                    .get::<Learning>(id)
                    .and_then(|l| l.evolution.candidate())
                    .is_some_and(|c| c.skill == *skill);
                if !still_pending {
                    entry.pending = None;
                } else if current.is_none_or(|p| p.version != *version) {
                    if let Some(l) = world.get_mut::<Learning>(id) {
                        l.evolution
                            .dismiss_tested_candidate(&std::collections::HashSet::from([
                                skill.tools()
                            ]));
                        Arc::make_mut(&mut l.identity);
                        l.progress = None;
                    }
                    entry.pending = None;
                }
            }
            let member = Member::Named(name.clone());
            if let Some(p) = current
                && p.author != member
                && !p.transfers.iter().any(|t| t.recipient == member)
                && world.get::<Learning>(id).is_some_and(|l| {
                    l.trial.is_none()
                        && l.evolution.candidate().is_none()
                        && l.evolution.active().is_none_or(|a| a.skill != p.skill)
                })
            {
                let offer = (p.version, p.skill.clone());
                if let Some(l) = world.get_mut::<Learning>(id)
                    && self.library.offer_as(family, member, l)
                {
                    entry.pending = Some(offer);
                }
            }
            if let Some(l) = world.get::<Learning>(id) {
                self.changes.observed.insert(name, l.identity.clone());
            } else {
                self.changes.observed.remove(&name);
            }
        }
    }
}

/// 在 LearningSystem 之后自动传播已晋级策略并按独立反馈更新团队和能力评分。
pub struct TeamSystem;
#[async_trait::async_trait]
impl super::System for TeamSystem {
    fn name(&self) -> &str {
        "team_exchange"
    }
    fn access(&self) -> super::Access {
        super::Access::write_resource::<TeamExchange>()
            .and_read_component::<crate::ReactAgent>()
            .and_write_component::<Learning>()
            .and_write_component::<crate::WorkerProfile>()
    }
    async fn run(&mut self, ctx: super::SystemContext) -> super::SysResult {
        use crate::{Access, ReactAgent, Shard, WorkerProfile};
        let mut mask = 0u16;
        loop {
            let access = Shard::all().filter(|s| s.bit() & mask != 0).fold(
                Access::tracked_component::<ReactAgent>()
                    .and_tracked_component::<Learning>()
                    .and_write_resource::<TeamExchange>(),
                |a, s| {
                    a.and_write_shard::<Learning>(s)
                        .and_write_shard::<WorkerProfile>(s)
                },
            );
            let needed = ctx
                .world
                .with_existing(&access, |world| -> super::SysResult<u16> {
                    let Some(team) = world.resource_mut::<TeamExchange>() else {
                        return Ok(0);
                    };
                    let mut names = std::mem::take(&mut team.names);
                    let mut versions = std::mem::take(&mut team.changes.versions);
                    let mut cursors = std::mem::take(&mut team.changes.cursors);
                    let renamed = names.refresh(world);
                    let mut touched: [Option<Vec<_>>; Shard::COUNT] = Default::default();
                    let changed = world.changed_shards::<Learning>(&mut versions, |s, part| {
                        touched[s.index()] =
                            part.updates(&mut cursors[s.index()]).map(Iterator::collect);
                    });
                    let team = world.resource_mut::<TeamExchange>().unwrap();
                    team.names = names;
                    team.changes.versions = versions;
                    team.changes.cursors = cursors;
                    if renamed || team.changes.rebuild {
                        team.changes.rebuild = true;
                        team.changes.roster.iter_mut().for_each(BTreeMap::clear);
                        for (name, member) in &team.members {
                            if member.suspended {
                                continue;
                            }
                            if team.names.duplicates.contains(name) {
                                return Err(crate::ecs_schedule::SystemError::new(
                                    "team",
                                    "duplicate member name",
                                ));
                            }
                            if let Some(&id) = team.names.by_name.get(name) {
                                team.changes.roster[Shard::of(id).index()].insert(id, name.clone());
                            }
                        }
                        team.changes.rebuild = false;
                        team.changes.dirty = true;
                        team.changes.observed.clear();
                    }
                    let mut changes = std::mem::take(&mut team.changes);
                    changes.update(world, changed, &touched);
                    let needed = changes.write_mask();
                    let team = world.resource_mut::<TeamExchange>().unwrap();
                    team.changes = changes;
                    if needed & !mask != 0 {
                        return Ok(needed);
                    }
                    if needed == 0 {
                        return Ok(0);
                    }
                    let agents = team.changes.take_agents();
                    team.changes.dirty = false;
                    let mut team = std::mem::replace(team, TeamExchange::new(1, 1));
                    team.sync(world, agents);
                    *world.resource_mut::<TeamExchange>().unwrap() = team;
                    Ok(0)
                })
                .await?;
            if needed == 0 {
                return Ok(());
            }
            mask |= needed;
        }
    }
}

impl TeamExchange {
    /// 自动组队时当前综合代价最低的空闲成员。实际任务仍按依赖图和权限分派。
    pub fn preferred(&self, family: &str) -> Option<&str> {
        self.preferred.get(family).map(String::as_str)
    }
}

/// 在 TeamSystem 之前安装。只接纳在宿主指定的信任域内声明唯一匹配能力的学习实体。
pub struct TeamFormation {
    flexible: bool,
    families: std::collections::BTreeSet<String>,
    tokens: [Option<Arc<()>>; crate::Shard::COUNT],
    candidates: [Vec<crate::Entity>; crate::Shard::COUNT],
    cursors: [[crate::ecs_core::storage::Cursor; crate::Shard::COUNT]; 3],
    roles: [BTreeMap<crate::Entity, (String, String, Option<u64>)>; crate::Shard::COUNT],
    agents: [Option<Arc<()>>; crate::Shard::COUNT],
    learning: [Option<Arc<()>>; crate::Shard::COUNT],
    last: Option<Arc<()>>,
}
impl TeamFormation {
    /// 对可承担多种角色的实体，按当前负载、历史验收及报价自动选择最低成本角色。
    pub fn flexible(mut self) -> Self {
        self.flexible = true;
        self
    }
    /// 一个系统对应一个信任域。多种能力同时匹配的实体需要显式注册。
    pub fn new(families: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            flexible: false,
            families: families.into_iter().map(Into::into).collect(),
            tokens: Default::default(),
            candidates: Default::default(),
            roles: Default::default(),
            cursors: Default::default(),
            agents: Default::default(),
            learning: Default::default(),
            last: None,
        }
    }
}
#[async_trait::async_trait]
impl super::System for TeamFormation {
    fn name(&self) -> &str {
        "formation"
    }
    fn access(&self) -> super::Access {
        super::Access::tracked_component::<crate::WorkerProfile>()
            .and_tracked_component::<crate::ReactAgent>()
            .and_tracked_component::<Learning>()
            .and_write_resource::<TeamExchange>()
    }
    async fn run(&mut self, ctx: super::SystemContext) -> super::SysResult {
        ctx.world
            .with_existing(&self.access(), |w| {
                let mut full = 0;
                let mut touched: [std::collections::BTreeSet<crate::Entity>; crate::Shard::COUNT] =
                    Default::default();
                macro_rules! observe {
                    ($ty:ty, $tokens:ident, $pos:expr) => {{
                        let mut seen = 0;
                        let changed = w.changed_shards::<$ty>(&mut self.$tokens, |s, part| {
                            seen |= s.bit();
                            if let Some(ids) = part.updates(&mut self.cursors[$pos][s.index()]) {
                                touched[s.index()].extend(ids);
                            } else {
                                full |= s.bit();
                                if $pos == 0 {
                                    self.candidates[s.index()] = part.entities().collect();
                                }
                            }
                        });
                        full |= changed & !seen;
                        changed
                    }};
                }
                let dirty = observe!(crate::WorkerProfile, tokens, 0)
                    | observe!(crate::ReactAgent, agents, 1)
                    | observe!(Learning, learning, 2);
                let mut refresh = !w.resource::<TeamExchange>().is_some_and(|team| {
                    self.last
                        .as_ref()
                        .is_some_and(|v| Arc::ptr_eq(v, &team.formation))
                });
                for shard in crate::Shard::all().filter(|s| dirty & s.bit() != 0) {
                    let i = shard.index();
                    if self.tokens[i].is_none() {
                        self.candidates[i].clear();
                    }
                    if full & shard.bit() != 0 {
                        refresh |= !self.roles[i].is_empty();
                        self.roles[i].clear();
                        touched[i].extend(self.candidates[i].iter().copied());
                    }
                    for &id in &touched[i] {
                        let role = (|| {
                            let p = w.get::<crate::WorkerProfile>(id)?;
                            let a = w.get::<crate::ReactAgent>(id)?;
                            w.get::<Learning>(id)?;
                            let mut matches = self
                                .families
                                .iter()
                                .filter_map(|f| p.estimate(f).map(|cost| (f, cost)));
                            let selected = if self.flexible {
                                matches.min_by_key(|(_, cost)| *cost)
                            } else {
                                matches.next().filter(|_| matches.next().is_none())
                            };
                            if let Some((family, cost)) = selected {
                                let free = a.status().is_terminal()
                                    || a.status() == crate::AgentStatus::Idle;
                                return Some((
                                    a.name().to_owned(),
                                    family.clone(),
                                    free.then_some(cost),
                                ));
                            }
                            None
                        })();
                        if role.as_ref() != self.roles[i].get(&id) {
                            refresh = true;
                            if let Some(role) = role {
                                self.roles[i].insert(id, role);
                            } else {
                                self.roles[i].remove(&id);
                            }
                        }
                    }
                }
                if !refresh {
                    return Ok(());
                }
                self.last = None;
                let mut roster = BTreeMap::new();
                for (&id, (name, family, cost)) in self.roles.iter().flatten() {
                    if roster
                        .insert(name.clone(), (family.clone(), *cost, id))
                        .is_some()
                    {
                        return Err(crate::ecs_schedule::SystemError::new(
                            "formation",
                            "duplicate worker",
                        ));
                    }
                }
                let Some(team) = w.resource::<TeamExchange>() else {
                    return Ok(());
                };
                let mut migrations = BTreeMap::new();
                for (name, (family, _, id)) in &roster {
                    if team.discovered.contains(name)
                        && team.members.get(name).is_some_and(|e| e.family != *family)
                        && let Some(l) = w.get::<Learning>(*id)
                    {
                        migrations.insert(name.clone(), l.started);
                    }
                }
                let team = w.resource_mut::<TeamExchange>().unwrap();
                let mut best = BTreeMap::<String, (u64, String)>::new();
                for (name, (family, cost, _)) in &roster {
                    if team.discovered.contains(name)
                        && let Some(old) = team.members.get(name).filter(|e| e.family != *family)
                    {
                        // 只迁移自动加入的成员。旧能力的发布和投票不能转移到新角色。
                        if let Some(history) = team.library.families.get_mut(&old.family) {
                            history.retain(|p| p.author != Member::Named(name.clone()));
                            for p in history {
                                p.transfers
                                    .retain(|t| t.recipient != Member::Named(name.clone()));
                            }
                        }
                        if let Some(started) = migrations.remove(name) {
                            let member = team.members.get_mut(name).unwrap();
                            let old = std::mem::replace(&mut member.family, family.clone());
                            // 同一任务期间可能多次改派，只有首次迁移前的角色负责该任务。
                            member.prior_families.entry(started).or_insert(old);
                            // 同一版本在新角色中通过独立验收后也可以重新发布。
                            member.revision = None;
                            team.changes.rebuild = true;
                        }
                    }
                    if team.enroll(name, family) {
                        team.discovered.insert(name.clone());
                    }
                    if team.members.get(name).is_some_and(|e| e.family == *family)
                        && let Some(cost) = cost
                        && best.get(family).is_none_or(|(old, _)| cost < old)
                    {
                        best.insert(family.clone(), (*cost, name.clone()));
                    }
                }
                team.preferred = best.into_iter().map(|(f, (_, n))| (f, n)).collect();
                for name in &team.discovered {
                    let Some(e) = team.members.get_mut(name) else {
                        continue;
                    };
                    let enabled = roster.get(name).is_some_and(|(f, _, _)| f == &e.family);
                    if !enabled {
                        if let Some(history) = team.library.families.get_mut(&e.family) {
                            history.retain(|p| p.author != Member::Named(name.clone()));
                            for p in history {
                                p.transfers
                                    .retain(|t| t.recipient != Member::Named(name.clone()));
                            }
                        }
                        e.revision = None;
                    }
                    team.changes.rebuild |= e.suspended == enabled;
                    e.suspended = !enabled;
                }
                self.last = Some(team.formation.clone());
                Ok(())
            })
            .await
    }
}

#[tokio::test]
async fn delayed_promotion_needs_new_role_evidence_before_publication() {
    use crate::agent_llm::ToolCall;
    use crate::{
        ReactAgent, System, SystemContext, ToolOutcome, WorkerProfile, World, WorldHandle,
    };

    let task = |agent: &mut ReactAgent, learning: &mut Learning, role: &str| {
        agent.push_question(role);
        learning.begin(agent, false);
        let call = ToolCall::new("1", "lookup", serde_json::json!({}));
        let result = ToolOutcome::text("done");
        agent.record_tool_result(&call, &result);
        learning.observe(agent.task_id(), false, &[(call, result)]);
        agent.finish("done");
        learning.collect(agent).unwrap().key()
    };
    let mut agent = ReactAgent::new("flex", "");
    let mut learning = Learning::new();
    let skill = Skill::sequence(["lookup"]).unwrap();
    assert!(learning.propose(skill.clone()));
    let read = task(&mut agent, &mut learning, "read");
    let mut world = World::new();
    let id = world.spawn_with((
        agent,
        learning,
        WorkerProfile::default()
            .offer("read", 2, &[], "look")
            .offer("write", 3, &[], "draft"),
    ));
    world.insert_resource(TeamExchange::new(1, 2));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut formation = TeamFormation::new(["read", "write"]).flexible();
    formation.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let p = w.get_mut::<WorkerProfile>(id).unwrap();
        *p = std::mem::take(p).offer("write", 1, &[], "draft");
    })
    .await;
    formation.run(ctx.clone()).await.unwrap();
    TeamSystem.run(ctx.clone()).await.unwrap();
    let write = ctx
        .with_world_mut(|w| {
            let mut agent = w.remove::<ReactAgent>(id).unwrap();
            let l = w.get_mut::<Learning>(id).unwrap();
            let write = task(&mut agent, l, "write");
            assert!(l.feedback(read, Feedback::Accepted));
            assert_eq!(l.evolution.active().unwrap().skill, skill);
            w.insert(id, agent);
            write
        })
        .await;
    TeamSystem.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let team = w.resource::<TeamExchange>().unwrap();
        assert!(team.library().find("write").is_none());
        #[cfg(feature = "persist")]
        {
            let saved = serde_json::to_vec(team).unwrap();
            w.insert_resource(serde_json::from_slice::<TeamExchange>(&saved).unwrap());
        }
        assert!(
            w.get_mut::<Learning>(id)
                .unwrap()
                .feedback(write, Feedback::Accepted)
        );
    })
    .await;
    TeamSystem.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let team = w.resource::<TeamExchange>().unwrap();
        assert_eq!(team.library().find("write"), Some(&skill));
    })
    .await;
}

#[tokio::test]
async fn migrating_during_a_trial_keeps_delayed_feedback_with_its_original_role() {
    use crate::{
        LearningSystem, ReactAgent, System, SystemContext, WorkerProfile, World, WorldHandle,
    };
    let mut world = World::new();
    let mut agent = ReactAgent::new("flex", "");
    agent.push_question("read");
    let mut learning = Learning::new();
    learning.begin(&agent, false);
    let id = world.spawn_with((
        agent,
        learning,
        WorkerProfile::default()
            .offer("read", 2, &[], "look")
            .offer("write", 3, &[], "draft"),
    ));
    world.insert_resource(TeamExchange::new(1, 2));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut formation = TeamFormation::new(["read", "write"]).flexible();
    formation.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let p = w.get_mut::<WorkerProfile>(id).unwrap();
        *p = std::mem::take(p).offer("write", 1, &[], "draft");
    })
    .await;
    formation.run(ctx.clone()).await.unwrap();
    TeamSystem.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        #[cfg(feature = "persist")]
        {
            let data = serde_json::to_vec(w.resource::<TeamExchange>().unwrap()).unwrap();
            w.insert_resource(serde_json::from_slice::<TeamExchange>(&data).unwrap());
        }
        w.get_mut::<ReactAgent>(id).unwrap().finish("read done");
    })
    .await;
    LearningSystem::new().run(ctx.clone()).await.unwrap();
    formation.run(ctx.clone()).await.unwrap();
    TeamSystem.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        assert_eq!(
            w.resource::<TeamExchange>().unwrap().preferred("write"),
            Some("flex")
        );
        let l = w.get_mut::<Learning>(id).unwrap();
        let key = l.experiences()[0].key();
        assert!(l.feedback(key, Feedback::Accepted));
        let mut a = w.remove::<ReactAgent>(id).unwrap();
        a.push_question("write");
        w.get_mut::<Learning>(id).unwrap().begin(&a, false);
        a.finish("write done");
        w.insert(id, a);
    })
    .await;
    LearningSystem::new()
        .with_evaluator(|_, _, _| Some(Feedback::Rejected))
        .run(ctx.clone())
        .await
        .unwrap();
    TeamSystem.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let p = w.get::<WorkerProfile>(id).unwrap();
        let read = p.score("read").unwrap();
        let write = p.score("write").unwrap();
        assert_eq!((read.samples, read.accepted), (1, 1));
        assert_eq!((write.samples, write.accepted), (1, 0));
    })
    .await;
}
