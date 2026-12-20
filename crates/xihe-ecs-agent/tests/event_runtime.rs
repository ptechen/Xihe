//! 常驻驱动、到期通知和稀疏查询。
use std::time::Duration;
use tokio::time::timeout;
use xihe_ecs_agent::*;

#[tokio::test]
async fn frame_cadence_preserves_one_mark_across_event_budgets() {
    let mut app = App::new();
    let id = app.world_mut().spawn_with((0u32,));
    app.add_system(SystemSpec::on_wake::<u32>("fast", |_, v, _| *v += 1));
    app.add_system(SystemSpec::on_wake::<u32>("slow", |_, v, _| *v += 10).every_frames(2));
    app.wakes().mark(id);
    app.run_events(1).await.unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&1));
    timeout(Duration::from_secs(1), app.run_events(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&11));
    assert!(futures::poll!(Box::pin(app.run_events(1))).is_pending());
}

#[tokio::test(start_paused = true)]
async fn timed_parallel_listener_coalesces_marks_and_wakes_when_due() {
    let mut app = App::new();
    let id = app.world_mut().spawn_with((0u32,));
    app.add_system(SystemSpec::on_wake::<u32>("fast", |_, v, _| *v += 1));
    app.schedule_mut()
        .parallel(
            "listeners",
            [SystemSpec::on_wake::<u32>("slow", |_, v, _| *v += 10).every_millis(100)],
        )
        .unwrap();
    let wakes = app.wakes();
    let start = tokio::time::Instant::now();
    for expected in [11, 12, 13] {
        wakes.mark(id);
        app.run_events(1).await.unwrap();
        assert_eq!(app.world().get::<u32>(id), Some(&expected));
    }
    timeout(Duration::from_secs(1), app.run_events(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&23));
    assert!(start.elapsed() >= Duration::from_millis(100));
    assert!(futures::poll!(Box::pin(app.run_events(1))).is_pending());
}

#[tokio::test]
async fn deferred_wakes_merge_new_ids_and_skip_recycled_slots() {
    let mut app = App::new();
    let [old, kept, fresh] = [(); 3].map(|_| app.world_mut().spawn_with((0u32,)));
    app.add_system(SystemSpec::on_wake::<u32>("slow", |_, v, _| *v += 1).every_frames(2));
    let wakes = app.wakes();
    wakes.mark(old);
    wakes.mark(kept);
    app.run_events(1).await.unwrap();
    app.world_mut().despawn(old);
    let replacement = app.world_mut().spawn_with((0u32,));
    assert_eq!(app.run(1).await.unwrap(), StopReason::Settled);
    assert_eq!(app.world().get::<u32>(kept), Some(&0));
    wakes.mark(kept);
    wakes.mark(fresh);
    app.run_events(1).await.unwrap();
    assert_eq!(app.world().get::<u32>(replacement), Some(&0));
    assert_eq!(app.world().get::<u32>(kept), Some(&1));
    assert_eq!(app.world().get::<u32>(fresh), Some(&1));
}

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
    use xihe_ecs_agent::ecs_schedule::system;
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
    app.add_system(SystemSpec::on_wake::<u32>("slow", |_, v, _| *v += 10).every_frames(2));
    wakes.mark(id);
    assert!(
        timeout(Duration::from_millis(30), app.run_events(1))
            .await
            .is_err()
    );
    assert_eq!(wakes.pending(), 1);
    assert!(wakes.cancel(id));
    // 已取消的批次不能在周期处理器中还留有副本。
    app.commands().spawn((1u8,));
    app.run_events(1).await.unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&0));
    wakes.mark(id);
    app.run_events(1).await.unwrap();
    assert_eq!(app.world().get::<u32>(id), Some(&1));
    assert_eq!(app.run(1).await.unwrap(), StopReason::Settled);
}

#[tokio::test]
async fn stopping_before_wake_requeues_but_stopping_after_dispatch_consumes_the_batch() {
    for separate_stage in [false, true] {
        check_stopped_frame(separate_stage).await;
    }
}

async fn check_stopped_frame(separate_stage: bool) {
    use xihe_ecs_agent::ecs_schedule::system;
    let mut app = App::new();
    let id = app.world_mut().spawn_with((0u32,));
    let wakes = app.wakes();
    let mut first = true;
    app.add_system(SystemSpec::new(
        "pause",
        system("pause", move |ctx| {
            if std::mem::take(&mut first) {
                ctx.stop("before wake");
            }
            async { Ok(()) }
        }),
    ));
    // 被前置系统跳过时不能消耗本次定时执行机会。
    let wake = SystemSpec::on_wake::<u32>("count", |_, v, _| *v += 1).every_millis(60_000);
    if separate_stage {
        app.schedule_mut().add_all([wake]);
    } else {
        app.add_system(wake);
    }
    app.add_system(SystemSpec::new(
        "end",
        system("end", |ctx| async move {
            ctx.stop("after wake");
            Ok(())
        }),
    ));
    wakes.mark(id);
    assert!(matches!(
        app.run_events(1).await.unwrap(),
        StopReason::Stopped { .. }
    ));
    assert_eq!(app.world().get::<u32>(id), Some(&0));
    assert_eq!(wakes.pending(), 1);
    app.reset_stop_token();
    let reason = timeout(Duration::from_secs(2), app.run_events(1))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(reason, StopReason::Stopped { .. }));
    assert_eq!(app.world().get::<u32>(id), Some(&1));
    assert_eq!(wakes.pending(), 0);
}

#[tokio::test]
async fn profile_sparse_agent_frames_at_scale() {
    let mut app = App::new();
    let wakes = app.wakes();
    app.schedule_mut().profile_frames(true);
    app.add_system(SystemSpec::on_wake::<u32>("update", |_, count, _| {
        *count += 1
    }));
    let agents: Vec<_> = (0..10_000)
        .map(|i| {
            app.world_mut()
                .spawn_with((ReactAgent::new(format!("worker-{i}"), ""), 0u32))
        })
        .collect();
    for stride in [100, 10, 1] {
        for id in agents.iter().step_by(stride) {
            wakes.mark(*id);
        }
        app.run_events(1).await.unwrap();
        let timing = app.schedule_mut().frame_timing().unwrap();
        assert!(timing.selection <= timing.elapsed);
        assert_eq!(timing.due, 1);
        println!(
            "{} notifications on 10000 agents: {timing:?}",
            agents.len() / stride
        );
    }
    assert_eq!(app.world().query::<&u32>().sum::<u32>(), 11_100);
}
