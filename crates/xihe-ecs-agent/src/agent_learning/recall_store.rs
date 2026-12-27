//! 每个受信来源只保留最新一票。索引、关系和多数结论在同一 SQLite 事务内切换。
use super::{Recall, RecallIndex, Scope};
use crate::{
    agent_memory::Embedding,
    ecs_schedule::{SysResult, SystemError},
    sql_worker::DatabaseWorker,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
};
use xihe_sqlite::RecallStore as _;
use xihe_sqlite::{OptionalExtension, Store, params};

fn err(e: impl std::fmt::Display) -> SystemError {
    SystemError::new("recall_store", e.to_string())
}

/// 绑定知识域和编码器的磁盘向量索引。宿主负责核实来源、版本及披露权限。
#[derive(Clone)]
pub struct RecallStore {
    db: DatabaseWorker,
    scope: Scope,
    namespace: String,
    dimensions: usize,
}
impl RecallStore {
    /// 用独立模型标识隔离不同向量空间。数据库访问交给后台线程。
    pub fn open(
        path: impl AsRef<Path>,
        scope: Scope,
        encoder: &str,
        dimensions: usize,
    ) -> SysResult<Self> {
        if dimensions == 0 || encoder.trim().is_empty() {
            return Err(err("invalid encoder"));
        }
        let db = Store::open(path).map_err(err)?;
        db.init_recall().map_err(err)?;
        Ok(Self {
            namespace: serde_json::to_string(&(&scope, encoder, dimensions)).map_err(err)?,
            scope,
            dimensions,
            db: DatabaseWorker::start(db, "recall_store")?,
        })
    }
    /// 创建只属于该实体的数据视图，与外部投票的命名空间隔离。
    pub(super) fn for_agent(
        path: impl AsRef<Path>,
        owner: &str,
        scope: Scope,
        encoder: &dyn crate::agent_memory::Embedder,
    ) -> SysResult<Self> {
        if owner.trim().is_empty() {
            return Err(err("missing memory owner"));
        }
        let mut index = Self::open(path, scope, encoder.id(), encoder.dimensions())?;
        index.namespace =
            serde_json::to_string(&("cognition", owner, index.namespace)).map_err(err)?;
        Ok(index)
    }

