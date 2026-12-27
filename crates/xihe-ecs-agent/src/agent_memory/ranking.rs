//! Per-query lexical and semantic document retrieval.
use super::HashingEmbedder;
use std::collections::HashMap;
/// Count full words and non-ASCII character pairs.
pub fn terms(text: &str) -> HashMap<String, u32> {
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

/// One host-selected candidate. Access control and retention remain with the caller.
pub struct Candidate<'a, T> {
    /// Identifier or borrowed value to return after sorting.
    pub item: T,
    /// Title used for exact matches.
    pub title: &'a str,
    /// Searchable text.
    pub body: &'a str,
    /// Host preference for explicitly pinned material.
    pub pinned: bool,
    /// Optional dense cosine similarity, or zero if unavailable.
    pub semantic: f32,
}

/// Rank authorized documents using BM25, hashed features and optional dense scores.
/// This builds a per-query index without retaining user data.
pub fn rank<'a, T>(entries: impl IntoIterator<Item = Candidate<'a, T>>, query: &str) -> Vec<T> {
    let query = query.to_lowercase();
    let q = terms(&query);
    let encoder = HashingEmbedder::new(1024).with_trigram_weight(1.);
    let embedded = encoder.features(&query);
    let docs: Vec<_> = entries
        .into_iter()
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
        let semantic = e.semantic;
        let score = if query.contains(&e.title.to_lowercase()) {
            3.
        } else if e.pinned {
            2.
        } else {
            lexical.max(0.) + 0.55 * bm25 / (1. + bm25) + 0.8 * (semantic - 0.35).max(0.)
        };
        if score >= 0.21 {
            ranked.push((score, e.item));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.into_iter().map(|(_, e)| e).collect()
}

#[test]
fn explicit_titles_outrank_pins_and_semantic_matches() {
    let entries = [
        ("other", false, 1.),
        ("pinned", true, 0.),
        ("weather", false, 0.),
    ];
    let items = entries.map(|(title, pinned, semantic)| Candidate {
        item: title,
        title,
        body: "notes",
        pinned,
        semantic,
    });
    assert_eq!(
        rank(items, "weather tomorrow"),
        ["weather", "pinned", "other"]
    );
    assert_eq!(terms("工作空间").get("空间"), Some(&1));
}
