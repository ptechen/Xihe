//! 通过外部验收的事实证据。只供宿主读取，不把原始值拼入系统指令。
use super::{ExperienceId, Feedback, Learning};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// 由宿主绑定的知识域。项目、团队同名时仍然分开。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Scope {
    /// 当前实体私有。
    Personal,
    /// 指定项目。
    Project(String),
    /// 指定团队。
    Team(String),
}

/// 受信任的抽取器提交的单条结构化证据。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claim {
    /// 知识域。
    pub scope: Scope,
    /// 可检索的主题键。
    pub key: String,
    /// 已核实的结论。
    pub value: String,
    /// 测试或验收来源标识。
    pub source: String,
    /// 召回权重。
    pub importance: u8,
}

/// 按独立任务票数归纳的事实。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recall {
    /// 知识域。
    pub scope: Scope,
    /// 主题。
    pub key: String,
    /// 过半数证据支持的值。
    pub value: String,
    /// 支持票数。
    pub support: usize,
    /// 含反对证据的总票数。
    pub observations: usize,
    /// 支持该值的来源。
    pub sources: BTreeSet<String>,
    /// 重要性、支持率及年龄计算出的排序权重。
    pub score: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Vectors {
    pub scope: Scope,
    pub model: String,
    pub dimensions: usize,
    pub topics: BTreeMap<String, crate::agent_memory::Embedding>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Knowledge {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vectors: Option<Vectors>,
    scopes: BTreeSet<Scope>,
    capacity: usize,
    lifetime: u64,
    entries: VecDeque<(u64, Claim)>,
    recent: Vec<Recall>,
    #[serde(default)]
    archive: VecDeque<(u64, Recall)>,
    #[serde(default)]
    retention: Option<(usize, u64)>,
}

impl Knowledge {
    pub(super) fn expire(&mut self, now: u64) {
        self.entries
            .retain(|(at, _)| now.saturating_sub(*at) <= self.lifetime);
        self.entries.truncate(self.capacity);
        self.archive.retain(|(at, r)| {
            self.scopes.contains(&r.scope)
                && self
                    .retention
                    .is_some_and(|(_, ttl)| now.saturating_sub(*at) <= ttl)
        });
        self.archive.truncate(self.capacity);
        if let Some(v) = &mut self.vectors {
            let active: BTreeSet<_> = self
                .entries
                .iter()
                .filter(|(_, c)| c.scope == v.scope)
                .map(|(_, c)| &c.key)
                .chain(
                    self.archive
                        .iter()
                        .filter(|(_, r)| r.scope == v.scope)
                        .map(|(_, r)| &r.key),
                )
                .collect();
            v.topics.retain(|name, _| active.contains(name));
        }
    }
    pub(super) fn search(&self, query: &str, now: u64, limit: usize) -> Vec<Recall> {
        let query = query.to_lowercase();
        let matches = |key: &str| {
            query.is_empty()
                || key
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|s| !s.is_empty() && query.contains(s))
        };
        let mut groups = BTreeMap::new();
        for (age, claim) in &self.entries {
            if !self.scopes.contains(&claim.scope) || !matches(&claim.key) {
                continue;
            }
            groups
                .entry((&claim.scope, &claim.key))
                .or_insert_with(Vec::new)
                .push((age, claim));
        }
        let mut found = Vec::new();
        for ((scope, key), items) in groups {
            let observations = items.len();
            let mut votes = BTreeMap::new();
            for (at, claim) in items {
                let (count, weight, sources) =
                    votes
                        .entry(&claim.value)
                        .or_insert((0usize, 0u64, BTreeSet::new()));
                *count += 1;
                let age = now.saturating_sub(*at);
                *weight =
                    (*weight).max((u64::from(claim.importance) + 1) * 1000 / age.saturating_add(1));
                sources.insert(claim.source.clone());
            }
            for (value, (support, weight, sources)) in votes {
                if support > observations / 2 {
                    found.push(Recall {
                        scope: scope.clone(),
                        key: key.clone(),
                        value: value.clone(),
                        support,
                        observations,
                        sources,
                        score: weight.saturating_mul(support as u64) / observations as u64,
                    });
                }
            }
        }
        for (at, archived) in &self.archive {
            if !matches(&archived.key) {
                continue;
            }
            if let Some(live) = found
                .iter_mut()
                .find(|r| r.scope == archived.scope && r.key == archived.key)
            {
                if live.value == archived.value && archived.support > live.support {
                    *live = archived.clone();
                }
            } else if !self
                .entries
                .iter()
                .any(|(_, c)| c.scope == archived.scope && c.key == archived.key)
            {
                let mut r = archived.clone();
                r.score /= now.saturating_sub(*at).saturating_add(1);
                found.push(r);
            }
        }
        found.sort_by_key(|r| std::cmp::Reverse(r.score));
        found.truncate(limit);
        found
    }
    pub(super) fn begin(&mut self, now: u64, query: &str) {
        self.expire(now);
        self.recent = self.search(query, now, 4);
    }
}