    // 已通过本地独立任务表决的快照。重启时复用向量，只编码新主题。
    pub(super) async fn reconcile(
        &self,
        items: Vec<Recall>,
        changed: Option<BTreeSet<String>>,
        encoder: &dyn crate::agent_memory::Embedder,
    ) -> SysResult<()> {
        let ns = self.namespace.clone();
        let mut existing = self
            .db
            .submit(move |db| {
                if let Some(keys) = changed {
                    let mut existing = BTreeSet::new();
                    for key in keys {
                        if db.contains_item(params![ns, key]).map_err(err)? {
                            existing.insert(key);
                        }
                    }
                    return Ok(existing);
                }

                db.recall_keys(xihe_sqlite::params![ns])
                    .map_err(err)?
                    .collect::<Result<BTreeSet<_>, _>>()
                    .map_err(err)
            })
            .await?;
        let add: Vec<_> = items
            .iter()
            .filter(|r| !existing.contains(&r.key))
            .map(|r| r.key.clone())
            .collect();
        let vectors = if add.is_empty() {
            vec![]
        } else {
            encoder.embed_all(&add).await.map_err(err)?
        };
        if vectors.len() != add.len() {
            return Err(err("bad vector batch"));
        }
        let mut additions = BTreeMap::new();
        for (key, vector) in add.into_iter().zip(vectors) {
            if self.indexable(&vector)? {
                additions.insert(key, vector);
            }
        }
        let ns = self.namespace.clone();
        self.db
            .submit(move |db| {
                let tx = db.transaction().map_err(err)?;
                for fact in items {
                    let key = &fact.key;
                    let data = serde_json::to_vec(&fact).map_err(err)?;
                    if existing.remove(key) {
                        tx.reconcile_fact(params![ns, key, data]).map_err(err)?;
                        continue;
                    }
                    let Some(v) = additions.get(key) else {
                        // 零向量主题保留在知识库供关键词查询，不加入余弦索引。
                        continue;
                    };
                    let bytes: Vec<_> = v.0.iter().flat_map(|x| x.to_le_bytes()).collect();
                    tx.index_item(params![ns, key, data, bytes]).map_err(err)?;
                    for (t, b) in RecallIndex::keys(v) {
                        tx.add_bucket(params![ns, t, b, key]).map_err(err)?;
                    }
                }
                for key in existing {
                    tx.purge_buckets(params![ns, key]).map_err(err)?;
                    tx.purge_item(params![ns, key]).map_err(err)?;
                }
                tx.commit().map_err(err)
            })
            .await
    }
    fn indexable(&self, v: &Embedding) -> SysResult<bool> {
        let norm = v.norm();
        if v.dimensions() != self.dimensions || !norm.is_finite() {
            return Err(err("invalid embedding"));
        }
        Ok(norm > 0.)
    }
    /// 提交已验收证据。传入 None 撤票，保留版本以拦截旧请求。平票或少于两票时撤销索引。
    /// 同一主题的首份有效向量固定到所有票撤回。向量不一致时拒绝整次更新。
    pub async fn vote(
        &self,
        key: &str,
        source: &str,
        revision: i64,
        value: Option<&str>,
        vector: Embedding,
    ) -> SysResult<bool> {
        if key.trim().is_empty()
            || source.trim().is_empty()
            || revision <= 0
            || value.is_some_and(|v| v.trim().is_empty())
            || !self.indexable(&vector)?
        {
            return Err(err("invalid evidence"));
        }
        let (ns, scope, key, source, value) = (
            self.namespace.clone(),
            self.scope.clone(),
            key.to_owned(),
            source.to_owned(),
            value.map(str::to_owned),
        );
        self.db
            .submit(move |db| {
                let tx = db.transaction().map_err(err)?;
                let updated = tx
                    .record_vote(params![ns, key, source, revision, value])
                    .map_err(err)?;
                if updated == 0 {
                    return Ok(false);
                }
                let mut votes = BTreeMap::<String, BTreeSet<String>>::new();
                let mut total = 0;
                {
                    let rows = tx.recall_votes(params![ns, key]).map_err(err)?;
                    for row in rows {
                        votes
                            .entry(row.get(0).map_err(err)?)
                            .or_default()
                            .insert(row.get(1).map_err(err)?);
                        total += 1;
                    }
                }
                let bytes: Vec<u8> = vector.0.iter().flat_map(|x| x.to_le_bytes()).collect();
                let saved: Option<(bool, bool)> = tx
                    .recall_match(params![ns, key, bytes])
                    .optional()
                    .map_err(err)?;
                if total > 0 && saved.is_some_and(|(_, same)| !same) {
                    return Err(err("inconsistent topic vector"));
                }
                let fact = votes
                    .into_iter()
                    .find(|(_, sources)| sources.len() >= 2 && sources.len() > total / 2)
                    .map(|(value, sources)| {
                        serde_json::to_vec(&Recall {
                            scope,
                            key: key.clone(),
                            value,
                            support: sources.len(),
                            observations: total,
                            score: sources.len() as u64,
                            sources,
                        })
                    })
                    .transpose()
                    .map_err(err)?;
                let indexed = saved.is_some_and(|(published, _)| published);
                if indexed && fact.is_none() {
                    tx.clear_buckets(params![ns, key]).map_err(err)?;
                } else if !indexed && fact.is_some() {
                    for (table, bucket) in RecallIndex::keys(&vector) {
                        tx.insert_bucket(params![ns, table, bucket, key])
                            .map_err(err)?;
                    }
                }
                if total == 0 {
                    tx.remove_item(params![ns, key]).map_err(err)?;
                } else {
                    tx.update_item(params![ns, key, fact, bytes]).map_err(err)?;
                }
                tx.commit().map_err(err)?;
                Ok(true)
            })
            .await
    }

