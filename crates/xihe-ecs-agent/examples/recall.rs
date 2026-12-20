//! 合成检索验证。唯一的确定性向量作为自命中基准，逐项检查删改可见性。
use std::{collections::BTreeSet, time::Instant};
use xihe_ecs_agent::{
    agent_learning::{Recall, RecallIndex, Scope},
    agent_memory::Embedding,
};

fn embedding(i: usize) -> Embedding {
    let mut state = (i as u64 + 1).wrapping_mul(0x9e3779b97f4a7c15);
    Embedding(
        (0..64)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as i64 as f64 / i64::MAX as f64
            })
            .collect(),
    )
}
fn main() {
    let n = std::env::args()
        .nth(1)
        .map_or(100000, |s| s.parse::<usize>().expect("number of topics"));
    assert!(n >= 100);
    let start = Instant::now();
    let mut index = RecallIndex::new(Scope::Personal, 64);
    for i in 0..n {
        index.upsert(
            Recall {
                scope: Scope::Personal,
                key: format!("item-{i}/next"),
                value: format!("item-{}", i + 1),
                support: 2,
                observations: 2,
                sources: BTreeSet::new(),
                score: 1,
            },
            embedding(i),
        );
    }
    for i in 0..n / 2 {
        assert!(index.compact(&format!("item-{i}/next")));
    }
    let build = start.elapsed();
    let mut times = vec![];
    for i in (0..n).step_by((n / 1000).max(1)) {
        let q = embedding(i);
        let start = Instant::now();
        let top = index.nearest(&q, 0.99, 1, 512);
        times.push(start.elapsed().as_micros());
        assert_eq!(top[0].key, format!("item-{i}/next"));
    }
    assert_eq!(
        index.path("item-0", "item-5", &["next"], 5).unwrap().len(),
        5
    );
    assert!(index.remove("item-2/next"));
    assert!(index.path("item-0", "item-5", &["next"], 5).is_none());
    times.sort_unstable();
    println!(
        "topics={n} build={build:?} self_queries={} p95_us={} candidates_max=512",
        times.len(),
        times[(times.len() * 95).div_ceil(100) - 1]
    );
}
