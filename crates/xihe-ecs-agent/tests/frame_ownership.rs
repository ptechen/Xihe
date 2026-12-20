//! 帧边界、外部快照与移交取消。
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::time::timeout;
use xihe_ecs_agent::ecs_schedule::{SystemError, system};
use xihe_ecs_agent::*;

const LIMIT: Duration = Duration::from_secs(5);

// 未实现 Clone。发布快照无需复制 World 或将 Clone 加到组件的约束中。
struct Value(usize);

#[tokio::test]
async fn external_snapshots_survive_slot_reuse_without_holding_the_world() {
    let mut app = App::new();
    let first = app.world_mut().spawn_with((Value(1),));
    let values = app.watch(|w| {
        w.query::<(Entity, &Value)>()
            .map(|(id, v)| (id, v.0))
            .collect::<Vec<_>>()
    });
    let old = values.load();
    let commands = app.commands();
    commands.despawn(first);
    commands.spawn((Value(2),));
    commands.insert(first, Value(99));
    assert!(app.busy());
    assert_eq!(
        timeout(LIMIT, app.run(1)).await.unwrap().unwrap(),
        StopReason::Settled
    );
    let latest = values.load();
    assert_eq!(&**old, &[(first, 1)]);
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].0.index(), first.index());
    assert_ne!(latest[0].0, first);
    assert_eq!(latest[0].1, 2);
    assert!(!app.busy());
    assert!(!app.needs_recovery());
}

#[tokio::test]
async fn commands_sent_during_work_are_visible_at_the_next_frame_start() {
    let mut app = App::new();
    let commands = app.commands();
    let count = app.watch(|w| w.count::<Value>());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let resume = Arc::new(tokio::sync::Notify::new());
    let gate = resume.clone();
    app.add_system(SystemSpec::new(
        "pause",
        system("pause", move |ctx| {
            let gate = gate.clone();
            let tx = tx.clone();
            async move {
                let n = ctx.with_view(|w| w.count::<Value>()).await;
                tx.send((ctx.frame_number(), n)).unwrap();
                gate.notified().await;
                assert_eq!(ctx.with_view(|w| w.count::<Value>()).await, n);
                Ok(())
            }
        })
        .with_access(Access::read_component::<Value>()),
    ));
    let producer = async {
        assert_eq!(rx.recv().await, Some((1, 0)));
        commands.spawn((Value(7),));
        resume.notify_one();
        assert_eq!(rx.recv().await, Some((2, 1)));
        // 第二帧尚未发布，观察者看到刚完成的第一帧。
        assert_eq!(*count.load(), 0);
        resume.notify_one();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(app.run(2), producer) })
        .await
        .unwrap();
    assert_eq!(result.unwrap(), StopReason::Settled);
    assert_eq!(*count.load(), 1);
    assert_eq!(app.world().query::<&Value>().next().unwrap().0, 7);
}

#[tokio::test]
async fn pending_external_commands_survive_a_frame_budget() {
    let mut app = App::new();
    let commands = app.commands();
    let mut first = true;
    app.add_system(SystemSpec::new(
        "producer",
        system("producer", move |_| {
            if first {
                commands.spawn((Value(14),));
                first = false;
            }
            async { Ok(()) }
        }),
    ));
    assert_eq!(
        app.run(1).await.unwrap(),
        StopReason::FrameBudget { frames: 1 }
    );
    assert_eq!(app.world().count::<Value>(), 0);
    assert!(app.busy());
    assert_eq!(app.run(1).await.unwrap(), StopReason::Settled);
    assert_eq!(app.world().count::<Value>(), 1);
}

