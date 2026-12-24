//! Per-request index. No text cache survives deletion or a model switch.
use super::*;
use std::{collections::HashSet, time::Duration};
use xihe_ecs_agent::agent_memory::HashingEmbedder;

fn terms(text: &str) -> HashMap<String, u32> {
    let mut result = HashMap::new();
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        *result.entry(word.to_owned()).or_default() += 1;
        if !word.is_ascii() {
            for pair in word.chars().collect::<Vec<_>>().windows(2) {
                *result.entry(pair.iter().collect()).or_default() += 1;
            }
        }
    }
    result
}

pub(super) fn rank<'a>(
    entries: &'a [Knowledge],
    query: &str,
    dense: &HashMap<String, f32>,
) -> Vec<&'a Knowledge> {
    let command = query
        .split_whitespace()
        .next()
        .and_then(|s| s.strip_prefix('/'));
    let query = query.to_lowercase();
    let q = terms(&query);
    let encoder = HashingEmbedder::new(1024).with_trigram_weight(1.);
    let embedded = encoder.features(&query);
    let docs: Vec<_> = entries
        .iter()
        .filter(|e| e.active && !e.body.is_empty())
        .map(|e| {
            let text = format!("{} {}", e.title, e.body).to_lowercase();
            let tokens = terms(&text);
            let len = tokens.values().sum::<u32>() as f32;
            (e, text, tokens, len)
        })
        .collect();
    let n = docs.len().max(1) as f32;
    let avg = (docs.iter().map(|d| d.3).sum::<f32>() / n).max(1.);
    let mut df = HashMap::new();
    for (_, _, tokens, _) in &docs {
        for token in tokens.keys().filter(|s| q.contains_key(*s)) {
            *df.entry(token.clone()).or_insert(0f32) += 1.;
        }
    }
    let mut ranked = Vec::new();
    for (e, text, tokens, len) in docs {
        let bm25: f32 = tokens
            .iter()
            .filter_map(|(word, f)| {
                let count = df.get(word)?;
                let freq = *f as f32;
                Some(
                    ((n + 1.) / (count + 0.5)).ln() * freq * 2.2
                        / (freq + 1.2 * (0.25 + 0.75 * len / avg)),
                )
            })
            .sum();
        let lexical = embedded.cosine(&encoder.features(&text)) as f32;
        let semantic = dense.get(&e.id).copied().unwrap_or_default();
        let score = if e.skill && command == Some(e.title.as_str()) {
            4.
        } else if query.contains(&e.title.to_lowercase()) {
            3.
        } else if e.pinned {
            2.
        } else {
            lexical.max(0.) + 0.55 * bm25 / (1. + bm25) + 0.8 * (semantic - 0.35).max(0.)
        };
        if score >= 0.21 {
            ranked.push((score, e));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.into_iter().take(5).map(|(_, e)| e).collect()
}

pub(super) fn endpoint(config: &str) -> Option<(u16, &str)> {
    let (port, model) = config.split_once('/')?;
    let port = port.parse::<u16>().ok()?;
    (port > 0 && !model.trim().is_empty()).then_some((port, model))
}

#[derive(Deserialize)]
struct Embedding {
    index: usize,
    embedding: Vec<f32>,
}
#[derive(Deserialize)]
struct Batch {
    data: Vec<Embedding>,
}
impl Batch {
    fn scores(mut self, ids: &[String]) -> Option<HashMap<String, f32>> {
        self.data.sort_by_key(|e| e.index);
        let q = &self.data.first()?.embedding;
        if q.is_empty()
            || self.data.len() != ids.len() + 1
            || self
                .data
                .iter()
                .enumerate()
                .any(|(i, e)| e.index != i || e.embedding.len() != q.len())
        {
            return None;
        }
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        let mut scores = HashMap::new();
        for (id, e) in ids.iter().zip(&self.data[1..]) {
            let v = &e.embedding;
            let cosine = dot(q, v) / (dot(q, q) * dot(v, v)).sqrt();
            if !cosine.is_finite() {
                return None;
            }
            scores.insert(id.clone(), cosine);
        }
        Some(scores)
    }
}
impl Desk {
    pub(crate) fn history(&mut self, data: &Library, room: &str) {
        if !self.history_search {
            return;
        }
        let mut seen = HashSet::new();
        let history = data
            .rooms
            .iter()
            .filter(|r| r.agent == self.agent && r.id != room)
            .flat_map(|r| r.turns.iter().rev())
            .filter(|t| t.model == self.model && t.error.is_empty() && t.experience.is_some())
            .take(64);
        for turn in history {
            if !seen.insert(&turn.question) {
                continue;
            }
            self.entries.push(Knowledge {
                id: format!("history-{}", seen.len()),
                title: format!("历史问答 {}", seen.len()),
                body: format!("{}\n{}", turn.question, turn.answer)
                    .chars()
                    .take(800)
                    .collect(),
                active: true,
                ..Default::default()
            });
        }
    }
    pub(crate) async fn vectors(&self, query: &str) -> Option<HashMap<String, f32>> {
        let (port, model) = endpoint(&self.embedding)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .ok()?;
        let items: Vec<_> = self
            .entries
            .iter()
            .filter(|e| e.active && !e.body.is_empty())
            .collect();
        let mut scores = HashMap::new();
        for chunk in items.chunks(31) {
            let ids: Vec<_> = chunk.iter().map(|e| e.id.clone()).collect();
            let input: Vec<String> = std::iter::once(query.chars().take(1536).collect())
                .chain(chunk.iter().map(|e| format!("{} {}", e.title, e.body)))
                .collect();
            let mut response = client
                .post(format!("http://127.0.0.1:{port}/v1/embeddings"))
                .json(&json!({"model":model,"input":input}))
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?;
            let mut raw = vec![];
            while let Some(chunk) = response.chunk().await.ok()? {
                if raw.len() + chunk.len() > 8 * 1024 * 1024 {
                    return None;
                }
                raw.extend_from_slice(&chunk);
            }
            scores.extend(serde_json::from_slice::<Batch>(&raw).ok()?.scores(&ids)?);
        }
        Some(scores)
    }
}
