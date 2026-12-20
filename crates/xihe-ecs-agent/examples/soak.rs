//! 按任务量或时长执行离线持续学习。每 250 个任务保存并恢复整个团队。
use std::time::{Duration, Instant};
use xihe_ecs_agent::{
    agent_learning::{Claim, Scope},
    *,
};

async fn runtime() -> App {
    let mut app = App::new();
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    app.insert_resource(tools);
    app.add(ReactPlugin::new(4)).await.unwrap();
    app.add(LearningSystem::new().with_evaluator(|_, _, answer| {
        Some(if answer == "ok" {
            Feedback::Accepted
        } else {
            Feedback::Rejected
        })
    }))
    .await
    .unwrap();
    app.add_system(SystemSpec::new("exchange", TeamSystem));
    app
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let tasks = args
        .next()
        .map_or(1000, |s| s.parse::<u64>().expect("tasks"));
    let duration = Duration::from_secs(
        args.next()
            .map_or(0, |s| s.parse::<u64>().expect("seconds")),
    );
    // 长时验收可限制检查点写入速率。默认仍按最大吞吐量运行。
    let pause_ms = args
        .next()
        .map_or(0, |s| s.parse::<u64>().expect("pause milliseconds"));
    let start = Instant::now();
    let temp = tempfile::tempdir().unwrap();
    let checkpoint = SqliteCheckpoint::open(temp.path().join("soak.db"), "soak")
        .unwrap()
        .encrypted([19; 32])
        .unwrap();
    let mut app = runtime().await;
    let names = ["north", "south", "west"];
    let mut team = TeamExchange::new(2, 3);
    let mut ids = Vec::new();
    for name in names {
        assert!(team.enroll(name, "echo"));
        ids.push(
            app.world_mut().spawn_with((
                ReactAgent::new(name, "echo"),
                Learning::new()
                    .with_policy_search(32)
                    .with_knowledge([Scope::Personal], 32, 25)
                    .consolidate(2, 100),
                WorkerProfile::default().offer("echo", 1, &[], "echo"),
            )),
        );
    }
    app.insert_resource(team);
    let mut completed = 0;
    let metrics = std::env::var_os("XIHE_METRICS_DIR").map(std::path::PathBuf::from);
    let mut monitor = RuntimeMonitor::new(Duration::from_secs(1), 10);
    let mut last_health = None;
    while completed < tasks || start.elapsed() < duration {
        let task_start = Instant::now();
        let id = ids[(completed % 3) as usize];
        let answer = if completed % 300 < 6 && completed >= 300 {
            "bad"
        } else {
            "ok"
        };
        let model = MockProvider::with_script([
            Reply::tool("echo", serde_json::json!({"text":"ok"})),
            Reply::text(answer),
        ]);
        app.insert_resource(LlmService::from_provider(model));
        let a = app.world_mut().get_mut::<ReactAgent>(id).unwrap();
        a.conversation_mut().clear();
        a.push_question("echo");
        app.run(6).await.unwrap();
        let l = app.world_mut().get_mut::<Learning>(id).unwrap();
        let last = l.experiences().back().unwrap();
        assert_eq!(
            last.feedback,
            Some(if answer == "ok" {
                Feedback::Accepted
            } else {
                Feedback::Rejected
            })
        );
        if answer == "ok" {
            assert!(l.learn_fact(
                last.key(),
                Claim {
                    scope: Scope::Personal,
                    key: "status".into(),
                    value: "ok".into(),
                    source: format!("source-{}", completed % 2),
                    importance: 10
                }
            ));
        }
        assert!(l.experiences().len() <= 64);
        completed += 1;
        if let Some(dir) = &metrics {
            let counters = app.world().resource::<Observer>().unwrap().snapshot();
            let h = monitor.observe(counters, task_start.elapsed(), answer == "ok");
            if completed % 250 == 0 {
                h.publish(dir).unwrap();
            }
            last_health = Some(h);
        }
        if completed % 250 == 0 {
            checkpoint.save(app.world()).await.unwrap();
            let observer = metrics.as_ref().map(|_| {
                std::mem::take(app.world_mut().resource_mut::<Observer>().unwrap())
                    .with_retention(512)
            });
            app = runtime().await;
            if let Some(observer) = observer {
                app.insert_resource(observer);
            }
            let restored = checkpoint.restore(app.world_mut()).await.unwrap();
            ids = names.iter().map(|name| restored[*name]).collect();
            let scores: u64 = ids
                .iter()
                .map(|id| {
                    app.world()
                        .get::<WorkerProfile>(*id)
                        .unwrap()
                        .score("echo")
                        .unwrap()
                        .samples
                })
                .sum();
            assert_eq!(scores, completed);
            if pause_ms > 0 && (completed < tasks || start.elapsed() < duration) {
                tokio::time::sleep(Duration::from_millis(pause_ms)).await;
            }
        }
    }
    if let (Some(dir), Some(h)) = (metrics, last_health) {
        h.publish(&dir).unwrap();
    }
    let rollbacks: u64 = ids
        .iter()
        .map(|id| app.world().get::<Learning>(*id).unwrap().stats().rollbacks)
        .sum();
    let windows: u64 = ids
        .iter()
        .map(|id| {
            app.world()
                .get::<Learning>(*id)
                .unwrap()
                .stats()
                .adaptive_windows
                .unwrap()
        })
        .sum();
    assert!(windows >= (completed / 32).saturating_sub(2));
    for &id in &ids {
        let stats = app.world().get::<Learning>(id).unwrap().stats();
        let trials = stats.policy_trials.unwrap();
        assert_eq!(trials.iter().sum::<u64>(), stats.adaptive_windows.unwrap());
        if completed >= 3 * 3 * 32 {
            assert!(trials.iter().all(|&n| n > 0));
        }
    }
    println!(
        "windows={windows} tasks={completed} restores={} rollbacks={rollbacks} elapsed={:?}",
        completed / 250,
        start.elapsed()
    );
}