impl Learning {
    /// 指定可用的知识域，收紧范围时立即移除域外证据。容量按证据条数计算。
    pub fn with_knowledge(
        mut self,
        scopes: impl IntoIterator<Item = Scope>,
        capacity: usize,
        lifetime: u64,
    ) -> Self {
        let scopes: BTreeSet<_> = scopes
            .into_iter()
            .filter(|s| match s {
                Scope::Personal => true,
                Scope::Team(n) | Scope::Project(n) => !n.trim().is_empty(),
            })
            .collect();
        let (mut entries, archive, retention) = self
            .knowledge
            .take()
            .map(|k| (k.entries, k.archive, k.retention))
            .unwrap_or_default();
        entries.retain(|(_, c)| scopes.contains(&c.scope));
        let mut knowledge = Knowledge {
            vectors: None,
            scopes,
            capacity,
            lifetime,
            entries,
            recent: Vec::new(),
            archive,
            retention,
        };
        knowledge.expire(self.started);
        self.knowledge = Some(Box::new(knowledge));
        self
    }

    /// 只采纳当前实体经过验收的记录。一个任务对一个主题只计一次。
    pub fn learn_fact(&mut self, id: ExperienceId, mut claim: Claim) -> bool {
        let Some(memory) = self.knowledge.as_mut() else {
            return false;
        };
        let Some(sample) = self.records.iter().find(|e| {
            e.key() == id
                && e.feedback == Some(Feedback::Accepted)
                && e.tool_errors == 0
                && e.spend.denied == 0
        }) else {
            return false;
        };
        claim.key = claim.key.trim().to_owned();
        if memory.capacity == 0
            || !memory.scopes.contains(&claim.scope)
            || claim.key.is_empty()
            || claim.key.len() > 128
            || claim.source.trim().is_empty()
            || claim.source.len() > 128
            || claim.value.trim().is_empty()
            || claim.value.len() > 4096
            || self.started.saturating_sub(sample.id) > memory.lifetime
            || memory
                .entries
                .iter()
                .any(|(at, c)| *at == sample.id && c.scope == claim.scope && c.key == claim.key)
        {
            return false;
        }
        let pos = memory.entries.partition_point(|(age, _)| *age > sample.id);
        if pos >= memory.capacity {
            return false;
        }
        let scope = claim.scope.clone();
        let key = claim.key.clone();
        memory
            .archive
            .retain(|(_, r)| r.scope != scope || r.key != key || r.value == claim.value);
        memory.entries.insert(pos, (sample.id, claim));
        memory.expire(self.started);
        if let Some((minimum, _)) = memory.retention {
            // 只聚合刚刚变化的主题。归档不能给自身投票或延长自身寿命。
            let mut evidence = memory
                .entries
                .iter()
                .filter(|(_, c)| c.scope == scope && c.key == key)
                .peekable();
            if let Some((newest, first)) = evidence.peek().copied() {
                let mut sources = BTreeSet::new();
                let mut support = 0;
                let mut score = 0;
                for (at, c) in evidence {
                    if c.value != first.value {
                        return true;
                    }
                    support += 1;
                    sources.insert(c.source.clone());
                    score = score.max(
                        (u64::from(c.importance) + 1) * 1000
                            / self.started.saturating_sub(*at).saturating_add(1),
                    );
                }
                if support >= minimum && sources.len() >= 2 {
                    memory
                        .archive
                        .retain(|(_, r)| r.key != key || r.scope != scope);
                    let pos = memory.archive.partition_point(|(at, _)| at > newest);
                    memory.archive.insert(
                        pos,
                        (
                            *newest,
                            Recall {
                                scope,
                                key,
                                value: first.value.clone(),
                                support,
                                observations: support,
                                sources,
                                score,
                            },
                        ),
                    );
                    memory.expire(self.started);
                }
            }
        }
        true
    }

