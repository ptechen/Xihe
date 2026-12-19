//! 同一知识域、同一编码器内的随机超平面索引。宿主负责同步授权、过期和删除。
use super::{Recall, Scope};
use crate::agent_memory::Embedding;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

const TABLES: usize = 6;
pub(super) const BITS: usize = 12;
type Bucket = (usize, u16);

// 冷层保留原始桶号，量化误差不会阻止删除或改变探测路径。
enum Vector {
    Hot(Arc<Embedding>),
    Cold(Vec<i8>, [Bucket; TABLES]),
}
impl Vector {
    fn buckets(&self) -> [Bucket; TABLES] {
        match self {
            Self::Hot(v) => RecallIndex::keys(v),
            Self::Cold(_, b) => *b,
        }
    }
    fn score(&self, q: &Embedding) -> f64 {
        match self {
            Self::Hot(v) => q.cosine(v),
            Self::Cold(values, _) => {
                let mut dot = 0.;
                let mut norm = 0.;
                for (&a, &v) in q.0.iter().zip(values) {
                    let b = f64::from(v);
                    dot += a * b;
                    norm += b * b;
                }
                dot / (q.norm() * norm.sqrt())
            }
        }
    }
}

/// 支持单条更新、删除、近似检索和关系遍历的内存快照。不同编码器须分开建索引。
pub struct RecallIndex {
    scope: Scope,
    dimensions: usize,
    items: BTreeMap<String, (Vector, Recall)>,
    buckets: BTreeMap<Bucket, BTreeSet<String>>,
    edges: BTreeMap<String, BTreeSet<String>>,
}

