//! 调度器、分列借用和阶段边界的集成测试。
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use tokio::time::timeout;
use xihe::ecs_schedule::{SysResult, system};
use xihe::*;

#[derive(Debug, PartialEq)]
struct Position(i32);
#[derive(Debug, PartialEq)]
struct Velocity(i32);

fn setup() -> (SystemContext, Entity) {
    let mut world = World::new();
    let entity = world.spawn_with((Position(1), Velocity(2)));
    world.insert_resource(Position(10));
    world.insert_resource(Velocity(20));
    (SystemContext::new(WorldHandle::new(world)), entity)
}

// 两个系统各持有实际可写引用后再握手。串行执行会明确失败，不会让测试一直挂住。
fn rendezvous() -> (impl Fn() + Sync + Send, impl Fn() + Sync + Send) {
    let (a, rx_a) = mpsc::channel();
    let (b, rx_b) = mpsc::channel();
    let side = |tx: mpsc::Sender<std::thread::ThreadId>,
                rx: mpsc::Receiver<std::thread::ThreadId>| {
        let rx = Mutex::new(rx);
        move || {
            let id = std::thread::current().id();
            tx.send(id).unwrap();
            assert_ne!(
                rx.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap(),
                id
            );
        }
    };
    (side(a, rx_b), side(b, rx_a))
}

#[tokio::test]
async fn different_columns_on_one_entity_are_writable_on_different_threads() {
    let (ctx, entity) = setup();
    let (first, second) = rendezvous();
    let mut schedule = Schedule::new();
    schedule
        .parallel(
            "update",
            [
                SystemSpec::compute(
                    "position",
                    Access::write_component::<Position>().and_read_resource::<Velocity>(),
                    move |view, commands| {
                        assert!(view.resource::<Position>().is_none());
                        view.edit_with::<Position, _>(|id, pos, other| {
                            first();
                            pos.0 += other.resource::<Velocity>().unwrap().0;
                            commands.insert(id, String::from("new"));
                        });
                        assert!(!view.contains::<String>(entity));
                        Ok(())
                    },
                ),
                SystemSpec::compute(
                    "velocity",
                    Access::write_component::<Velocity>().and_write_resource::<Position>(),
                    move |view, _| {
                        let velocity = view.get_mut::<Velocity>(entity).unwrap();
                        second();
                        velocity.0 *= 2;
                        view.resource_mut::<Position>().unwrap().0 += 1;
                        Ok(())
                    },
                ),
            ],
        )
        .unwrap();
    schedule.execute(&ctx).await.unwrap();
    let world = ctx.world.read().await;
    assert_eq!(world.get::<Position>(entity), Some(&Position(21)));
    assert_eq!(world.get::<Velocity>(entity), Some(&Velocity(4)));
    assert_eq!(world.resource::<Position>(), Some(&Position(11)));
    assert_eq!(world.get::<String>(entity).unwrap(), "new");
}

#[tokio::test]
async fn different_resources_can_be_written_concurrently() {
    let (ctx, _) = setup();
    let (first, second) = rendezvous();
    let mut schedule = Schedule::new();
    schedule
        .parallel(
            "resources",
            [
                SystemSpec::compute(
                    "position",
                    Access::write_resource::<Position>(),
                    move |view, _| {
                        let p = view.resource_mut::<Position>().unwrap();
                        first();
                        p.0 += 1;
                        Ok(())
                    },
                ),
                SystemSpec::compute(
                    "velocity",
                    Access::write_resource::<Velocity>(),
                    move |view, _| {
                        let v = view.resource_mut::<Velocity>().unwrap();
                        second();
                        v.0 += 1;
                        Ok(())
                    },
                ),
            ],
        )
        .unwrap();
    schedule.execute(&ctx).await.unwrap();
    assert_eq!(
        ctx.world.read().await.resource::<Position>(),
        Some(&Position(11))
    );
    assert_eq!(
        ctx.world.read().await.resource::<Velocity>(),
        Some(&Velocity(21))
    );
}