#[tokio::test]
async fn failed_frames_do_not_publish_and_dropped_watchers_stop_running() {
    let mut app = App::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let total = calls.clone();
    let observer = app.watch(move |world| {
        total.fetch_add(1, Ordering::Relaxed);
        world.len()
    });
    let another = observer.clone();
    drop(observer);
    app.commands().spawn((Value(1),));
    app.add_system(SystemSpec::new(
        "failed",
        system("failed", |_| async {
            Err(SystemError::new("failed", "stop"))
        }),
    ));
    assert!(app.run(1).await.is_err());
    assert_eq!(*another.load(), 0);
    assert_eq!(app.world().len(), 1);
    app.schedule_mut().clear();
    app.run(1).await.unwrap();
    assert_eq!(*another.load(), 1);
    drop(another);
    app.run(1).await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn cancelled_reclaim_republishes_the_same_generation_before_the_reader_leaves() {
    let mut world = World::new();
    let id = world.spawn_with((Value(3),));
    let handle = WorldHandle::new(world);
    let active = handle.read().await;
    let mut structural = Box::pin(handle.write());
    assert!(futures::poll!(&mut structural).is_pending());
    let mut new_reader = Box::pin(handle.read());
    assert!(futures::poll!(&mut new_reader).is_pending());
    drop(structural);
    let next = timeout(LIMIT, new_reader).await.unwrap();
    assert_eq!(next.get::<Value>(id).unwrap().0, 3);
    assert_eq!(active.get::<Value>(id).unwrap().0, 3);
    drop((next, active));
    assert!(handle.try_write().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_republication_with_readers_preserves_entities_and_columns() {
    let mut world = World::new();
    let id = world.spawn_with((Value(0),));
    world.insert_resource(0usize);
    let handle = WorldHandle::new(world);
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let handle = handle.clone();
        tasks.spawn(async move {
            for _ in 0..300 {
                let w = handle.read().await;
                assert_eq!(w.resource::<usize>(), Some(&w.get::<Value>(id).unwrap().0));
                assert_eq!(w.count::<Value>(), 1);
                tokio::task::yield_now().await;
            }
        });
    }
    for _ in 0..2 {
        let handle = handle.clone();
        tasks.spawn(async move {
            for _ in 0..100 {
                let mut w = handle.write().await;
                w.get_mut::<Value>(id).unwrap().0 += 1;
                *w.resource_mut::<usize>().unwrap() += 1;
                let tmp = w.spawn_with((Value(99),));
                assert!(w.despawn(tmp));
                drop(w);
                tokio::task::yield_now().await;
            }
        });
    }
    timeout(LIMIT, async {
        while let Some(outcome) = tasks.join_next().await {
            outcome.unwrap();
        }
    })
    .await
    .expect("all frame transitions must drain");
    let world = handle.try_read().unwrap();
    assert_eq!(world.get::<Value>(id).unwrap().0, 200);
    assert_eq!(world.resource::<usize>(), Some(&200));
}

#[tokio::test]
async fn managed_commit_cancellation_does_not_consume_the_queue() {
    let mut app = App::new();
    let id = app.world_mut().spawn_with((Value(3),));
    app.add_system(SystemSpec::new(
        "cancel",
        system("cancel", move |ctx| async move {
            assert!(ctx.world.try_write().is_none());
            let view = ctx.world.read().await;
            ctx.commands.insert(id, Value(7));
            let mut pending = Box::pin(ctx.apply_commands());
            assert!(futures::poll!(&mut pending).is_pending());
            // 让驱动器接收请求并开始等待视图归还。
            tokio::task::yield_now().await;
            drop(pending);
            let other = ctx.world.read().await;
            assert_eq!(other.get::<Value>(id).unwrap().0, 3);
            assert_eq!(ctx.pending_commands(), 1);
            drop((view, other));
            assert_eq!(ctx.apply_commands().await, 1);
            Ok(())
        }),
    ));
    timeout(LIMIT, app.run(1)).await.unwrap().unwrap();
    assert_eq!(app.world().get::<Value>(id).unwrap().0, 7);
}

#[tokio::test]
async fn managed_registration_and_deferred_columns_cross_the_same_frame_boundary() {
    let mut app = App::new();
    let id = app.world_mut().spawn();
    app.add_system(SystemSpec::new(
        "register",
        system("register", move |ctx| async move {
            ctx.insert_resource(42usize).await;
            ctx.commands.insert(id, Value(10));
            Ok(())
        }),
    ));
    app.schedule_mut().plan(
        "read",
        [SystemSpec::compute(
            "read",
            Access::read_resource::<usize>().and_write_component::<Value>(),
            move |view, _| {
                let n = *view.resource::<usize>().unwrap();
                view.get_mut::<Value>(id).unwrap().0 += n;
                Ok(())
            },
        )],
    );
    let snapshot = app.watch(move |world| world.get::<Value>(id).map(|v| v.0));
    timeout(LIMIT, app.run(1)).await.unwrap().unwrap();
    assert_eq!(*snapshot.load(), Some(52));
}

#[tokio::test]
async fn command_panics_are_isolated_and_return_all_columns() {
    let mut app = App::new();
    let id = app.world_mut().spawn_with((Value(5),));
    app.schedule_mut().isolate_system_errors();
    app.add_system(SystemSpec::new(
        "fault",
        system("fault", |ctx| async move {
            ctx.enqueue(|_| panic!("commit fault"));
            ctx.apply_commands().await;
            Ok(())
        }),
    ));
    app.add_system(SystemSpec::new(
        "after",
        system("after", move |ctx| async move {
            ctx.world
                .with_component_mut::<Value, _>(id, |v| v.unwrap().0 += 1)
                .await;
            Ok(())
        }),
    ));
    timeout(LIMIT, app.run(1)).await.unwrap().unwrap();
    assert_eq!(app.schedule_mut().failed_labels(), ["fault"]);
    assert_eq!(app.world().get::<Value>(id).unwrap().0, 6);
}

#[tokio::test]
async fn managed_mixed_flush_with_empty_local_buffer_skips_sibling_commands() {
    let mut app = App::new();
    app.insert_resource(Value(0)).add_system(SystemSpec::new(
        "before",
        system("before", |ctx| async move {
            ctx.enqueue(|w| w.resource_mut::<Value>().unwrap().0 = 1);
            Ok(())
        }),
    ));
    app.schedule_mut()
        .parallel(
            "mixed",
            [
                SystemSpec::compute("compute", Access::empty(), |_, _| Ok(())),
                SystemSpec::new(
                    "sibling",
                    system("sibling", |ctx| async move {
                        ctx.enqueue(|w| w.resource_mut::<Value>().unwrap().0 = 2);
                        Ok(())
                    }),
                )
                .with_access(Access::empty()),
                SystemSpec::new(
                    "flush",
                    system("flush", |ctx| async move {
                        assert_eq!(ctx.pending_commands(), 0);
                        assert_eq!(ctx.apply_commands().await, 1);
                        assert_eq!(ctx.with_view(|v| v.resource::<Value>().unwrap().0).await, 1);
                        Ok(())
                    }),
                )
                .with_access(Access::read_resource::<Value>()),
            ],
        )
        .unwrap();
    timeout(LIMIT, app.run(1)).await.unwrap().unwrap();
    assert_eq!(app.world().resource::<Value>().unwrap().0, 2);
}

#[tokio::test]
async fn typed_commits_publish_new_indices_while_unrelated_views_keep_their_generation() {
    let mut world = World::new();
    let id = world.spawn_with((Value(1),));
    world.insert_resource(0u32);
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut old = ctx.world.view(&Access::write_resource::<u32>()).await;
    ctx.commands.despawn(id);
    ctx.commands.spawn((Value(7),));
    assert_eq!(timeout(LIMIT, ctx.apply_commands()).await.unwrap(), 2);
    assert!(old.is_alive(id));
    timeout(LIMIT, ctx.insert_resource(3usize)).await.unwrap();
    *old.resource_mut::<u32>().unwrap() = 9;
    let latest = ctx
        .world
        .view(&Access::read_component::<Value>().and_read_resource::<usize>())
        .await;
    let next = latest.single::<Value>().unwrap();
    assert_ne!(next, id);
    assert_eq!(latest.get::<Value>(next).unwrap().0, 7);
    assert_eq!(latest.resource::<usize>(), Some(&3));
    drop(latest);
    // 全量回收仍需等待最早一代的借用，后续写入必须保留其结果。
    assert!(ctx.world.try_write().is_none());
    drop(old);
    let world = ctx.world.try_write().unwrap();
    assert_eq!(world.resource::<u32>(), Some(&9));
    assert!(!world.is_alive(id));
}

#[tokio::test]
async fn incremental_shard_edits_keep_dense_order_and_refresh_queued_readers() {
    let mut world = World::new();
    let a = world.spawn_with((Value(1),));
    let b = world.spawn_with((Value(2),));
    let c = world.spawn();
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut first = ctx
        .world
        .view(&Access::write_shard::<Value>(Shard::of(a)))
        .await;
    let mut waiting = Box::pin(ctx.world.read());
    assert!(futures::poll!(&mut waiting).is_pending());
    // 另一个类型使等待者持有的旧目录失效。
    ctx.commands.insert(b, 31_u64);
    timeout(LIMIT, ctx.apply_commands()).await.unwrap();
    first.get_mut::<Value>(a).unwrap().0 = 11;
    drop(first);
    let current = timeout(LIMIT, waiting).await.unwrap();
    assert_eq!(current.get::<u64>(b), Some(&31));
    drop(current);
    let held = ctx
        .world
        .view(&Access::read_shard::<Value>(Shard::of(a)))
        .await;
    ctx.commands.remove::<Value>(b);
    ctx.commands.insert(c, Value(3));
    assert_eq!(timeout(LIMIT, ctx.apply_commands()).await.unwrap(), 2);
    assert_eq!(held.get::<Value>(a).unwrap().0, 11);
    let latest = ctx.world.read().await;
    assert_eq!(
        latest
            .query::<(Entity, &Value)>()
            .map(|(e, v)| (e, v.0))
            .collect::<Vec<_>>(),
        [(a, 11), (c, 3)]
    );
}

#[tokio::test]
async fn blocked_typed_commit_leaves_unrelated_views_available_and_cancels_cleanly() {
    let mut world = World::new();
    let a = world.spawn_with((Value(1),));
    let b = world.spawn_with((Value(2),));
    world.insert_resource(7usize);
    let ctx = SystemContext::new(WorldHandle::new(world));
    let held = ctx
        .world
        .view(&Access::read_shard::<Value>(Shard::of(a)))
        .await;
    ctx.commands.insert(a, Value(11));
    let mut flush = Box::pin(ctx.apply_commands());
    assert!(futures::poll!(&mut flush).is_pending());
    timeout(LIMIT, async {
        ctx.world
            .with_component_mut::<Value, _>(b, |v| v.unwrap().0 += 1)
            .await;
        assert_eq!(ctx.with_resource::<usize, _>(|v| v.copied()).await, Some(7));
    })
    .await
    .unwrap();
    drop(flush);
    assert_eq!(ctx.pending_commands(), 1);
    let other = timeout(LIMIT, ctx.world.read()).await.unwrap();
    assert_eq!(other.get::<Value>(a).unwrap().0, 1);
    assert_eq!(other.get::<Value>(b).unwrap().0, 3);
    drop((held, other));
    assert_eq!(ctx.apply_commands().await, 1);
    assert_eq!(ctx.world.read().await.get::<Value>(a).unwrap().0, 11);
}

#[tokio::test]
async fn tuple_spawns_only_need_the_reused_and_new_shards() {
    let mut world = World::new();
    let old = world.spawn_with((Value(3),));
    let spare = world.spawn_with((Value(4),));
    assert!(world.despawn(spare));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let reader = ctx
        .world
        .view(&Access::read_shard::<Value>(Shard::of(old)))
        .await;
    ctx.commands.spawn((Value(5),));
    ctx.commands.spawn((Value(6),));
    assert_eq!(timeout(LIMIT, ctx.apply_commands()).await.unwrap(), 2);
    assert_eq!(reader.len(), 1);
    assert_eq!(reader.get::<Value>(old).unwrap().0, 3);
    let world = ctx.world.read().await;
    assert_eq!(world.len(), 3);
    let values = world
        .query::<(Entity, &Value)>()
        .map(|(e, v)| (e.index(), v.0))
        .collect::<Vec<_>>();
    assert_eq!(values, [(old.index(), 3), (spare.index(), 5), (2, 6)]);
    assert!(!world.is_alive(spare));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_incremental_commits_never_publish_half_a_batch() {
    let mut world = World::new();
    let ids = [
        world.spawn_with((Value(0), 0usize)),
        world.spawn_with((Value(0), 0usize)),
    ];
    let handle = WorldHandle::new(world);
    let mut tasks = tokio::task::JoinSet::new();
    for id in ids {
        let ctx = SystemContext::new(handle.clone());
        tasks.spawn(async move {
            for n in 1..=100 {
                ctx.commands.insert(id, Value(n));
                ctx.commands.insert(id, n);
                assert_eq!(ctx.apply_commands().await, 2);
                tokio::task::yield_now().await;
            }
        });
    }
    for _ in 0..4 {
        let handle = handle.clone();
        tasks.spawn(async move {
            for _ in 0..150 {
                let view = handle.read().await;
                for id in ids {
                    assert_eq!(
                        view.get::<usize>(id),
                        Some(&view.get::<Value>(id).unwrap().0)
                    );
                }
                tokio::task::yield_now().await;
            }
        });
    }
    timeout(LIMIT, async {
        while let Some(result) = tasks.join_next().await {
            result.unwrap();
        }
    })
    .await
    .expect("contending commits and shared readers must drain");
    let world = handle.try_write().unwrap();
    for id in ids {
        assert_eq!(world.get::<Value>(id).unwrap().0, 100);
        assert_eq!(world.get::<usize>(id), Some(&100));
    }
}