    /// 显式删除指定主题的原始证据、巩固摘要及当前召回副本。
    pub fn forget_fact(&mut self, scope: &Scope, key: &str) -> bool {
        let Some(k) = &mut self.knowledge else {
            return false;
        };
        if let Some(v) = k.vectors.as_mut().filter(|v| &v.scope == scope) {
            v.topics.remove(key);
        }
        let before = k.entries.len() + k.archive.len() + k.recent.len();
        k.entries.retain(|(_, c)| c.scope != *scope || c.key != key);
        k.archive.retain(|(_, c)| c.scope != *scope || c.key != key);
        k.recent.retain(|c| c.scope != *scope || c.key != key);
        before != k.entries.len() + k.archive.len() + k.recent.len()
    }

    /// 查询仍在保留期内、匹配主题且具有多数证据的知识。
    pub fn recall(&self, query: &str, limit: usize) -> Vec<Recall> {
        if query.trim().is_empty() {
            return vec![];
        }
        self.knowledge
            .as_ref()
            .map(|k| k.search(query, self.started, limit))
            .unwrap_or_default()
    }

    /// 最近任务开始时按用户问题冻结的相关事实，最多四条。不会自动发给模型。
    pub fn recalled(&self) -> &[Recall] {
        self.knowledge.as_ref().map_or(&[], |k| k.recent.as_slice())
    }
}

impl Learning {
    /// 在 with_knowledge 后开启长期巩固。要求多个独立任务、至少两个来源且无异议。
    /// 冲突立即使旧摘要失效。保留期按任务数计算。
    pub fn consolidate(mut self, minimum: usize, lifetime: u64) -> Self {
        if let Some(k) = &mut self.knowledge {
            k.retention = Some((minimum.max(2), lifetime));
            k.expire(self.started);
        }
        self
    }

    /// 对某个域内有多数证据的主题做向量检索。仅把主题键和查询送入宿主指定的嵌入器。
    pub async fn semantic_recall(
        &self,
        scope: &Scope,
        query: &str,
        embedder: &dyn crate::agent_memory::Embedder,
        threshold: f64,
        limit: usize,
    ) -> crate::agent_memory::MemoryResult<Vec<Recall>> {
        SemanticIndex::new(scope.clone(), embedder)
            .search(self, query, threshold, limit)
            .await
    }

    /// 沿同一域内的 subject/relation 键查找有据可查的关系链。每一跳返回完整证据。
    /// 遇到循环、冲突或过期即停止，不把推论重新计作观察值。
    pub fn follow(&self, scope: &Scope, subject: &str, relation: &str, hops: usize) -> Vec<Recall> {
        let Some(k) = &self.knowledge else {
            return vec![];
        };
        if relation.trim().is_empty() || relation.contains('/') || subject.contains('/') {
            return vec![];
        }
        let mut edges: BTreeMap<_, _> = k
            .search("", self.started, usize::MAX)
            .into_iter()
            .filter(|r| r.scope == *scope && !r.value.contains('/'))
            .map(|r| (r.key.clone(), r))
            .collect();
        let mut node = subject.to_owned();
        let mut chain = Vec::new();
        let mut seen = BTreeSet::from([node.clone()]);
        while chain.len() < hops {
            let Some(edge) = edges.remove(&format!("{node}/{relation}")) else {
                break;
            };
            node = edge.value.clone();
            if !seen.insert(node.clone()) {
                break;
            }
            chain.push(edge);
        }
        chain
    }
}

/// 为一个域和一个嵌入器缓存主题向量，不缓存事实值或查询文本。
pub struct SemanticIndex<'a> {
    scope: Scope,
    embedder: &'a dyn crate::agent_memory::Embedder,
    pub(super) cache: BTreeMap<String, crate::agent_memory::Embedding>,
}