#[tokio::test]
async fn runtime_conflicts_block_only_the_affected_column() {
    let (ctx, entity) = setup();
    let read = Access::read_component::<Position>();
    let write = Access::write_component::<Position>();
    assert!(read.conflicts(&write));
    assert!(Access::read::<Position>().conflicts(&write));
    assert!(!Access::write_resource::<Position>().conflicts(&write));
    assert!(
        !Access::read_only()
            .and_write_resource::<Position>()
            .conflicts(&read)
    );
    let first = ctx.world.view(&read).await;
    let second = ctx.world.view(&read).await;
    let mut waiting = Box::pin(ctx.world.view(&write));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(first);
    assert!(futures::poll!(&mut waiting).is_pending());
    assert_eq!(ctx.insert_resource(Position(7)).await, Some(Position(10)));
    drop(second);
    let mut writer = waiting.await;
    assert!(ctx.world.try_read().is_none());
    assert!(ctx.world.try_write().is_none());
    assert!(futures::poll!(Box::pin(ctx.world.view(&read))).is_pending());
    writer.get_mut::<Position>(entity).unwrap().0 = 3;
    drop(writer);
    assert_eq!(
        ctx.world.try_read().unwrap().get::<Position>(entity),
        Some(&Position(3))
    );
}

#[tokio::test]
async fn cancelling_a_waiting_batch_unblocks_readers_and_preserves_commands() {
    let (ctx, entity) = setup();
    let lock = ctx.world.view(&Access::write_resource::<Velocity>()).await;
    let both = Access::write_resource::<Velocity>().and_write_component::<Position>();
    let mut waiting = Box::pin(ctx.world.view(&both));
    assert!(futures::poll!(&mut waiting).is_pending());
    let read = Access::read_component::<Position>();
    assert!(futures::poll!(Box::pin(ctx.world.view(&read))).is_pending());
    drop(waiting);
    let pos = ctx.world.view(&read).await;
    ctx.commands.despawn(entity);
    ctx.commands.spawn((Position(99),));
    ctx.commands.insert(entity, Position(-1));
    ctx.commands.remove::<Position>(entity);
    let mut flush = Box::pin(ctx.apply_commands());
    assert!(futures::poll!(&mut flush).is_pending());
    drop(flush);
    assert_eq!(ctx.pending_commands(), 4);
    assert_eq!(pos.get::<Position>(entity), Some(&Position(1)));
    drop(pos);
    drop(lock);
    assert_eq!(ctx.apply_commands().await, 4);
    let world = ctx.world.read().await;
    let replacement = world.single::<Position>().unwrap();
    assert_eq!(replacement.index(), entity.index());
    assert_ne!(replacement, entity);
    assert!(world.get::<Position>(entity).is_none());
    assert_eq!(world.get::<Position>(replacement), Some(&Position(99)));
}

#[tokio::test]
async fn system_spec_overrides_control_queries_and_read_only_writes_are_rejected() {
    let (ctx, entity) = setup();
    let mut schedule = Schedule::new();
    let inspect = system("inspect", move |ctx| async move {
        ctx.with_view(|world| {
            assert!(world.resource::<Position>().is_none());
            assert_eq!(world.query::<(&Position, &Velocity)>().count(), 1);
            world.get_mut::<Position>(entity).unwrap().0 = 8;
        })
        .await;
        Ok(())
    });
    schedule.add(
        SystemSpec::new("inspect", inspect).with_access(
            Access::read_component::<Position>()
                .and_read_component::<Velocity>()
                .and_write_component::<Position>(),
        ),
    );
    schedule.add(SystemSpec::compute(
        "invalid",
        Access::read_component::<Position>(),
        move |world, _| {
            world.get_mut::<Position>(entity).unwrap().0 = 11;
            Ok(())
        },
    ));
    assert_eq!(schedule.execute(&ctx).await.unwrap_err().name, "invalid");
    let mut world = ctx.world.try_write().unwrap();
    assert_eq!(world.get::<Position>(entity), Some(&Position(8)));
    world.insert(entity, Position(12));
}

