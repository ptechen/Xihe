//! 对能力描述预先编码，路由时只需编码一次问题。
use super::*;
use crate::agent_memory::{Embedder, Embedding};
use std::sync::Arc;

/// 使用调用者提供的语义嵌入器进行余弦匹配。名册发生变化时应重建索引。
pub struct SemanticRouter {
    embedder: Arc<dyn Embedder>,
    index: Vec<(String, Embedding)>,
    min_score: f64,
}

impl SemanticRouter {
    /// 一次性索引名册。拒绝无效向量、空名册和越界阈值。
    pub async fn new(
        roster: &Roster,
        embedder: Arc<dyn Embedder>,
        min_score: f64,
    ) -> SysResult<Self> {
        if roster.is_empty() || !(-1.0..=1.0).contains(&min_score) {
            return Err(error("invalid roster or similarity threshold"));
        }
        let texts: Vec<_> = roster
            .entries()
            .iter()
            .map(|e| e.description.clone())
            .collect();
        let vectors = embedder
            .embed_all(&texts)
            .await
            .map_err(|e| error(e.to_string()))?;
        if vectors.len() != texts.len() {
            return Err(error("incomplete embedding batch"));
        }
        let mut index = Vec::new();
        for (entry, vector) in roster.entries().iter().zip(vectors) {
            index.push((entry.name.clone(), unit(vector, embedder.dimensions())?));
        }
        Ok(Self {
            embedder,
            index,
            min_score,
        })
    }

    /// 返回工作者名字和分数；同分优先使用先注册者，低于阈值时不猜测。
    pub async fn route(&self, task: &str) -> SysResult<Option<(&str, f64)>> {
        let vector = self
            .embedder
            .embed(task)
            .await
            .map_err(|e| error(e.to_string()))?;
        let query = unit(vector, self.embedder.dimensions())?;
        let mut best = None;
        for (name, description) in &self.index {
            let score = query.dot(description).clamp(-1., 1.);
            if score >= self.min_score && best.is_none_or(|(_, current)| score > current) {
                best = Some((name.as_str(), score));
            }
        }
        Ok(best)
    }

    /// 生成可加入任务图的节点；无匹配时由调用方决定是否回退。
    pub async fn task(&self, id: &str, question: &str) -> SysResult<Option<GraphTask>> {
        Ok(self
            .route(question)
            .await?
            .map(|(name, _)| GraphTask::new(id, name, question)))
    }
}

fn error(reason: impl Into<String>) -> SystemError {
    SystemError::new("semantic_router", reason)
}

fn unit(vector: Embedding, expected: usize) -> SysResult<Embedding> {
    let norm = vector.norm();
    if vector.dimensions() != expected || !norm.is_finite() || norm == 0. {
        return Err(error("invalid embedding"));
    }
    Ok(vector.normalized())
}
