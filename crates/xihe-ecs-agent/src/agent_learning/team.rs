//! 一份注册表对应一个宿主信任域。只交换工具名和汇总票数。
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
    #[cfg_attr(feature = "persist", serde(default))]
    pending: Option<(u64, Skill)>,
}

/// 显式注册的团队。名称是检查点中的稳定身份，不能在不同主体之间复用。
#[derive(Clone)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct TeamExchange {
    library: TeamLibrary,
    #[cfg_attr(feature = "persist", serde(skip))]
    names: crate::agent::names::Names,
    members: BTreeMap<String, Enrollment>,
    #[cfg_attr(feature = "persist", serde(default))]
    discovered: std::collections::BTreeSet<String>,
    #[cfg_attr(feature = "persist", serde(skip))]
    preferred: BTreeMap<String, String>,
}

impl TeamExchange {
    /// 指定独立验证票数和每个任务族的历史长度。
    pub fn new(quorum: usize, keep: usize) -> Self {
        Self {
            library: TeamLibrary::new(quorum, keep),
            names: Default::default(),
            members: BTreeMap::new(),
            discovered: Default::default(),
            preferred: Default::default(),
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
        self.members.insert(
            name.to_owned(),
            Enrollment {
                suspended: false,
                family: family.to_owned(),
                revision: None,
                scored: Default::default(),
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
            if l.canary_remaining() == 0 && entry.revision != Some(l.evolution.revision()) {
                let owner = Member::Named(name.clone());
                if let Some(history) = self.library.families.get_mut(&entry.family) {
                    history.retain(|p| {
                        p.author != owner
                            || l.evolution.active().is_some_and(|s| s.skill == p.skill)
                    });
                }
                entry.revision = Some(l.evolution.revision());
                self.library
                    .publish_as(&entry.family, l, Member::Named(name.clone()));
            }
        }
        for (name, id) in &agents {
            let Some(l) = world.get::<Learning>(*id) else {
                continue;
            };
            let entry = self.members.get_mut(name).unwrap();
            let family = &entry.family;
            entry
                .scored
                .retain(|n| l.records.front().is_some_and(|e| e.id <= *n) && *n <= l.started);
            let mut scores = Vec::new();
            for e in &l.records {
                let Some(verdict) = e.feedback.filter(|v| !matches!(v, Feedback::Prefer(_))) else {
                    continue;
                };
                self.library
                    .record_as(family, Member::Named(name.clone()), l, e.key());
                if entry.scored.insert(e.id) {
                    scores.push((verdict == Feedback::Accepted, e.spend.turns, e.elapsed));
                }
            }
            if !scores.is_empty()
                && let Some(profile) = world.get_mut::<crate::WorkerProfile>(*id)
            {
                for (ok, turns, elapsed) in scores {
                    profile.record(
                        family,
                        ok,
                        u32::try_from(turns).unwrap_or(u32::MAX),
                        elapsed,
                    );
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
            let member = Member::Named(name);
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
                Access::tracked_component::<ReactAgent>().and_write_resource::<TeamExchange>(),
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
                    names.refresh(world);
                    let team = world.resource_mut::<TeamExchange>().unwrap();
                    team.names = names;
                    let mut agents = BTreeMap::new();
                    let mut needed = 0;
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
                            needed |= Shard::of(id).bit();
                            agents.insert(name.clone(), id);
                        }
                    }
                    if needed & !mask != 0 {
                        return Ok(needed);
                    }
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
    /// 自动组队时当前综合代价最低的成员。实际任务仍按依赖图和权限分派。
    pub fn preferred(&self, family: &str) -> Option<&str> {
        self.preferred.get(family).map(String::as_str)
    }
}

/// 在 TeamSystem 之前安装。只接纳在宿主指定的信任域内声明唯一匹配能力的学习实体。
pub struct TeamFormation {
    families: std::collections::BTreeSet<String>,
    tokens: [Option<Arc<()>>; crate::Shard::COUNT],
    candidates: [Vec<crate::Entity>; crate::Shard::COUNT],
}
impl TeamFormation {
    /// 一个系统对应一个信任域。多种能力同时匹配的实体需要显式注册。
    pub fn new(families: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            families: families.into_iter().map(Into::into).collect(),
            tokens: Default::default(),
            candidates: Default::default(),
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
            .and_read_component::<crate::ReactAgent>()
            .and_read_component::<Learning>()
            .and_write_resource::<TeamExchange>()
    }
    async fn run(&mut self, ctx: super::SystemContext) -> super::SysResult {
        ctx.world
            .with_existing(&self.access(), |w| {
                let changed =
                    w.changed_shards::<crate::WorkerProfile>(&mut self.tokens, |s, part| {
                        self.candidates[s.index()] = part.iter().map(|(id, _)| *id).collect();
                    });
                for s in crate::Shard::all() {
                    if s.bit() & changed != 0 && self.tokens[s.index()].is_none() {
                        self.candidates[s.index()].clear();
                    }
                }
                let mut roster = BTreeMap::new();
                for &id in self.candidates.iter().flatten() {
                    let Some(p) = w.get::<crate::WorkerProfile>(id) else {
                        continue;
                    };
                    let Some(a) = w.get::<crate::ReactAgent>(id) else {
                        continue;
                    };
                    if w.get::<Learning>(id).is_none() {
                        continue;
                    }
                    let mut roles = self
                        .families
                        .iter()
                        .filter_map(|f| p.estimate(f).map(|cost| (f.clone(), cost)));
                    let Some(role) = roles.next() else { continue };
                    if roles.next().is_some() {
                        continue;
                    }
                    if roster.insert(a.name().to_owned(), role).is_some() {
                        return Err(crate::ecs_schedule::SystemError::new(
                            "formation",
                            "duplicate worker",
                        ));
                    }
                }
                let Some(team) = w.resource_mut::<TeamExchange>() else {
                    return Ok(());
                };
                let mut best = BTreeMap::<String, (u64, String)>::new();
                for (name, (family, cost)) in &roster {
                    if team.enroll(name, family) {
                        team.discovered.insert(name.clone());
                    }
                    if team.members.get(name).is_some_and(|e| e.family == *family)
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
                    let enabled = roster.get(name).is_some_and(|(f, _)| f == &e.family);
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
                    e.suspended = !enabled;
                }
                Ok(())
            })
            .await
    }
}