    /// 在同一事务中撤销全部证据并移除向量、关系与桶。保留每个来源的版本以拒绝旧票。
    pub async fn forget(&self, key: &str) -> SysResult<usize> {
        let (ns, key) = (self.namespace.clone(), key.to_owned());
        self.db
            .submit(move |db| {
                let tx = db.transaction().map_err(err)?;
                let cleared = tx.forget_votes(params![ns, key]).map_err(err)?;
                tx.forget_buckets(params![ns, key]).map_err(err)?;
                tx.forget_item(params![ns, key]).map_err(err)?;
                tx.commit().map_err(err)?;
                Ok(cleared)
            })
            .await
    }
    /// 从相同和相邻桶读取至多 budget 个向量，按余弦相似度排序。零向量无语义命中。
    pub async fn nearest(
        &self,
        q: Embedding,
        threshold: f64,
        limit: usize,
        budget: usize,
    ) -> SysResult<Vec<Recall>> {
        if !threshold.is_finite() {
            return Err(err("invalid query"));
        }
        if !self.indexable(&q)? || limit == 0 || budget == 0 {
            return Ok(vec![]);
        }
        let ns = self.namespace.clone();
        self.db
            .submit(move |db| {
                let tx = db.transaction().map_err(err)?;
                let mut keys = BTreeSet::<String>::new();
                let buckets = RecallIndex::keys(&q);

                'probe: for shift in 0..=super::recall_index::BITS {
                    for (t, b) in buckets {
                        let b = if shift == 0 {
                            b
                        } else {
                            b ^ (1 << (shift - 1))
                        };
                        let rows = tx.nearest_keys(params![ns, t, b, budget]).map_err(err)?;
                        for k in rows {
                            keys.insert(k.map_err(err)?);
                            if keys.len() == budget {
                                break 'probe;
                            }
                        }
                    }
                }
                let mut hits = vec![];

                for key in keys {
                    let (raw, bytes): (Vec<u8>, Vec<u8>) =
                        tx.recall_vector(params![ns, key]).map_err(err)?;
                    if bytes.len() != q.dimensions() * 8 {
                        return Err(err("invalid vector"));
                    }
                    let v = Embedding(
                        bytes
                            .as_chunks::<8>()
                            .0
                            .iter()
                            .copied()
                            .map(f64::from_le_bytes)
                            .collect(),
                    );
                    let score = q.cosine(&v);
                    if score > 0. && score >= threshold {
                        hits.push((score, serde_json::from_slice::<Recall>(&raw).map_err(err)?))
                    }
                }
                hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.support.cmp(&a.1.support)));
                Ok(hits.into_iter().take(limit).map(|(_, r)| r).collect())
            })
            .await
    }
    /// 只读取可达关系。无多数、撤票或超出深度时不产生推论。
    pub async fn path(
        &self,
        start: &str,
        end: &str,
        relations: &[&str],
        hops: usize,
    ) -> SysResult<Option<Vec<Recall>>> {
        if start.contains('/') || end.contains('/') || relations.iter().any(|s| s.contains('/')) {
            return Err(err("invalid relation"));
        }
        let (ns, start, end) = (self.namespace.clone(), start.to_owned(), end.to_owned());
        let relations: Vec<_> = relations.iter().map(|s| s.to_string()).collect();
        self.db
            .submit(move |db| {
                let tx = db.transaction().map_err(err)?;

                let mut seen = BTreeSet::from([start.clone()]);
                let mut queue = VecDeque::from([(start, Vec::new())]);
                while let Some((node, path)) = queue.pop_front() {
                    if path.len() >= hops {
                        continue;
                    }
                    for relation in &relations {
                        let Some(raw) = tx
                            .recall_fact(params![ns, format!("{node}/{relation}")])
                            .optional()
                            .map_err(err)?
                        else {
                            continue;
                        };
                        let edge: Recall = serde_json::from_slice(&raw).map_err(err)?;
                        if edge.value.contains('/') || !seen.insert(edge.value.clone()) {
                            continue;
                        }
                        let to = edge.value.clone();
                        let mut next = path.clone();
                        next.push(edge);
                        if to == end {
                            return Ok(Some(next));
                        }
                        queue.push_back((to, next));
                    }
                }
                Ok(None)
            })
            .await
    }
}

#[tokio::test]
async fn empty_queries_are_distinct_from_malformed_vectors_and_invalid_votes() {
    let db = RecallStore::open(":memory:", Scope::Personal, "v1", 2).unwrap();
    assert!(
        db.nearest(Embedding::zeros(2), 0., 1, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(db.nearest(Embedding::zeros(1), 0., 1, 10).await.is_err());
    assert!(
        db.nearest(Embedding(vec![0., f64::NAN]), 0., 1, 10)
            .await
            .is_err()
    );
    assert!(
        db.nearest(Embedding::zeros(2), f64::NAN, 1, 10)
            .await
            .is_err()
    );
    assert!(
        db.vote("k", "a", 1, Some("v"), Embedding::zeros(2))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn persistent_buckets_and_edges_follow_majority_and_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let open =
        || RecallStore::open(tmp.path().join("recall.db"), Scope::Personal, "v1", 2).unwrap();
    let db = open();
    let q = Embedding(vec![1., 0.]);
    for src in ["a", "b"] {
        db.vote("A/next", src, 1, Some("B"), q.clone())
            .await
            .unwrap();
    }
    drop(db);
    let db = open();
    assert_eq!(
        db.nearest(q.clone(), 0.9, 1, 10).await.unwrap()[0].value,
        "B"
    );
    assert!(db.path("A", "B", &["next"], 1).await.unwrap().is_some());
    assert!(
        db.vote("A/next", "x", 1, Some("C"), Embedding(vec![0., 1.]))
            .await
            .is_err()
    );
    assert_eq!(
        db.nearest(q.clone(), 0.9, 1, 10).await.unwrap()[0].observations,
        2
    );
    db.vote("A/next", "a", 2, Some("C"), q.clone())
        .await
        .unwrap();
    assert!(db.path("A", "B", &["next"], 1).await.unwrap().is_none());
    db.vote("A/next", "b", 2, Some("C"), q.clone())
        .await
        .unwrap();
    assert!(db.path("A", "C", &["next"], 1).await.unwrap().is_some());
    db.vote("A/next", "b", 3, None, q.clone()).await.unwrap();
    assert!(
        !db.vote("A/next", "b", 2, Some("C"), q.clone())
            .await
            .unwrap()
    );
    assert!(db.nearest(q.clone(), 0.9, 1, 10).await.unwrap().is_empty());
    db.vote("A/next", "b", 4, Some("C"), q.clone())
        .await
        .unwrap();
    assert_eq!(db.forget("A/next").await.unwrap(), 2);
    drop(db);
    let db = open();
    assert_eq!(db.forget("A/next").await.unwrap(), 0);
    assert!(
        !db.vote("A/next", "b", 4, Some("C"), q.clone())
            .await
            .unwrap()
    );
    assert!(db.path("A", "C", &["next"], 1).await.unwrap().is_none());
    assert!(db.nearest(q, 0.9, 1, 10).await.unwrap().is_empty());
}
