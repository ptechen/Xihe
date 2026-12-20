//! 在常驻团队中只唤醒部分智能体，检查路由计分不漏记、不重放。
use std::time::Instant;
use xihe_ecs_agent::{
    agent_learning::{MetaRouter, Strategy},
    *,
};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let n = args.next().map_or(10000, |x| x.parse::<usize>().unwrap());
    let active = args.next().map_or(10, |x| x.parse::<usize>().unwrap());
    let frames = args.next().map_or(40, |x| x.parse::<usize>().unwrap());
    assert!(0 < active && active <= n && frames > 0);
    let mut b = AgentRuntime::configure(
        LlmService::from_provider(MockProvider::echo("ok")),
        ToolRegistry::new(),
    );
    let mut router = MetaRouter::default();
    for name in ["a", "b"] {
        router.allow(
            "qa",
            Strategy {
                id: name.into(),
                model: "fixture".into(),
                planning: name.into(),
                tools: vec![],
            },
        );
    }
    let mut trials = vec![];
    let mut ids = vec![];
    for i in 0..n {
        let t = router
            .register(
                &mut b,
                "qa",
                &format!("member-{i}"),
                Guardrails::new(),
                WorkerProfile::default(),
            )
            .unwrap();
        ids.push(t.entity());
        trials.push(t);
    }
    let mut rt = b.routing(router, trials).unwrap().build().await.unwrap();
    rt.run(1).await.unwrap();
    let mut times = vec![];
    for i in 0..frames {
        let chunk: Vec<_> = (0..active).map(|k| ids[(i * active + k) % n]).collect();
        let start = Instant::now();
        for &id in &chunk {
            rt.submit(id, "question").unwrap();
        }
        rt.run(3).await.unwrap();
        for id in chunk {
            let key = rt
                .app()
                .world()
                .get::<Learning>(id)
                .unwrap()
                .experiences()
                .back()
                .unwrap()
                .key();
            assert!(rt.review(id, key, Feedback::Accepted));
        }
        rt.run(1).await.unwrap();
        times.push(start.elapsed().as_micros());
    }
    times.sort_unstable();
    let total = rt
        .app()
        .world()
        .resource::<MetaRouter>()
        .unwrap()
        .observations("qa");
    assert_eq!(total, (frames * active) as u64);
    println!(
        "registered={n} active={active} reviewed={total} p95_batch_us={}",
        times[(frames * 95).div_ceil(100) - 1]
    );
}
