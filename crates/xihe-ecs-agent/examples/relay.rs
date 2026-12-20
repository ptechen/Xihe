//! 稀疏协作负载。按批唤醒常驻 Agent，每个向下一个发送一次消息，在帧边界交付。
use std::{sync::Arc, time::Instant};
use xihe_ecs_agent::*;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let n = args
        .next()
        .map_or(10000, |s| s.parse::<usize>().expect("agents"));
    let batch = args
        .next()
        .map_or(1000, |s| s.parse::<usize>().expect("batch"));
    assert!(n >= 2 && batch > 0);
    let mut app = App::new();
    let ids: Arc<Vec<_>> = Arc::new(
        (0..n)
            .map(|i| {
                app.world_mut()
                    .spawn_with((ReactAgent::new(format!("node-{i}"), ""),))
            })
            .collect(),
    );
    let targets = ids.clone();
    app.add_system(SystemSpec::on_wake::<ReactAgent>(
        "handoff",
        move |id, agent, commands| {
            let i = id.index() as usize;
            assert_eq!(targets[i], id);
            let to = targets[(i + 1) % n];
            let message = agent.name().to_owned();
            commands
                .enqueue(move |world| world.get_mut::<ReactAgent>(to).unwrap().observe(message));
        },
    ));
    let wakes = app.wakes();
    let mut times = Vec::new();
    for group in ids.chunks(batch) {
        let start = Instant::now();
        for &id in group {
            wakes.mark(id);
        }
        app.run_events(1).await.unwrap();
        times.push(start.elapsed().as_micros());
    }
    for (i, &id) in ids.iter().enumerate() {
        let turns = app
            .world()
            .get::<ReactAgent>(id)
            .unwrap()
            .conversation()
            .turns();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, format!("node-{}", (i + n - 1) % n));
    }
    times.sort_unstable();
    let p95 = times[(times.len() * 95).div_ceil(100) - 1];
    println!(
        "agents={n} messages={n} batch={batch} frames={} p95_us={p95}",
        times.len()
    );
    if let Ok(limit) = std::env::var("XIHE_RELAY_P95_US")
        && !limit.is_empty()
    {
        assert!(
            p95 <= limit.parse::<u128>().unwrap(),
            "relay exceeded configured P95"
        );
    }
}