#[tokio::test]
async fn react_can_finish_while_an_unrelated_column_is_write_locked() {
    let (ctx, _) = setup();
    let worker = ctx
        .with_world_mut(|world| {
            world.insert_resource(Work::new());
            world.insert_resource(LlmService::from_provider(MockProvider::tool_then_answer(
                "echo",
                serde_json::json!({"text":"hi"}),
                "done",
            )));
            let mut registry = ToolRegistry::new();
            registry.register(EchoTool);
            world.insert_resource(registry);
            world.spawn_with((ReactAgent::new("worker", "").ask("hello"),))
        })
        .await;
    let unrelated = ctx
        .world
        .view(&Access::write_component::<Position>().and_write_resource::<Velocity>())
        .await;
    let result: SysResult = timeout(Duration::from_secs(2), React::new().run(ctx.clone()))
        .await
        .expect("unrelated writer must not block ReAct");
    result.unwrap();
    assert!(
        ctx.world
            .with_component::<ReactAgent, _>(worker, |agent| agent.unwrap().answer()
                == Some("done"))
            .await
    );
    drop(unrelated);
}

#[tokio::test]
async fn cancelled_compute_releases_its_view_without_publishing_late_commands() {
    let (ctx, entity) = setup();
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let (resume, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let mut schedule = Schedule::new();
    schedule.add(SystemSpec::compute(
        "compute",
        Access::write_component::<Position>(),
        move |view, commands| {
            signal.notify_one();
            wait.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            view.get_mut::<Position>(entity).unwrap().0 = 42;
            commands.despawn(entity);
            Ok(())
        },
    ));
    {
        let execute = schedule.execute(&ctx);
        tokio::select! {
            result = execute => panic!("computation returned before resume: {result:?}"),
            _ = started.notified() => {}
        }
    }
    assert!(ctx.world.try_write().is_none());
    resume.send(()).unwrap();
    let world = timeout(Duration::from_secs(3), ctx.world.write())
        .await
        .unwrap();
    assert_eq!(world.get::<Position>(entity), Some(&Position(42)));
    assert_eq!(ctx.pending_commands(), 0);
}

#[tokio::test]
async fn default_schedule_flushes_successful_commands_even_on_stop() {
    let (ctx, entity) = setup();
    let mut schedule = Schedule::default();
    schedule.isolate_system_errors();
    schedule.add(SystemSpec::compute(
        "failed",
        Access::empty(),
        move |_, commands| {
            commands.despawn(entity);
            Err("failed".into())
        },
    ));
    schedule.add(SystemSpec::compute(
        "success",
        Access::empty(),
        move |_, commands| {
            commands.insert(entity, Position(55));
            Ok(())
        },
    ));
    schedule.add(SystemSpec::new(
        "stop",
        system("stop", |ctx| async move {
            ctx.stop("done");
            Ok(())
        }),
    ));
    schedule.execute(&ctx).await.unwrap();
    assert_eq!(ctx.pending_commands(), 0);
    assert_eq!(
        ctx.world.read().await.get::<Position>(entity),
        Some(&Position(55))
    );
}

#[tokio::test]
async fn routing_and_resident_graph_progress_with_an_unrelated_writer() {
    let (ctx, _) = setup();
    let roster = ctx
        .with_world_mut(|world| {
            let mut roster = Roster::new();
            roster.spawn(world, "route", ReactAgent::new("one", ""));
            roster.spawn(world, "graph", ReactAgent::new("two", ""));
            world.insert_resource(Work::new());
            let mut graph = TaskGraph::default();
            graph.add(GraphTask::new("job", "two", "hello")).unwrap();
            world.insert_resource(graph);
            roster
        })
        .await;
    let unrelated = ctx.world.view(&Access::write_component::<Position>()).await;
    timeout(Duration::from_secs(2), async {
        let mut route =
            RouteTask::new(Router::new().when_contains("route", "one"), roster, "route");
        route.run(ctx.clone()).await.unwrap();
        GraphDriver.run(ctx.clone()).await.unwrap();
        let mut check = system("check", |ctx| async move {
            ctx.with_view(|view| {
                assert_eq!(
                    view.resource::<TaskGraph>().unwrap().state("job"),
                    Some(&TaskState::Running)
                );
                assert!(view.resource::<Velocity>().is_none());
                assert_eq!(
                    view.query::<&ReactAgent>()
                        .filter(|agent| agent.status() == AgentStatus::Working)
                        .count(),
                    2
                );
            })
            .await;
            Ok(())
        })
        .with_access(Access::read_resource::<TaskGraph>().and_read_component::<ReactAgent>());
        check.call(ctx.clone()).await.unwrap();
    })
    .await
    .expect("routing does not require structural access");
    drop(unrelated);
}

#[tokio::test]
async fn clearing_before_a_flush_cannot_redirect_stale_commands() {
    let (ctx, old) = setup();
    ctx.commands.insert(old, Position(42));
    ctx.commands.remove::<Velocity>(old);
    ctx.commands.despawn(old);
    let new = ctx
        .with_world_mut(|world| {
            world.clear();
            world.spawn_with((Position(3), Velocity(4)))
        })
        .await;
    assert_eq!(new.index(), old.index());
    assert_ne!(new.generation(), old.generation());
    ctx.apply_commands().await;
    let world = ctx.world.read().await;
    assert_eq!(world.get::<Position>(new), Some(&Position(3)));
    assert_eq!(world.get::<Velocity>(new), Some(&Velocity(4)));
}

#[tokio::test]
async fn graph_creates_a_child_atomically_and_polls_it_without_exclusive_access() {
    let (ctx, _) = setup();
    let mut graph = TaskGraph::new(1);
    graph
        .add(GraphTask::child("job", "lead", "q"))
        .unwrap()
        .add(GraphTask::child("next", "lead", "q2"))
        .unwrap();
    ctx.with_world_mut(|world| {
        world.insert_resource(Work::new());
        world.insert_resource(graph);
        world.spawn_with((ReactAgent::new("lead", ""),));
    })
    .await;
    let unrelated = ctx.world.view(&Access::write_component::<Position>()).await;
    let mut driver = GraphDriver;
    let mut dispatch = Box::pin(driver.run(ctx.clone()));
    assert!(futures::poll!(&mut dispatch).is_pending());
    drop(dispatch);
    drop(unrelated);
    {
        let world = ctx.world.read().await;
        assert_eq!(world.count::<ReactAgent>(), 1);
        assert_eq!(
            world.resource::<TaskGraph>().unwrap().state("job"),
            Some(&TaskState::Waiting)
        );
    }
    driver.run(ctx.clone()).await.unwrap();
    let unrelated = ctx.world.view(&Access::write_component::<Position>()).await;
    timeout(Duration::from_secs(2), driver.run(ctx.clone()))
        .await
        .expect("polling a busy child must only borrow graph columns")
        .unwrap();
    drop(unrelated);
    let world = ctx.world.read().await;
    assert_eq!(world.count::<ReactAgent>(), 2);
    let graph = world.resource::<TaskGraph>().unwrap();
    assert_eq!(graph.state("job"), Some(&TaskState::Running));
    assert_eq!(graph.state("next"), Some(&TaskState::Waiting));
}

#[tokio::test]
async fn two_writers_edit_the_same_component_type_in_disjoint_shards() {
    let mut world = World::new();
    let a = world.spawn_with((Position(10), Velocity(1)));
    let b = world.spawn_with((Position(20), Velocity(2)));
    let left = Shard::of(a);
    let right = Shard::of(b);
    let (first, second) = rendezvous();
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut schedule = Schedule::new();
    schedule
        .parallel(
            "move",
            [
                SystemSpec::compute(
                    "left",
                    Access::write_shard::<Position>(left).and_read_shard::<Velocity>(left),
                    move |view, _| {
                        assert_eq!(view.query::<&Position>().count(), 1);
                        assert!(view.get_mut::<Position>(b).is_none());
                        view.edit_with::<Position, _>(|id, pos, others| {
                            first();
                            pos.0 += others.get::<Velocity>(id).unwrap().0;
                        });
                        Ok(())
                    },
                ),
                SystemSpec::compute(
                    "right",
                    Access::write_shard::<Position>(right),
                    move |view, _| {
                        let pos = view.get_mut::<Position>(b).unwrap();
                        second();
                        pos.0 *= 2;
                        Ok(())
                    },
                ),
            ],
        )
        .unwrap();
    schedule.execute(&ctx).await.unwrap();
    let world = ctx.world.write().await;
    assert_eq!(world.get::<Position>(a), Some(&Position(11)));
    assert_eq!(world.get::<Position>(b), Some(&Position(40)));
}

#[tokio::test]
async fn shard_conflicts_and_full_queries_preserve_dense_order_after_slot_reuse() {
    let mut world = World::new();
    let entities: Vec<_> = (0..Shard::COUNT * 3)
        .map(|i| world.spawn_with((Position(i as i32),)))
        .collect();
    world.despawn(entities[1]);
    let new = world.spawn_with((Position(777),));
    let order = world
        .query::<(&Position, Entity)>()
        .map(|(_, e)| e)
        .collect::<Vec<_>>();
    let left = Shard::of(entities[0]);
    let right = Shard::of(new);
    let write = Access::write_shard::<Position>(left);
    let read = Access::read_shard::<Position>(right);
    assert!(!write.conflicts(&read));
    assert!(write.conflicts(&Access::read_component::<Position>()));
    assert!(write.conflicts(&Access::write_shard::<Position>(Shard::of(
        entities[Shard::COUNT]
    ))));
    assert!(read.conflicts(&Access::write::<Position>()));
    assert!(!read.conflicts(&Access::write_resource::<Position>()));
    let handle = WorldHandle::new(world);
    let guard = handle.view(&write).await;
    assert_eq!(guard.count::<Position>(), 3);
    assert!(futures::poll!(Box::pin(handle.read())).is_pending());
    assert!(
        futures::poll!(Box::pin(
            handle.with_component::<Position, _>(entities[Shard::COUNT], |_| ())
        ))
        .is_pending()
    );
    handle
        .with_component_mut::<Position, _>(new, |p| p.unwrap().0 += 1)
        .await;
    let other = handle.view(&read).await;
    assert_eq!(other.get::<Position>(new), Some(&Position(778)));
    assert!(other.get::<Position>(entities[1]).is_none());
    drop((guard, other));
    for _ in 0..2 {
        let seen = handle
            .read()
            .await
            .query::<(&Position, Entity)>()
            .map(|(_, e)| e)
            .collect::<Vec<_>>();
        assert_eq!(seen, order);
        let mut edited = Vec::new();
        handle
            .view(&Access::write_component::<Position>())
            .await
            .edit::<Position, _>(|id, _| edited.push(id));
        assert_eq!(edited, order);
        let world = handle.write().await;
        assert_eq!(world.count::<Position>(), order.len());
        assert_eq!(world.get::<Position>(new), Some(&Position(778)));
    }
}

#[tokio::test]
async fn planned_shards_run_together_then_a_full_reader_observes_both_and_ordered_commands() {
    let mut world = World::new();
    let a = world.spawn_with((Position(1),));
    let b = world.spawn_with((Position(2),));
    world.insert_resource(Velocity(3));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let (first, second) = rendezvous();
    let update = |id, signal: Box<dyn Fn() + Send + Sync>, mark: i32| {
        SystemSpec::compute(
            format!("move-{mark}"),
            Access::write_shard::<Position>(Shard::of(id)).and_read_resource::<Velocity>(),
            move |view, commands| {
                let step = view.resource::<Velocity>().unwrap().0;
                signal();
                view.get_mut::<Position>(id).unwrap().0 += step;
                commands.insert(a, mark);
                Ok(())
            },
        )
    };
    let mut schedule = Schedule::new();
    schedule.plan(
        "physics",
        [
            update(a, Box::new(first), 10),
            update(b, Box::new(second), 20),
            SystemSpec::compute(
                "verify",
                Access::read_component::<Position>().and_read_component::<i32>(),
                move |view, _| {
                    assert_eq!(view.get::<Position>(a), Some(&Position(4)));
                    assert_eq!(view.get::<Position>(b), Some(&Position(5)));
                    assert_eq!(view.get::<i32>(a), Some(&20));
                    Ok(())
                },
            ),
        ],
    );
    assert_eq!(
        schedule
            .stages()
            .iter()
            .map(|stage| stage.len())
            .collect::<Vec<_>>(),
        [2, 1]
    );
    schedule.validate().unwrap();
    schedule.execute(&ctx).await.unwrap();
}

#[tokio::test]
async fn planned_batches_honor_external_readers_and_recompute_only_due_access() {
    let (ctx, entity) = setup();
    let mut batch = Schedule::new();
    batch.plan(
        "compute",
        [
            SystemSpec::compute(
                "position",
                Access::write_component::<Position>(),
                move |view, _| {
                    view.get_mut::<Position>(entity).unwrap().0 += 1;
                    Ok(())
                },
            )
            .every_frames(2),
            SystemSpec::compute(
                "velocity",
                Access::write_component::<Velocity>(),
                move |view, _| {
                    view.get_mut::<Velocity>(entity).unwrap().0 += 2;
                    Ok(())
                },
            ),
        ],
    );
    assert!(
        batch
            .insert_after(
                "velocity",
                SystemSpec::compute("bad", Access::read_component::<Velocity>(), |_, _| Ok(()))
            )
            .is_err()
    );
    let mut schedule = Schedule::new();
    schedule.add(SystemSpec::new(
        "barrier",
        system("barrier", |_| async { Ok(()) }),
    ));
    schedule.merge(batch);
    let reader = ctx.world.view(&Access::read_component::<Position>()).await;
    ctx.advance_frame();
    timeout(Duration::from_secs(2), schedule.execute(&ctx))
        .await
        .unwrap()
        .unwrap();
    ctx.advance_frame();
    let mut pending = Box::pin(schedule.execute(&ctx));
    assert!(futures::poll!(&mut pending).is_pending());
    assert_eq!(reader.get::<Position>(entity), Some(&Position(1)));
    drop(reader);
    timeout(Duration::from_secs(2), pending)
        .await
        .unwrap()
        .unwrap();
    let world = ctx.world.read().await;
    assert_eq!(world.get::<Position>(entity), Some(&Position(2)));
    assert_eq!(world.get::<Velocity>(entity), Some(&Velocity(6)));
}

#[tokio::test]
async fn planned_failure_restores_exclusive_shards_and_discards_unpublished_commands() {
    let (ctx, entity) = setup();
    let mut schedule = Schedule::new();
    schedule.plan(
        "failure",
        [
            SystemSpec::compute(
                "good",
                Access::read_resource::<Position>(),
                move |_, commands| {
                    commands.despawn(entity);
                    Ok(())
                },
            ),
            SystemSpec::compute(
                "bad",
                Access::write_shard::<Position>(Shard::of(entity)),
                |view, _| {
                    view.edit::<Position, _>(|_, pos| {
                        pos.0 = 33;
                        panic!("failed after write")
                    });
                    Ok(())
                },
            ),
        ],
    );
    assert_eq!(schedule.execute(&ctx).await.unwrap_err().name, "bad");
    assert_eq!(ctx.pending_commands(), 0);
    let mut world = ctx.world.try_write().unwrap();
    assert_eq!(world.remove::<Position>(entity), Some(Position(33)));
    assert_eq!(world.insert(entity, Position(7)), None);
    drop(world);
    assert_eq!(
        ctx.world.read().await.get::<Position>(entity),
        Some(&Position(7))
    );
}

#[tokio::test]
async fn waiting_writer_precedes_later_readers_and_cancellation_unblocks_the_queue() {
    let (ctx, entity) = setup();
    let a = Access::read_shard::<Position>(Shard::of(entity));
    let b = Access::write_component::<Position>();
    let first = ctx.world.view(&a).await;
    let mut writer = Box::pin(ctx.world.view(&b));
    assert!(futures::poll!(&mut writer).is_pending());
    let mut second = Box::pin(ctx.world.view(&a));
    assert!(futures::poll!(&mut second).is_pending());
    drop(writer);
    let other = timeout(Duration::from_secs(2), second).await.unwrap();
    drop((first, other));
    assert!(ctx.world.try_write().is_some());
}

#[tokio::test]
async fn mixed_read_and_write_permissions_only_edit_the_selected_shards() {
    let (ctx, first) = setup();
    let write = Shard::of(Entity::from_raw(1, 0));
    let access = Access::read_component::<Position>().and_write_shard::<Position>(write);
    assert!(!access.conflicts(&Access::read_shard::<Position>(Shard::of(first))));
    assert!(access.conflicts(&Access::read_shard::<Position>(write)));
    ctx.world
        .view(&access)
        .await
        .edit::<Position, _>(|_, _| panic!("empty write shard"));
    let second = ctx
        .with_world_mut(|world| world.spawn_with((Position(9),)))
        .await;
    let mut view = ctx.world.view(&access).await;
    assert_eq!(view.count::<Position>(), 2);
    view.edit::<Position, _>(|id, position| {
        assert_eq!(id, second);
        position.0 += 1;
    });
    assert_eq!(view.get::<Position>(first), Some(&Position(1)));
    assert_eq!(view.get::<Position>(second), Some(&Position(10)));
}

#[tokio::test]
async fn all_shards_cover_each_entity_once_across_structural_changes() {
    let mut world = World::new();
    let ids: Vec<_> = (0..Shard::COUNT * 5)
        .map(|_| world.spawn_with((Position(0),)))
        .collect();
    let ctx = SystemContext::new(WorldHandle::new(world));
    let mut schedule = Schedule::new();
    schedule.plan(
        "update",
        Shard::all().map(|shard| {
            SystemSpec::compute(
                format!("shard-{}", shard.index()),
                Access::write_shard::<Position>(shard),
                move |view, _| {
                    view.edit::<Position, _>(|id, value| {
                        assert_eq!(Shard::of(id), shard);
                        value.0 += 1;
                    });
                    Ok(())
                },
            )
        }),
    );
    assert_eq!(schedule.stages().len(), 1);
    schedule.execute(&ctx).await.unwrap();
    ctx.commands.despawn(ids[3]);
    ctx.commands.spawn((Position(1),));
    ctx.commands.remove::<Position>(ids[20]);
    ctx.commands.insert(ids[20], Position(1));
    ctx.apply_commands().await;
    let order = ctx
        .world
        .read()
        .await
        .query::<(&Position, Entity)>()
        .map(|(_, id)| id)
        .collect::<Vec<_>>();
    schedule.execute(&ctx).await.unwrap();
    let world = ctx.world.read().await;
    assert_eq!(world.count::<Position>(), ids.len());
    assert_eq!(
        world
            .query::<(&Position, Entity)>()
            .map(|(p, id)| {
                assert_eq!(p.0, 2);
                id
            })
            .collect::<Vec<_>>(),
        order
    );
    assert!(world.get::<Position>(ids[3]).is_none());
}

#[tokio::test]
async fn plan_keeps_async_systems_at_an_explicit_boundary() {
    let (ctx, entity) = setup();
    let mut schedule = Schedule::new();
    schedule.plan(
        "pipeline",
        [
            SystemSpec::compute("prepare", Access::empty(), move |_, commands| {
                commands.insert(entity, String::from("ready"));
                Ok(())
            }),
            SystemSpec::new(
                "async",
                system("async", move |ctx| async move {
                    let snapshot = ctx
                        .with_view(|view| view.get::<String>(entity).unwrap().clone())
                        .await;
                    tokio::task::yield_now().await;
                    ctx.insert_resource(snapshot).await;
                    Ok(())
                })
                .with_access(Access::read_component::<String>().and_write_resource::<String>()),
            ),
            SystemSpec::compute("consume", Access::read_resource::<String>(), |view, _| {
                assert_eq!(view.resource::<String>().unwrap(), "ready");
                Ok(())
            }),
        ],
    );
    assert_eq!(schedule.stages().len(), 3);
    assert!(!schedule.stages()[1].is_parallel());
    schedule.execute(&ctx).await.unwrap();
}
