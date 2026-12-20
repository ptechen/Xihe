//! 离线稀疏帧实测。参数为帧数，默认 20。每一帧核对实际写回次数。
use xihe_ecs_agent::*;

#[tokio::main]
async fn main() {
    let frames = std::env::args()
        .nth(1)
        .map_or(20, |s| s.parse::<usize>().expect("frames"));
    assert!(frames > 0);
    for agents in [false, true] {
        let mut app = App::new();
        app.schedule_mut().profile_frames(true);
        app.add_system(SystemSpec::on_wake::<u64>("update", |_, count, _| {
            *count += 1
        }));
        let count = if agents { 100_000 } else { 1_000_000 };
        let ids: Vec<_> = (0..count)
            .map(|i| {
                if agents {
                    app.world_mut()
                        .spawn_with((ReactAgent::new(format!("worker-{i}"), ""), 0u64))
                } else {
                    app.world_mut().spawn_with((0u64,))
                }
            })
            .collect();
        let wakes = app.wakes();
        let mut micros = Vec::new();
        for frame in 0..frames {
            for i in 0..1000 {
                wakes.mark(ids[(i * (count / 1000) + frame) % count]);
            }
            app.run_events(1).await.unwrap();
            micros.push(
                app.schedule_mut()
                    .frame_timing()
                    .unwrap()
                    .elapsed
                    .as_micros(),
            );
        }
        assert_eq!(
            app.world().query::<&u64>().sum::<u64>(),
            frames as u64 * 1000
        );
        micros.sort_unstable();
        println!(
            "count={count} agents={agents} frames={frames} writes/frame=1000 p50={}us p95={}us",
            micros[frames / 2],
            micros[(frames * 95).div_ceil(100) - 1]
        );
    }
}