impl<'a> SemanticIndex<'a> {
    /// 新建隔离索引。更换模型时创建新实例。
    pub fn new(scope: Scope, embedder: &'a dyn crate::agent_memory::Embedder) -> Self {
        Self {
            scope,
            embedder,
            cache: BTreeMap::new(),
        }
    }

    /// 按当前知识重新核对可见性、过期和冲突，仅对新增主题及查询计算向量。
    pub async fn search(
        &mut self,
        learning: &Learning,
        query: &str,
        threshold: f64,
        limit: usize,
    ) -> crate::agent_memory::MemoryResult<Vec<Recall>> {
        let scope = &self.scope;
        let embedder = self.embedder;
        let Some(k) = &learning.knowledge else {
            self.cache.clear();
            return Ok(vec![]);
        };
        if query.trim().is_empty() || limit == 0 || !k.scopes.contains(scope) {
            self.cache.clear();
            return Ok(vec![]);
        }
        let items: Vec<_> = k
            .search("", learning.started, usize::MAX)
            .into_iter()
            .filter(|r| r.scope == *scope)
            .collect();
        let names: BTreeSet<_> = items.iter().map(|r| r.key.clone()).collect();
        self.cache.retain(|name, _| names.contains(name));
        let missing: Vec<_> = names
            .into_iter()
            .filter(|name| !self.cache.contains_key(name))
            .collect();
        if !missing.is_empty() {
            let vectors = embedder.embed_all(&missing).await?;
            if vectors.len() != missing.len()
                || vectors.iter().any(|v| {
                    v.dimensions() != embedder.dimensions() || v.0.iter().any(|n| !n.is_finite())
                })
            {
                return Ok(vec![]);
            }
            self.cache.extend(missing.into_iter().zip(vectors));
        }
        let query = embedder.embed(query).await?;
        let vectors: Vec<_> = items.iter().map(|r| &self.cache[&r.key]).collect();
        let mut ranked: Vec<_> = items
            .into_iter()
            .zip(vectors)
            .filter_map(|(r, v)| {
                let score = v.cosine(&query);
                (score.is_finite() && score >= threshold && score > 0.).then_some((score, r))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(ranked.into_iter().take(limit).map(|(_, r)| r).collect())
    }
}

impl Learning {
    /// 沿授权关系做广度优先检索。返回同一知识域内有多数证据的最短路径，每一步携带来源。
    pub fn knowledge_path(
        &self,
        scope: &Scope,
        start: &str,
        target: &str,
        relations: &[&str],
        hops: usize,
    ) -> Option<Vec<Recall>> {
        let k = self.knowledge.as_ref()?;
        if start == target || hops == 0 || start.contains('/') || target.contains('/') {
            return None;
        }
        let mut edges = BTreeMap::<String, Vec<Recall>>::new();
        for edge in k
            .search("", self.started, usize::MAX)
            .into_iter()
            .filter(|r| r.scope == *scope && r.support >= 2 && !r.value.contains('/'))
        {
            if let Some((from, relation)) = edge.key.split_once('/')
                && relations.contains(&relation)
            {
                edges.entry(from.to_owned()).or_default().push(edge);
            }
        }
        let mut q = VecDeque::from([(start.to_owned(), Vec::new())]);
        let mut seen = BTreeSet::from([start.to_owned()]);
        while let Some((node, path)) = q.pop_front() {
            if path.len() >= hops {
                continue;
            }
            for edge in edges.remove(&node).unwrap_or_default() {
                if !seen.insert(edge.value.clone()) {
                    continue;
                }
                let to = edge.value.clone();
                let mut next = path.clone();
                next.push(edge);
                if to == target {
                    return Some(next);
                }
                q.push_back((to, next));
            }
        }
        None
    }
    /// 当前可复用的已持久化主题向量数。向量只对同一知识域、模型标识和维数复用。
    pub fn indexed_topics(&self, scope: &Scope) -> usize {
        self.knowledge
            .as_ref()
            .and_then(|k| k.vectors.as_ref())
            .filter(|v| v.scope == *scope)
            .map_or(0, |v| v.topics.len())
    }
}
