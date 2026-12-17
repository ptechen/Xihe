//! 常驻驱动、到期通知和稀疏查询。
use std::time::Duration;
use tokio::time::timeout;
use xihe::*;

#[tokio::test]
async fn sparse_wakes_coalesce_and_survive_slot_reuse() {
    let mut app = App::new();
    let ids: Vec<_> = (0..100_000)
        .map(|_| app.world_mut().spawn_with((0u32,)))
        .collect();
    let queue = app.wakes();
    for &id in ids.iter().step_by(1000) {
        queue.mark(id);
        queue.mark(id);
    }
    assert_eq!(queue.pending(), 100);
    app.world_mut().despawn(ids[0]);
    let replacement = app.world_mut().spawn_with((0u32,));
    app.add_system(SystemSpec::on_wake::<u32>("dirty", |_, v, _| *v += 1));
    app.add_system(SystemSpec::on_wake::<u32>("second", |_, v, _| *v += 2));
    assert_eq!(
        app.run_events(1).await.unwrap(),
        StopReason::FrameBudget { frames: 1 }
    );
    assert_eq!(app.world().get::<u32>(replacement), Some(&0));
    assert_eq!(app.world().query::<&u32>().filter(|v| *v == 3).count(), 99);
    assert_eq!(queue.pending(), 0);
}

#[tokio::test]
async fn idle_sleep_is_interruptible_and_earlier_deadlines_win() {
    let mut app = App::new();
    let id = app.world_mut().spawn_with((0u32,));
    let wake = app.wakes();
    app.add_system(SystemSpec::on_wake::<u32>("count", |_, v, _| *v += 1));
    wake.after(id, Duration::from_secs(100));
    assert!(wake.cancel(id));
    let mut idle = Box::pin(app.run_events(1));
    assert!(futures::poll!(&mut idle).is_pending());
    wake.after(id, Duration::from_secs(100));
    assert!(futures::poll!(&mut idle).is_pending());
    wake.after(id, Duration::from_millis(3));
    timeout(Duration::from_secs(2), idle)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&1));
    let commands = app.commands();
    let mut idle = Box::pin(app.run_events(1));
    assert!(futures::poll!(&mut idle).is_pending());
    commands.insert_and_wake(id, 8u32, &wake);
    timeout(Duration::from_secs(2), idle)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&9));
    let stop = app.stop_token().clone();
    let mut idle = Box::pin(app.run_events(1));
    assert!(futures::poll!(&mut idle).is_pending());
    stop.stop("shutdown");
    assert!(matches!(idle.await.unwrap(), StopReason::Stopped { .. }));
}

#[tokio::test]
async fn aborted_frame_requeues_events_and_normal_run_keeps_settling() {
    use xihe::ecs_schedule::system;
    let mut app = App::new();
    let id = app.world_mut().spawn_with((0u32,));
    let wakes = app.wakes();
    let attempts = std::sync::atomic::AtomicUsize::new(0);
    app.add_system(SystemSpec::new(
        "gate",
        system("gate", move |_| {
            let first = attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0;
            async move {
                if first {
                    std::future::pending::<()>().await;
                }
                Ok(())
            }
        }),
    ));
    app.add_system(SystemSpec::on_wake::<u32>("count", |_, v, _| *v += 1));
    wakes.mark(id);
    assert!(
        timeout(Duration::from_millis(30), app.run_events(1))
            .await
            .is_err()
    );
    assert_eq!(wakes.pending(), 1);
    app.run_events(1).await.unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&1));
    assert_eq!(app.run(1).await.unwrap(), StopReason::Settled);
}
