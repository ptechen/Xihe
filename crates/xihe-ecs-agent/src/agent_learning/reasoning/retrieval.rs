use super::*;

type Revision = Option<(Arc<()>, u64)>;
type Hits = (Vec<Recall>, Option<Vectors>);
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct RecallQuery<'a> {
    pub scope: &'a Scope,
    pub encoder: &'a dyn Embedder,
    pub question: &'a str,
    pub threshold: f64,
    pub minimum: usize,
}

pub(super) enum RecallBackend {
    Exact,
    Approximate {
        budget: usize,
        cached: Option<Box<RecallIndex>>,
        revision: Revision,
    },
    #[cfg(feature = "persist")]
    Persistent {
        store: RecallStore,
        budget: usize,
        revision: Revision,
    },
}

impl RecallBackend {
    pub(super) fn approximate(budget: usize) -> Self {
        Self::Approximate {
            budget,
            cached: None,
            revision: None,
        }
    }

    #[cfg(feature = "persist")]
    pub(super) fn persistent(store: RecallStore, budget: usize) -> Self {
        Self::Persistent {
            store,
            budget,
            revision: None,
        }
    }
}

pub(super) trait Retrieve {
    async fn retrieve(
        &mut self,
        learning: &mut Learning,
        query: RecallQuery<'_>,
    ) -> SysResult<Hits>;
}

impl Retrieve for RecallBackend {
    async fn retrieve(
        &mut self,
        learning: &mut Learning,
        query: RecallQuery<'_>,
    ) -> SysResult<Hits> {
        let Some(knowledge) = &mut learning.knowledge else {
            return Ok((Vec::new(), None));
        };
        let mut index =
            SemanticIndex::for_context(query.scope.clone(), query.encoder, query.minimum);
        match self {
            Self::Exact => {}
            Self::Approximate {
                budget,
                cached,
                revision,
            } => {
                // 取消时仅丢弃可重建的缓存，精排预算仍属于后端。
                if let Some(previous) = cached.take() {
                    index.approximate = Some((*budget, *previous));
                    index.revision = revision.take();
                } else {
                    index = index.approximate(*budget);
                }
            }
            #[cfg(feature = "persist")]
            Self::Persistent {
                store,
                budget,
                revision,
            } => {
                let search = disk_search(
                    store,
                    *budget,
                    revision,
                    knowledge,
                    learning.started,
                    &query,
                );
                let hits = tokio::time::timeout(TIMEOUT, search).await.map_err(|_| {
                    crate::ecs_schedule::SystemError::new("recall", "disk search timeout")
                })??;
                return Ok((hits, None));
            }
        }
        let dimensions = query.encoder.dimensions();
        let model = query.encoder.id().to_owned();
        if let Some(v) = knowledge
            .vectors
            .take()
            .filter(|v| v.scope == *query.scope && v.model == model && v.dimensions == dimensions)
        {
            index.cache = v.topics;
        }
        // 内存检索失败仍允许关键词召回。
        let hits = tokio::time::timeout(
            TIMEOUT,
            index.search(learning, query.question, query.threshold, 4),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
        if let Self::Approximate {
            cached, revision, ..
        } = self
        {
            *cached = index.approximate.map(|(_, cache)| Box::new(cache));
            *revision = index.revision;
        }
        Ok((
            hits,
            Some(Vectors {
                scope: query.scope.clone(),
                model,
                dimensions,
                topics: index.cache,
            }),
        ))
    }
}

#[cfg(feature = "persist")]
async fn disk_search(
    store: &RecallStore,
    budget: usize,
    revision: &mut Revision,
    k: &super::super::knowledge::Knowledge,
    started: u64,
    query: &RecallQuery<'_>,
) -> SysResult<Vec<Recall>> {
    if !revision
        .as_ref()
        .is_some_and(|(v, _)| Arc::ptr_eq(v, &k.epoch))
    {
        let delta = k.changed_keys(revision);
        let items = k
            .filtered(
                "",
                started,
                usize::MAX,
                delta.map(|keys| (query.scope, keys)),
            )
            .into_iter()
            .filter(|r| r.scope == *query.scope && r.support >= query.minimum)
            .collect();
        // 如果等待期间被取消，后台写入仍可能完成。下次必须从完整快照校准。
        *revision = None;
        store
            .reconcile(items, delta.cloned(), query.encoder)
            .await?;
        *revision = Some((k.epoch.clone(), started));
    }
    let q = query
        .encoder
        .embed(query.question)
        .await
        .map_err(|e| crate::ecs_schedule::SystemError::new("recall", e.to_string()))?;
    store.nearest(q, query.threshold, 4, budget).await
}