impl RecallIndex {
    /// 只接纳指定知识域的证据。
    pub fn new(scope: Scope, dimensions: usize) -> Self {
        Self {
            scope,
            dimensions,
            items: Default::default(),
            buckets: Default::default(),
            edges: Default::default(),
        }
    }
    pub(super) fn keys(v: &Embedding) -> [Bucket; TABLES] {
        std::array::from_fn(|table| {
            let mut key = 0;
            for bit in 0..BITS {
                let mut state = ((table * BITS + bit + 1) as u64).wrapping_mul(0x9e3779b97f4a7c15);
                let mut dot = 0.;
                for &x in &v.0 {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    dot += x * (state as i64 as f64 / i64::MAX as f64);
                }
                key |= u16::from(dot >= 0.) << bit;
            }
            (table, key)
        })
    }
    fn valid(&self, v: &Embedding) -> bool {
        v.dimensions() == self.dimensions && !v.0.is_empty() && v.0.iter().all(|n| n.is_finite())
    }
    /// 删除主题，同时撤销关联边。
    pub fn remove(&mut self, key: &str) -> bool {
        let Some((v, _)) = self.items.remove(key) else {
            return false;
        };
        for b in v.buckets() {
            if let Some(set) = self.buckets.get_mut(&b) {
                set.remove(key);
                if set.is_empty() {
                    self.buckets.remove(&b);
                }
            }
        }
        if let Some((subject, _)) = key.split_once('/')
            && let Some(set) = self.edges.get_mut(subject)
        {
            set.remove(key);
            if set.is_empty() {
                self.edges.remove(subject);
            }
        }
        true
    }
    /// 写入已核实的多数结论。失去多数支持时应调用 remove。
    pub fn upsert(&mut self, r: Recall, v: Embedding) -> bool {
        self.insert_shared(r, Arc::new(v))
    }
    fn insert_shared(&mut self, r: Recall, v: Arc<Embedding>) -> bool {
        if r.scope != self.scope
            || r.key.is_empty()
            || !self.valid(&v)
            || r.support > r.observations
            || r.support <= r.observations / 2
        {
            return false;
        }
        if let Some((Vector::Hot(old), item)) = self.items.get_mut(&r.key)
            && old.0 == v.0
        {
            *item = r;
            return true;
        }
        self.remove(&r.key);
        for b in Self::keys(&v) {
            self.buckets.entry(b).or_default().insert(r.key.clone());
        }
        if let Some((subject, _)) = r.key.split_once('/') {
            self.edges
                .entry(subject.to_owned())
                .or_default()
                .insert(r.key.clone());
        }
        self.items.insert(r.key.clone(), (Vector::Hot(v), r));
        true
    }
    /// 把已巩固主题的向量转为对称 8 位表示。精排分数可能略有变化，重新写入可恢复热层。
    pub fn compact(&mut self, key: &str) -> bool {
        let Some((vector, _)) = self.items.get_mut(key) else {
            return false;
        };
        let Vector::Hot(v) = vector else { return false };
        let scale = v.0.iter().fold(0f64, |m, x| m.max(x.abs()));
        let codes =
            v.0.iter()
                .map(|x| (x / scale * 127.).round() as i8)
                .collect();
        *vector = Vector::Cold(codes, Self::keys(v));
        true
    }
    // 每个索引固定一个编码器和主题域。相同键只更新证据和冷热层。
    pub(super) fn sync(&mut self, r: Recall, v: &Arc<Embedding>, cold: bool) {
        let key = r.key.clone();
        match self.items.get_mut(&key) {
            Some((vector, existing)) if cold || matches!(vector, Vector::Hot(_)) => *existing = r,
            _ => {
                self.insert_shared(r, v.clone());
            }
        }
        if cold {
            self.compact(&key);
        }
    }
    pub(super) fn prune(&mut self, keys: &BTreeSet<String>) {
        for key in self
            .items
            .keys()
            .filter(|k| !keys.contains(*k))
            .cloned()
            .collect::<Vec<_>>()
        {
            self.remove(&key);
        }
    }
    /// 先探测同桶和一位相邻桶，再按余弦相似度重排。最多精排 budget 项，可能遗漏近邻。
    pub fn nearest(
        &self,
        q: &Embedding,
        threshold: f64,
        limit: usize,
        budget: usize,
    ) -> Vec<Recall> {
        if limit == 0 {
            return vec![];
        }
        self.ranked(q, threshold, budget)
            .into_iter()
            .take(limit)
            .map(|(_, r)| r.clone())
            .collect()
    }
    pub(super) fn ranked(
        &self,
        q: &Embedding,
        threshold: f64,
        budget: usize,
    ) -> Vec<(f64, &Recall)> {
        if budget == 0 || !self.valid(q) {
            return vec![];
        }
        let mut names = BTreeSet::new();
        let keys = Self::keys(q);
        if self.items.len() <= budget {
            names.extend(self.items.keys());
        } else {
            'probe: for flip in 0..=BITS {
                for (table, key) in keys {
                    let b = (
                        table,
                        if flip == 0 {
                            key
                        } else {
                            key ^ (1 << (flip - 1))
                        },
                    );
                    for name in self.buckets.get(&b).into_iter().flatten() {
                        names.insert(name);
                        if names.len() == budget {
                            break 'probe;
                        }
                    }
                }
            }
        }
        let mut hits: Vec<_> = names
            .into_iter()
            .filter_map(|name| {
                let (v, r) = &self.items[name];
                let score = v.score(q);
                (score.is_finite() && score > 0. && score >= threshold).then_some((score, r))
            })
            .collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.score.cmp(&a.1.score)));
        hits
    }
    /// 仅遍历指定关系、至少两票支持的边。
    pub fn path(
        &self,
        start: &str,
        target: &str,
        relations: &[&str],
        hops: usize,
    ) -> Option<Vec<Recall>> {
        let mut queue = VecDeque::from([(start, Vec::new())]);
        let mut seen = BTreeSet::from([start]);
        while let Some((subject, path)) = queue.pop_front() {
            if path.len() >= hops {
                continue;
            }
            for key in self.edges.get(subject).into_iter().flatten() {
                let r = &self.items[key].1;
                if r.support < 2
                    || r.value.contains('/')
                    || !relations.contains(&key.split_once('/')?.1)
                    || !seen.insert(&r.value)
                {
                    continue;
                }
                let mut next = path.clone();
                next.push(r.clone());
                if r.value == target {
                    return Some(next);
                }
                queue.push_back((&r.value, next));
            }
        }
        None
    }
}
#[test]
fn updated_vectors_edges_and_scope_are_consistent() {
    let mut idx = RecallIndex::new(Scope::Personal, 2);
    let mut r = Recall {
        scope: Scope::Personal,
        key: "a/site".into(),
        value: "b".into(),
        support: 2,
        observations: 2,
        sources: Default::default(),
        score: 5,
    };
    let q = Embedding(vec![1., 0.]);
    assert!(idx.upsert(r.clone(), q.clone()));
    assert!(idx.compact("a/site"));
    assert!(!idx.compact("a/site"));
    assert!(idx.path("a", "b", &["site"], 1).is_some());
    for i in 0..500 {
        let mut a = r.clone();
        a.key = format!("k{i}");
        idx.upsert(a, Embedding(vec![0., 1.]));
    }
    assert_eq!(idx.nearest(&q, 0.9, 1, 8)[0].value, "b");
    r.value = "c".into();
    assert!(idx.upsert(r.clone(), Embedding(vec![-1., 0.])));
    assert!(idx.path("a", "b", &["site"], 1).is_none());
    assert!(idx.path("a", "c", &["site"], 1).is_some());
    r.scope = Scope::Team("x".into());
    assert!(!idx.upsert(r, q.clone()));
    assert!(idx.nearest(&q, 0.9, 1, 8).is_empty());
    assert!(idx.remove("a/site"));
    assert!(idx.path("a", "c", &["site"], 1).is_none());
}
