//! 在本机回环网络验证真实 TLS 连接、工作节点隔离和独占派发。
#![cfg(feature = "cluster")]
use std::time::Duration;
use tokio::net::TcpListener;
use xihe_ecs_agent::{
    LlmService, MockProvider, StrategyRollback, agent_cluster::*, ecs_schedule::StopToken,
};

fn identity(name: &str) -> (Identity, Vec<u8>) {
    let pair = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let der = pair.cert.der().to_vec();
    (
        Identity::new(der.clone(), pair.signing_key.serialize_der()),
        der,
    )
}

#[tokio::test]
async fn cancelled_jobs_do_not_stop_workers() {
    let broker = Coordinator::open(":memory:", Duration::from_millis(900)).unwrap();
    let control = ClusterControl::new(broker.clone(), "text")
        .unwrap()
        .allow_submit()
        .allow_cancel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_key, server_cert) = identity("localhost");
    let (key, certificate) = identity("worker");
    let worker = RemoteWorker::new(addr, "localhost".into(), server_cert, key).unwrap();
    let stop = StopToken::new();
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        broker
            .serve(
                listener,
                server_key,
                vec![Enrollment {
                    worker: "worker".into(),
                    capability: "text".into(),
                    certificate,
                }],
                shutdown,
            )
            .await
    });

    control
        .execute(ClusterAction::Submit {
            id: "single".into(),
            prompt: "single".into(),
        })
        .await
        .unwrap();
    let lost = worker
        .run_once(|job| async {
            let result = control
                .execute(ClusterAction::Cancel { id: job.prompt })
                .await
                .unwrap();
            assert_eq!(result["cancelled"], true);
            Ok("late".into())
        })
        .await
        .unwrap_err();
    assert_eq!(lost.reason, "late result rejected");

    for scaled in [false, true] {
        let ids = ["renew", "complete", "next"].map(|phase| format!("{scaled}-{phase}"));
        for id in &ids {
            control
                .execute(ClusterAction::Submit {
                    id: id.clone(),
                    prompt: id.clone(),
                })
                .await
                .unwrap();
        }
        let done = StopToken::new();
        let execute = |job: Job| {
            let (control, done, ids) = (&control, &done, &ids);
            async move {
                if job.prompt == ids[2] {
                    done.stop("finished next job");
                    return Ok("done".into());
                }
                let result = control
                    .execute(ClusterAction::Cancel {
                        id: job.prompt.clone(),
                    })
                    .await
                    .unwrap();
                assert_eq!(result["cancelled"], true);
                if job.prompt == ids[0] {
                    // 等续租被拒后由节点丢弃该处理器。
                    std::future::pending::<()>().await;
                }
                Ok("late".into())
            }
        };
        let idle = Duration::from_millis(10);
        tokio::time::timeout(Duration::from_secs(5), async {
            if scaled {
                worker.serve_scaled(done.clone(), idle, 1, 1, execute).await
            } else {
                worker.serve(done.clone(), idle, execute).await
            }
        })
        .await
        .unwrap()
        .unwrap();
        for (id, expected) in ids.into_iter().zip(["failed", "failed", "finished"]) {
            let status = control.execute(ClusterAction::Status { id }).await.unwrap();
            assert_eq!(status["state"], expected);
        }
    }
    stop.stop("done");
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn encrypted_workers_are_scoped_and_renew_while_running() {
    let rounds = Negotiation::new("format-v2", 2, 2, Duration::from_millis(150)).unwrap();
    let followup = Negotiation::new("advice-next", 1, 2, Duration::from_millis(250)).unwrap();
    let council = Negotiation::new("advice", 1, 2, Duration::from_millis(250)).unwrap();
    let broker = Coordinator::open(":memory:", Duration::from_millis(900))
        .unwrap()
        .with_topics(
            ["format", r#"["writers","format"]"#]
                .into_iter()
                .chain(rounds.topics().iter().map(String::as_str))
                .chain(council.topics().iter().map(String::as_str))
                .chain(followup.topics().iter().map(String::as_str)),
        )
        .unwrap();
    let server = broker
        .clone()
        .with_controller(
            "ops",
            "text",
            ControlPermissions {
                submit: false,
                manage: true,
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_key, server_cert) = identity("localhost");
    let (ops, ops_cert) = identity("ops");
    let (a, a_cert) = identity("worker-a");
    let (a2, a2_cert) = identity("worker-a2");
    let (b, b_cert) = identity("worker-b");
    let (unregistered, _) = identity("stranger");
    let stop = StopToken::new();
    let shutdown = stop.clone();
    let task = tokio::spawn(async move {
        server
            .serve(
                listener,
                server_key,
                vec![
                    Enrollment {
                        worker: "ops".into(),
                        capability: "text".into(),
                        certificate: ops_cert,
                    },
                    Enrollment {
                        worker: "a".into(),
                        capability: "text".into(),
                        certificate: a_cert,
                    },
                    Enrollment {
                        worker: "a2".into(),
                        capability: "text".into(),
                        certificate: a2_cert,
                    },
                    Enrollment {
                        worker: "b".into(),
                        capability: "math".into(),
                        certificate: b_cert,
                    },
                ],
                shutdown,
            )
            .await
    });
    let worker =
        |key| RemoteWorker::new(addr, "localhost".into(), server_cert.clone(), key).unwrap();
    let a = worker(a);
    let b = worker(b);
    let a2 = worker(a2);
    let ops = worker(ops);
    assert!(!ops.vote("format", "csv", 1).await.unwrap());
    assert!(
        ClusterControl::remote(a.clone(), "text")
            .unwrap()
            .execute(ClusterAction::Capacity)
            .await
            .is_err()
    );
    assert!(
        ClusterControl::remote(ops.clone(), "math")
            .unwrap()
            .execute(ClusterAction::Capacity)
            .await
            .is_err()
    );
    let c = ClusterControl::remote(ops.clone(), "text")
        .unwrap()
        .allow_submit()
        .allow_management();
    assert_eq!(
        c.execute(ClusterAction::Capacity).await.unwrap()["capability"],
        "text"
    );
    let submit = || ClusterAction::Submit {
        id: "test".into(),
        prompt: "test".into(),
    };
    assert!(c.execute(submit()).await.is_err());
    ClusterControl::new(broker.clone(), "text")
        .unwrap()
        .allow_submit()
        .execute(submit())
        .await
        .unwrap();
    assert_eq!(
        c.execute(ClusterAction::Cancel { id: "test".into() })
            .await
            .unwrap()["cancelled"],
        true
    );
    assert!(!a.vote("private", "csv", 1).await.unwrap());
    assert!(a.vote("format", "csv", 2).await.unwrap());
    assert!(!a.vote("format", "json", 1).await.unwrap());
    assert_eq!(a.consensus("format", 2).await.unwrap(), None);
    assert!(a2.vote("format", "csv", 1).await.unwrap());
    assert_eq!(
        a.consensus("format", 2).await.unwrap().as_deref(),
        Some("csv")
    );
    assert_eq!(b.consensus("format", 2).await.unwrap(), None);
    assert!(a2.vote("format", "json", 2).await.unwrap());
    assert_eq!(a.consensus("format", 2).await.unwrap(), None);
    let (yes, no) = tokio::join!(
        rounds.run(&a, |_, _| Some("csv".into()), |v| v == "csv"),
        rounds.run(
            &a2,
            |round, last| {
                assert!(last.is_none());
                Some(if round == 1 { "json" } else { "csv" }.into())
            },
            |_| false
        )
    );
    assert_eq!(yes.unwrap().as_deref(), Some("csv"));
    assert_eq!(no.unwrap(), None);
    // A late voter cannot replace a closed round, including on replay.
    assert!(!a.vote(&rounds.topics()[1], "late", 1).await.unwrap());
    assert_eq!(
        rounds
            .run(&a, |_, _| Some("late".into()), |_| true)
            .await
            .unwrap()
            .as_deref(),
        Some("csv")
    );
    {
        use xihe_ecs_agent::{
            System, SystemContext, World, WorldHandle,
            agent_learning::{MetaRouter, Strategy},
        };
        let mut router = MetaRouter::default();
        for id in ["a", "b"] {
            router.allow(
                "qa",
                Strategy {
                    id: id.into(),
                    model: "local".into(),
                    tools: vec![],
                    planning: "".into(),
                },
            );
        }
        let mut w = World::new();
        w.insert_resource(router);
        let ctx = SystemContext::new(WorldHandle::new(w));
        assert!(
            StrategyCouncil::new(a.clone(), "qa", council.clone(), 0, |_| true)
                .then(1.try_into().unwrap(), council.clone())
                .is_err()
        );
        let mut system = StrategyCouncil::new(a.clone(), "qa", council.clone(), 0, |s| s == "a")
            .then(1.try_into().unwrap(), followup.clone())
            .unwrap();
        system.run(ctx.clone()).await.unwrap();
        assert!(system.wake_when_idle());
        assert_eq!(
            council
                .run(&a2, |_, _| Some("a".into()), |_| true)
                .await
                .unwrap()
                .as_deref(),
            Some("a")
        );
        ctx.with_world_mut(|w| {
            let mut replacement = MetaRouter::default();
            for id in ["0", "a"] {
                replacement.allow(
                    "qa",
                    Strategy {
                        id: id.into(),
                        model: "local".into(),
                        planning: String::new(),
                        tools: vec![],
                    },
                );
            }
            w.insert_resource(replacement);
        })
        .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while system.wake_when_idle() {
                tokio::time::sleep(Duration::from_millis(5)).await;
                system.run(ctx.clone()).await.unwrap();
            }
        })
        .await
        .unwrap();
        system.run(ctx.clone()).await.unwrap();
        assert!(!system.wake_when_idle());
        ctx.with_world_mut(|w| {
            assert_eq!(
                w.resource::<MetaRouter>().unwrap().select("qa").unwrap().id,
                "0"
            );
        })
        .await;
        ctx.with_world_mut(|w|{
            let mut after:MetaRouter=serde_json::from_value(serde_json::json!({"stats":{"qa":{"a":{"trials":1.0,"reward":1.0,"lifetime":1,"accepted":1}}}})).unwrap();
            after.allow("qa",Strategy{id:"a".into(),model:"local".into(),planning:String::new(),tools:vec![]});
            w.insert_resource(after);
        }).await;
        system.run(ctx.clone()).await.unwrap();
        assert!(system.wake_when_idle());
        assert_eq!(
            followup
                .run(&a2, |_, _| Some("a".into()), |_| true)
                .await
                .unwrap()
                .as_deref(),
            Some("a")
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            while system.wake_when_idle() {
                tokio::time::sleep(Duration::from_millis(5)).await;
                system.run(ctx.clone()).await.unwrap();
            }
        })
        .await
        .unwrap();
        system.run(ctx.clone()).await.unwrap();
        assert!(!system.wake_when_idle());
        ctx.with_world_mut(|w| {
            let data = serde_json::to_vec(w.resource::<MetaRouter>().unwrap()).unwrap();
            let mut restored: MetaRouter = serde_json::from_slice(&data).unwrap();
            restored.allow(
                "qa",
                Strategy {
                    id: "a".into(),
                    model: "local".into(),
                    planning: String::new(),
                    tools: vec![],
                },
            );
            w.insert_resource(restored);
        })
        .await;
        let mut restored = StrategyCouncil::new(a.clone(), "qa", followup.clone(), 0, |_| true);
        restored.run(ctx.clone()).await.unwrap();
        assert!(!restored.wake_when_idle());
        let mut triggered = StrategyCouncil::new(a.clone(), "qa", council.clone(), 0, |_| true)
            .on_failures(1.try_into().unwrap());
        triggered.run(ctx.clone()).await.unwrap();
        assert!(!triggered.wake_when_idle());
        ctx.with_world_mut(|w| {
            let mut failed: MetaRouter = serde_json::from_value(serde_json::json!({"stats":{"qa":{
                "a":{"trials":2.0,"reward":1.0,"lifetime":2,"accepted":1}}}}))
            .unwrap();
            failed.allow(
                "qa",
                Strategy {
                    id: "a".into(),
                    model: "local".into(),
                    planning: String::new(),
                    tools: vec![],
                },
            );
            w.insert_resource(failed);
        })
        .await;
        triggered.run(ctx).await.unwrap();
        assert!(triggered.wake_when_idle());
    }
    let (app, author) = verified_team().await;
    let team = xihe_ecs_agent::agent_learning::Scope::Team("writers".into());
    let mut origin = app
        .world()
        .get::<xihe_ecs_agent::Learning>(author)
        .unwrap()
        .clone()
        .with_knowledge([team.clone()], 8, 32);
    let mut receiver = origin.clone();
    let local = receiver.experiences()[0].key();
    let proofs: Vec<_> = origin.experiences().iter().map(|e| e.key()).collect();
    for &proof in &proofs {
        assert!(origin.learn_fact(
            proof,
            xihe_ecs_agent::agent_learning::Claim {
                scope: team.clone(),
                key: "format".into(),
                value: "csv".into(),
                source: "test".into(),
                importance: 1
            }
        ));
    }
    let bridge = KnowledgeBridge::new(a.clone(), "writers", "format", 2).unwrap();
    assert!(!bridge.publish(&origin, 1, |_| false).await.unwrap());
    assert!(bridge.publish(&origin, 1, |_| true).await.unwrap());
    assert_eq!(bridge.proposal().await.unwrap(), None);
    assert!(a2.vote(bridge.topic(), "csv", 1).await.unwrap());
    assert!(!bridge.adopt(&mut receiver, local, |_| false).await.unwrap());
    assert!(
        !bridge
            .adopt(&mut receiver, proofs[0], |_| true)
            .await
            .unwrap()
    );
    assert!(
        bridge
            .adopt(&mut receiver, local, |v| v == "csv")
            .await
            .unwrap()
    );
    assert!(!bridge.adopt(&mut receiver, local, |_| true).await.unwrap());
    assert_eq!(receiver.recall("format", 1)[0].value, "csv");
    let denied = worker(unregistered);
    let job = Job::new("test", "text", "what?");
    assert!(broker.submit(job.clone()).await.unwrap());
    assert!(!broker.submit(job).await.unwrap());
    assert!(
        broker
            .submit(Job::new("test", "text", "other"))
            .await
            .is_err()
    );
    assert!(
        denied
            .run_once(|_| async { panic!("unknown worker") })
            .await
            .is_err()
    );
    assert_eq!(
        b.run_once(|_| async { panic!("wrong capability") })
            .await
            .unwrap(),
        None
    );
    let model = MockProvider::text("answer");
    let llm = LlmService::from_provider(model.clone());
    let (one, two) = tokio::join!(
        a.react_once(llm.clone(), "respond"),
        a.react_once(llm, "respond")
    );
    let claims = [one.unwrap(), two.unwrap()];
    assert_eq!(claims.iter().flatten().count(), 1);
    assert_eq!(model.call_count(), 1);
    assert_eq!(
        broker.status("test").await.unwrap(),
        Some(JobState::Finished("answer".into()))
    );
    broker
        .submit(Job::new("long", "math", "1+1"))
        .await
        .unwrap();
    assert_eq!(
        b.run_once(|job| async move {
            assert_eq!(job.prompt, "1+1");
            tokio::time::sleep(Duration::from_millis(1300)).await;
            Ok("2".into())
        })
        .await
        .unwrap()
        .as_deref(),
        Some("long")
    );
    assert_eq!(
        broker.status("long").await.unwrap(),
        Some(JobState::Finished("2".into()))
    );
    for id in ["p", "q"] {
        broker.submit(Job::new(id, "text", "run")).await.unwrap();
    }
    let drain = StopToken::new();
    let barrier = tokio::sync::Barrier::new(2);
    tokio::time::timeout(
        Duration::from_secs(5),
        a.serve_scaled(drain.clone(), Duration::from_millis(10), 1, 2, |_| async {
            barrier.wait().await;
            drain.stop("drain");
            Ok("done".into())
        }),
    )
    .await
    .unwrap()
    .unwrap();
    for id in ["p", "q"] {
        assert_eq!(
            broker.status(id).await.unwrap(),
            Some(JobState::Finished("done".into()))
        );
    }
    let mut plan = TrainingJob {
        id: "train-v1".into(),
        trainer: "math".into(),
        target: "text".into(),
        dataset: "reviewed".into(),
        parent: None,
    };
    assert!(ops.model_version().await.is_err());
    for revision in 1..=2 {
        let job = plan.job().unwrap();
        broker.submit(job).await.unwrap();
        assert!(
            broker
                .release_training(&plan, |_| true)
                .await
                .unwrap()
                .is_none()
        );
        b.run_once(|job| async move {
            let fit = TrainingJob::parse(&job).unwrap();
            assert_eq!(fit.dataset, "reviewed");
            Ok(format!("model-{revision}"))
        })
        .await
        .unwrap();
        assert!(
            broker
                .release_training(&plan, |_| false)
                .await
                .unwrap()
                .is_none()
        );
        let released = broker
            .release_training(&plan, |v| v == format!("model-{revision}"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(released.revision, revision);
        assert!(
            broker
                .release_training(&plan, |_| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(a.model_version().await.unwrap(), Some(released.clone()));
        assert!(b.model_version().await.unwrap().is_none());
        plan.parent = Some(released);
        plan.id = "train-v2".into();
    }
    let current = plan.parent.unwrap();
    let previous = ModelVersion {
        revision: 1,
        version: "model-1".into(),
    };
    let forged = ModelVersion {
        revision: 1,
        version: "unpublished".into(),
    };
    assert!(
        broker
            .rollback_training("text", &current, &forged, |_| true)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        broker
            .rollback_training("text", &current, &previous, |_| false)
            .await
            .unwrap()
            .is_none()
    );
    let (a1, a2) = tokio::join!(
        broker.rollback_training("text", &current, &previous, |_| true),
        broker.rollback_training("text", &current, &previous, |_| true)
    );
    let restored: Vec<_> = [a1.unwrap(), a2.unwrap()].into_iter().flatten().collect();
    assert_eq!(
        restored,
        [ModelVersion {
            revision: 3,
            version: "model-1".into()
        }]
    );
    assert_eq!(a.model_version().await.unwrap().as_ref(), restored.first());
    assert!(b.model_version().await.unwrap().is_none());
    stop.stop("finished");
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn standby_handles_handshake_disconnect_but_not_invalid_server_identity() {
    let broker = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_key, certificate) = identity("localhost");
    let (worker_key, client_cert) = identity("worker");
    let stop = StopToken::new();
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        broker
            .serve(
                listener,
                server_key,
                vec![Enrollment {
                    worker: "w".into(),
                    capability: "read".into(),
                    certificate: client_cert,
                }],
                shutdown,
            )
            .await
    });

    let cut = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let primary = cut.local_addr().unwrap();
    let disconnect = tokio::spawn(async move {
        let (mut socket, _) = cut.accept().await.unwrap();
        // 收到 ClientHello 后断开，确保 TCP 已连接但尚未发送业务请求。
        assert!(
            tokio::io::AsyncReadExt::read(&mut socket, &mut [0; 4096])
                .await
                .unwrap()
                > 0
        );
    });
    let worker = RemoteWorker::new(primary, "localhost".into(), certificate.clone(), worker_key)
        .unwrap()
        .with_standby(addr);
    assert_eq!(
        worker.run_once(|_| async { unreachable!() }).await.unwrap(),
        None
    );
    disconnect.await.unwrap();

    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (key, _) = identity("other");
    let wrong_name = RemoteWorker::new(addr, "wrong.test".into(), certificate, key)
        .unwrap()
        .with_standby(unused.local_addr().unwrap());
    assert!(
        wrong_name
            .run_once(|_| async { unreachable!() })
            .await
            .is_err()
    );
    assert!(futures::poll!(Box::pin(unused.accept())).is_pending());
    stop.stop("done");
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn standby_uses_the_same_durable_queue_and_stops_after_ack() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("jobs.sqlite");
    let lease = Duration::from_millis(600);
    let primary = Coordinator::open(&file, lease).unwrap();
    let standby = Coordinator::open(&file, lease).unwrap();
    let (server_key, certificate) = identity("localhost");
    let (worker_key, client_cert) = identity("worker");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let unavailable = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = unavailable.local_addr().unwrap();
    drop(unavailable);
    let stop = StopToken::new();
    let shutdown = stop.clone();
    primary
        .submit(Job::new("read", "read", "one"))
        .await
        .unwrap();
    let worker = RemoteWorker::new(endpoint, "localhost".into(), certificate, worker_key)
        .unwrap()
        .with_standby(addr);
    let done = StopToken::new();
    let run = worker.serve(done.clone(), Duration::from_millis(20), |job| {
        done.stop("complete");
        async move {
            // 强制跨过首次租期，既验证续租，也验证最终提交。
            tokio::time::sleep(lease + Duration::from_millis(100)).await;
            Ok(job.prompt)
        }
    });
    tokio::pin!(run);
    // 让工作节点先尝试主节点，再等待备用节点的 TLS 握手。等待期间尚未签发租约。
    tokio::select! {
        biased;
        result = &mut run => panic!("worker exited before standby started: {result:?}"),
        _ = tokio::time::sleep(lease + Duration::from_millis(50)) => {}
    }
    // 领取后主地址可以建立 TCP 连接，但始终不响应 TLS 握手。
    // 后续请求必须优先使用已签发租约的备用节点。
    let silent_primary = TcpListener::bind(endpoint).await.unwrap();
    let task = tokio::spawn(async move {
        standby
            .serve(
                listener,
                server_key,
                vec![Enrollment {
                    worker: "w".into(),
                    capability: "read".into(),
                    certificate: client_cert,
                }],
                shutdown,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(4), run)
        .await
        .unwrap()
        .unwrap();
    assert!(futures::poll!(Box::pin(silent_primary.accept())).is_pending());
    assert_eq!(
        primary.status("read").await.unwrap(),
        Some(JobState::Finished("one".into()))
    );
    stop.stop("done");
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn distributed_graph_restores_remote_result_once_and_runs_local_dependent() {
    use xihe_ecs_agent::{
        App, GraphTask, ReactAgent, ReactPlugin, SqliteCheckpoint, SystemSpec, TaskGraph, TaskState,
    };
    let db = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_key, cert) = identity("localhost");
    let (worker_key, client) = identity("worker");
    let stop = StopToken::new();
    let server = db.clone();
    let shutdown = stop.clone();
    let serving = tokio::spawn(async move {
        server
            .serve(
                listener,
                server_key,
                vec![Enrollment {
                    worker: "one".into(),
                    capability: "read".into(),
                    certificate: client,
                }],
                shutdown,
            )
            .await
    });
    let worker = RemoteWorker::new(addr, "localhost".into(), cert, worker_key).unwrap();
    assert!(
        worker
            .run_once(|_| async { unreachable!() })
            .await
            .unwrap()
            .is_none()
    );
    let available = db.discover(Duration::from_secs(60)).await.unwrap();
    assert_eq!(
        (available[0].capability.as_str(), available[0].workers),
        ("read", 1)
    );
    assert!(worker.suggested_skill().await.unwrap().is_none());
    let (mut publisher, author) = verified_team().await;
    let team = publisher
        .world()
        .resource::<xihe_ecs_agent::TeamExchange>()
        .unwrap()
        .library();
    assert!(db.sync_skill("read", team).await.unwrap());
    publisher.add_system(SystemSpec::new(
        "publish",
        SkillPublisher::new(db.clone(), "read", 1),
    ));
    publisher.run(1).await.unwrap();
    let skill = worker.suggested_skill().await.unwrap().unwrap();
    assert_eq!(skill.tools(), ["echo"]);
    use xihe_ecs_agent::{
        EchoTool, Learning, System, SystemContext, ToolRegistry, World, WorldHandle,
    };
    let mut local = World::new();
    let id = local.spawn_with((Learning::new().require_benchmark(),));
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    local.insert_resource(tools);
    let ctx = SystemContext::new(WorldHandle::new(local));
    let mut subscriber = SkillSubscriber::new(worker.clone(), id, Duration::ZERO);
    subscriber.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        let e = w.get::<Learning>(id).unwrap().evolution();
        assert!(e.active().is_none());
        assert_eq!(e.candidate().unwrap().skill.tools(), ["echo"]);
    })
    .await;
    let mut recipient = xihe_ecs_agent::Learning::new();
    assert!(recipient.propose(skill));
    assert!(recipient.evolution().active().is_none());
    assert!(
        publisher
            .world_mut()
            .get_mut::<Learning>(author)
            .unwrap()
            .rollback()
    );
    publisher.run(1).await.unwrap();
    subscriber.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|w| {
        assert!(
            w.get::<Learning>(id)
                .unwrap()
                .evolution()
                .candidate()
                .is_none()
        )
    })
    .await;
    assert!(worker.suggested_skill().await.unwrap().is_none());
    let mut app = App::new();
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::remote("read", "read", "find facts"))
        .unwrap();
    graph
        .add(GraphTask::new("write", "writer", "write").after("read"))
        .unwrap();
    app.world_mut().spawn_with((ReactAgent::new("writer", ""),));
    let setup = |app: &mut App| {
        let driver =
            ClusterDriver::new(app, db.clone(), "test-run", Duration::from_millis(5)).unwrap();
        app.add_system(SystemSpec::new("distributed", driver));
    };
    app.insert_resource(graph);
    setup(&mut app);
    app.run(3).await.unwrap();
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("read"),
        Some(&TaskState::Running)
    );
    let cp = SqliteCheckpoint::open(":memory:", "team").unwrap();
    cp.save(app.world()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if worker
                .run_once(|job| async move {
                    assert_eq!(job.prompt, "find facts");
                    Ok("verified fact".into())
                })
                .await
                .unwrap()
                .is_some()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(app);
    let mut restored = App::new();
    cp.restore(restored.world_mut()).await.unwrap();
    setup(&mut restored);
    let model = MockProvider::text("done");
    restored.insert_resource(LlmService::from_provider(model.clone()));
    restored.add(ReactPlugin::new(4)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !matches!(
            restored
                .world()
                .resource::<TaskGraph>()
                .unwrap()
                .state("write"),
            Some(TaskState::Finished(_))
        ) {
            restored.run_events(1).await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(format!("{:?}", model.last_request().unwrap().messages).contains("verified fact"));
    assert_eq!(model.call_count(), 1);
    assert!(
        worker
            .run_once(|_| async { unreachable!() })
            .await
            .unwrap()
            .is_none()
    );
    stop.stop("done");
    serving.await.unwrap().unwrap();
}

async fn verified_team() -> (xihe_ecs_agent::App, xihe_ecs_agent::Entity) {
    use xihe_ecs_agent::{
        App, EchoTool, Feedback, Learning, LearningSystem, ReactAgent, ReactPlugin, Reply,
        SystemSpec, TeamExchange, TeamSystem, ToolRegistry,
    };
    let mut app = App::new();
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    let model = MockProvider::with_script((0..4).flat_map(|_| {
        [
            Reply::tool("echo", serde_json::json!({"text":"a"})),
            Reply::text("a"),
        ]
    }));
    app.insert_resource(LlmService::from_provider(model))
        .insert_resource(tools);
    app.add(ReactPlugin::new(4)).await.unwrap();
    app.add(
        LearningSystem::new()
            .with_evaluator(|_, _, answer| (answer == "a").then_some(Feedback::Accepted)),
    )
    .await
    .unwrap();
    let author = app
        .world_mut()
        .spawn_with((ReactAgent::new("author", ""), Learning::new()));
    let reader = app
        .world_mut()
        .spawn_with((ReactAgent::new("reader", ""), Learning::new()));
    let mut team = TeamExchange::new(1, 2);
    team.enroll("author", "read");
    team.enroll("reader", "read");
    app.insert_resource(team);
    app.add_system(SystemSpec::new("team", TeamSystem));
    for id in [author, author, author, reader] {
        app.world_mut()
            .get_mut::<ReactAgent>(id)
            .unwrap()
            .push_question("echo a");
        app.run(4).await.unwrap();
    }
    assert!(
        app.world()
            .resource::<TeamExchange>()
            .unwrap()
            .library()
            .report("read")
            .unwrap()
            .verified
    );
    (app, author)
}

#[tokio::test]
async fn remote_capacity_routes_plans_and_prevents_unsafe_local_dispatch() {
    use xihe_ecs_agent::{App, GraphDriver, ReactAgent, SystemSpec, TaskGraph, WorkerProfile};
    let mut app = App::new();
    let profile = Availability {
        capability: "read".into(),
        workers: 2,
        pending: 1,
    }
    .profile(1, &[], "find", 1);
    let proxy = app
        .world_mut()
        .spawn_with((ReactAgent::new("proxy", ""), profile));
    app.world_mut().spawn_with((
        ReactAgent::new("local", ""),
        WorkerProfile::default().offer("read", 3, &[], "find"),
    ));
    let graph = TaskGraph::plan(app.world(), "read", "input", 0).unwrap();
    assert_eq!(graph.worker("read"), Some("proxy"));
    app.insert_resource(graph);
    app.add_system(SystemSpec::new("local-only", GraphDriver));
    assert!(app.run(1).await.is_err());
    assert_eq!(
        app.world().get::<ReactAgent>(proxy).unwrap().status(),
        xihe_ecs_agent::AgentStatus::Idle
    );
    app.world_mut()
        .get_mut::<WorkerProfile>(proxy)
        .unwrap()
        .set_load(5);
    assert_eq!(
        TaskGraph::plan(app.world(), "read", "input", 0)
            .unwrap()
            .worker("read"),
        Some("local")
    );
}

#[tokio::test]
async fn primary_handoff_fences_stale_writers_and_restores_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coord.db");
    let copy = tmp.path().join("snapshot.db");
    let ttl = Duration::from_millis(350);
    let a = Coordinator::open(&db, ttl).unwrap();
    let b = Coordinator::open(&db, ttl).unwrap();
    let leader = a.campaign("first", ttl).await.unwrap().unwrap();
    assert!(b.campaign("second", ttl).await.unwrap().is_none());
    assert!(a.submit(Job::new("bad", "read", "old")).await.is_err());
    leader.renew_primary().await.unwrap();
    leader.submit(Job::new("good", "read", "ok")).await.unwrap();
    let library = xihe_ecs_agent::TeamLibrary::new(1, 2);
    leader.sync_skill_at("read", &library, 2).await.unwrap();
    assert!(leader.sync_skill_at("read", &library, 1).await.is_err());
    assert!(leader.sync_skill("read", &library).await.is_err());
    let next = b
        .wait_primary("second", ttl, &StopToken::new())
        .await
        .unwrap()
        .unwrap();
    assert!(next.epoch() > leader.epoch());
    assert!(leader.renew_primary().await.is_err());
    assert!(leader.submit(Job::new("old", "read", "bad")).await.is_err());
    assert_eq!(
        next.status_many(&["good".into(), "bad".into(), "old".into()])
            .await
            .unwrap(),
        [Some(JobState::Queued), None, None]
    );
    next.backup(&copy).await.unwrap();
    assert!(next.backup(&copy).await.is_err());
    drop(next);
    drop(a);
    drop(b);
    drop(leader);
    let restored = Coordinator::open(&copy, ttl)
        .unwrap()
        .wait_primary("restore", ttl, &StopToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        restored.status("good").await.unwrap(),
        Some(JobState::Queued)
    );
}

#[tokio::test]
async fn primary_exit_is_recovered_from_an_independent_process() {
    let ttl = Duration::from_millis(500);
    if let Some(dir) = std::env::var_os("XIHE_TEST_PRIMARY_CHILD_DIR") {
        let queue = Coordinator::open(std::path::PathBuf::from(dir).join("queue.db"), ttl).unwrap();
        let leader = queue
            .campaign("worker-process", ttl)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(leader.epoch(), Some(1));
        leader
            .submit(Job::new("survives", "read", "queued before exit"))
            .await
            .unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "primary_exit_is_recovered_from_an_independent_process",
        ])
        .env("XIHE_TEST_PRIMARY_CHILD_DIR", dir.path())
        .output()
        .unwrap();
    assert!(child.status.success(), "{:?}", child);
    let queue = Coordinator::open(dir.path().join("queue.db"), ttl).unwrap();
    let primary = tokio::time::timeout(
        Duration::from_secs(5),
        queue.wait_primary("new", ttl, &StopToken::new()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(primary.epoch(), Some(2));
    assert_eq!(
        primary.status("survives").await.unwrap(),
        Some(JobState::Queued)
    );
}

#[tokio::test]
async fn batches_are_idempotent_ordered_and_atomic() {
    let db = Coordinator::open(":memory:", Duration::from_secs(30)).unwrap();
    let a = Job::new("a", "x", "a");
    let b = Job::new("b", "x", "b");
    assert_eq!(
        db.submit_many(vec![a.clone(), a.clone()]).await.unwrap(),
        [true, false]
    );
    assert!(
        db.submit_many(vec![b.clone(), Job::new("a", "x", "conflict")])
            .await
            .is_err()
    );
    assert_eq!(db.status("b").await.unwrap(), None);
    assert_eq!(db.submit_many(vec![a, b]).await.unwrap(), [false, true]);
    assert_eq!(
        db.status_many(&["b".into(), "unknown".into(), "a".into()])
            .await
            .unwrap(),
        [Some(JobState::Queued), None, Some(JobState::Queued)]
    );
}

#[tokio::test]
async fn remote_graph_survives_primary_change_without_resubmission() {
    use xihe_ecs_agent::{App, GraphTask, SystemSpec, TaskGraph, TaskState};
    let path = tempfile::tempdir().unwrap();
    let file = path.path().join("queue.db");
    let base = Coordinator::open(&file, Duration::from_secs(5)).unwrap();
    let first = base
        .campaign("a", Duration::from_millis(400))
        .await
        .unwrap()
        .unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::default();
    graph.add(GraphTask::remote("read", "qa", "facts")).unwrap();
    app.insert_resource(graph);
    let driver = ClusterDriver::new(&app, first, "takeover", Duration::from_millis(10)).unwrap();
    let route = driver.failover_handle();
    app.add_system(SystemSpec::new("graph", driver));
    app.run(2).await.unwrap();
    let next = base
        .wait_primary("b", Duration::from_secs(5), &StopToken::new())
        .await
        .unwrap()
        .unwrap();
    let db = rusqlite::Connection::open(file).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE xihe_jobs SET state='done',output='answer' WHERE capability='qa'",
            []
        )
        .unwrap(),
        1
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    app.run(1).await.unwrap();
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("read"),
        Some(&TaskState::Running)
    );
    let empty = Coordinator::open(":memory:", Duration::from_secs(5)).unwrap();
    route.send_replace(empty.clone());
    tokio::time::sleep(Duration::from_millis(80)).await;
    app.run(1).await.unwrap();
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("read"),
        Some(&TaskState::Running)
    );
    let id: String = db
        .query_row("SELECT id FROM xihe_jobs WHERE capability='qa'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(empty.status(&id).await.unwrap(), None);
    route.send_replace(next);
    tokio::time::timeout(Duration::from_secs(3), app.run_events(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        app.world().resource::<TaskGraph>().unwrap().state("read"),
        Some(&TaskState::Finished("answer".into()))
    );
}

#[tokio::test]
async fn missing_accepted_job_times_out_without_resubmitting_across_restart() {
    use xihe_ecs_agent::{App, GraphTask, SqliteCheckpoint, SystemSpec, TaskGraph, TaskState};
    let original = Coordinator::open(":memory:", Duration::from_secs(2)).unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::default();
    graph.add(GraphTask::remote("q", "read", "input")).unwrap();
    app.insert_resource(graph);
    let install = |app: &mut App, db| {
        let driver = ClusterDriver::new(app, db, "key", Duration::from_millis(5))
            .unwrap()
            .with_reconciliation_timeout(Duration::from_millis(100));
        app.add_system(SystemSpec::new("graph", driver));
    };
    install(&mut app, original.clone());
    app.run(2).await.unwrap();
    let id = r#"["key",0,"q",0]"#;
    tokio::time::timeout(Duration::from_secs(2), async {
        while original.status(id).await.unwrap().is_none() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    let cp = SqliteCheckpoint::open(":memory:", "test").unwrap();
    cp.save(app.world()).await.unwrap();
    drop(app);
    for (conflict, legacy) in [(false, false), (true, false), (false, true)] {
        let replacement = Coordinator::open(":memory:", Duration::from_secs(2)).unwrap();
        if conflict {
            replacement
                .submit(Job::new(id, "read", "other"))
                .await
                .unwrap();
        }
        let mut resumed = App::new();
        cp.restore(resumed.world_mut()).await.unwrap();
        if legacy {
            let mut graph =
                serde_json::to_value(resumed.world().resource::<TaskGraph>().unwrap()).unwrap();
            let marker = graph["nodes"]["q"]["remote"]
                .as_object_mut()
                .unwrap()
                .remove("dispatched");
            assert_eq!(marker, Some(serde_json::json!(true)));
            resumed.insert_resource(serde_json::from_value::<TaskGraph>(graph).unwrap());
        }
        install(&mut resumed, replacement.clone());
        resumed.run(1).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), resumed.run_events(1))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(resumed.world().resource::<TaskGraph>().unwrap().state("q"),Some(TaskState::Failed(msg)) if msg.contains("unknown"))
        );
        assert_eq!(replacement.status(id).await.unwrap().is_some(), conflict);
    }
}

#[tokio::test]
async fn supervised_standby_takes_over_and_keeps_renewing() {
    let ttl = Duration::from_millis(600);
    let db = Coordinator::open(":memory:", ttl).unwrap();
    let old = db.campaign("old", ttl).await.unwrap().unwrap();
    let stop = StopToken::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        db.supervise("next", ttl, &stop, |leader| async move {
            assert_eq!(leader.epoch(), Some(2));
            tokio::time::sleep(ttl * 2).await;
            leader.submit(Job::new("after", "test", "once")).await?;
            Ok(())
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(old.status("after").await.is_err());
}

#[tokio::test]
async fn invalid_remote_prompt_replans_before_the_agenda_finishes() {
    use xihe_ecs_agent::{
        Agenda, AgentRuntime, Goal, GoalDriver, Learning, ReactAgent, SubGoal, TaskGraph,
        ToolRegistry, Verification, WorkerProfile,
    };
    for (restore, attempts) in [(false, 1), (true, 1), (false, 2), (true, 2)] {
        let db = Coordinator::open(":memory:", Duration::from_secs(10)).unwrap();
        let mut builder = AgentRuntime::configure(
            LlmService::from_provider(MockProvider::echo("ok")),
            ToolRegistry::new(),
        );
        for (name, profile) in [
            (
                "proxy",
                WorkerProfile::default().remote_offer(
                    "qa",
                    1,
                    &[],
                    "x".repeat(32 * 1024),
                    attempts,
                ),
            ),
            (
                "local",
                WorkerProfile::default().offer("qa", 2, &[], "answer"),
            ),
        ] {
            builder
                .register(ReactAgent::new(name, ""), Learning::new(), profile)
                .unwrap();
        }
        let mut agenda = Agenda::default();
        let id = agenda
            .enqueue(
                Goal {
                    first: SubGoal::new("qa", "question"),
                    revisions: 1,
                },
                1,
                &[],
            )
            .unwrap();
        let cp = xihe_ecs_agent::SqliteCheckpoint::open(":memory:", "replan").unwrap();
        let builder = if restore {
            builder.checkpoint(cp.clone())
        } else {
            builder
        };
        let mut runtime = builder
            .agenda(agenda, GoalDriver::new(|_| Verification::Accept))
            .cluster(db.clone(), "replan", Duration::from_millis(5))
            .unwrap()
            .build()
            .await
            .unwrap();
        if restore {
            // 校验结果还在原运行时的外部命令队列，重启后必须重新校验。
            runtime.run(2).await.unwrap();
            drop(runtime);
            let mut app = xihe_ecs_agent::App::new();
            app.insert_resource(ToolRegistry::new())
                .insert_resource(LlmService::from_provider(MockProvider::echo("ok")));
            cp.restore(app.world_mut()).await.unwrap();
            assert!(app.busy());
            runtime = AgentRuntime::builder(app)
                .agenda(Agenda::default(), GoalDriver::new(|_| Verification::Accept))
                .cluster(db, "replan", Duration::from_millis(5))
                .unwrap()
                .build()
                .await
                .unwrap();
        }
        runtime.run(8).await.unwrap();
        let world = runtime.app().world();
        let graph = world.resource::<TaskGraph>().unwrap();
        assert_eq!(graph.replans(), 1);
        assert_eq!(graph.worker("qa"), Some("local"));
        assert!(matches!(
            world.resource::<Agenda>().unwrap().state(id),
            Some(xihe_ecs_agent::GoalState::Done(Ok(())))
        ));
    }
}

#[tokio::test]
async fn checkpoint_dispatch_isolates_invalid_jobs_after_dependency_expansion() {
    use xihe_ecs_agent::{
        AgentRuntime, GraphTask, Learning, ReactAgent, SqliteCheckpoint, TaskGraph, TaskState,
        ToolRegistry, WorkerProfile,
    };
    let db = Coordinator::open(":memory:", Duration::from_secs(10)).unwrap();
    let cp = SqliteCheckpoint::open(":memory:", "dispatch").unwrap();
    let mut builder = AgentRuntime::configure(
        LlmService::from_provider(MockProvider::echo("ok")),
        ToolRegistry::new(),
    );
    builder
        .register(
            ReactAgent::new("worker", ""),
            Learning::new(),
            WorkerProfile::default(),
        )
        .unwrap();
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::new("source", "worker", "answer"))
        .unwrap();
    // 拼接前均合法，拼接后第一个超过 32 KiB，第二个恰好达到上限。
    let limit = 32 * 1024;
    for (id, len) in [("large", limit), ("valid", limit - "\n[source] ok".len())] {
        graph
            .add(GraphTask::remote(id, "qa", "x".repeat(len)).after("source"))
            .unwrap();
    }
    graph
        .add(GraphTask::remote("child", "qa", "read").after("large"))
        .unwrap();
    let mut rt = builder
        .task_graph(graph)
        .cluster(db.clone(), "batch", Duration::from_millis(5))
        .unwrap()
        .checkpoint(cp.clone())
        .build()
        .await
        .unwrap();
    rt.run(5).await.unwrap();
    let mut restored = xihe_ecs_agent::App::new();
    cp.restore(restored.world_mut()).await.unwrap();
    for world in [rt.app().world(), restored.world()] {
        let graph = world.resource::<TaskGraph>().unwrap();
        assert!(matches!(graph.state("large"), Some(TaskState::Failed(_))));
        assert!(matches!(graph.state("child"), Some(TaskState::Failed(_))));
        assert_eq!(graph.state("valid"), Some(&TaskState::Running));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while db.status(r#"["batch",0,"valid",0]"#).await.unwrap() != Some(JobState::Queued) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(db.status(r#"["batch",0,"large",0]"#).await.unwrap(), None);
    assert!(db.reservations(Duration::ZERO).await.unwrap().is_empty());
}

#[tokio::test]
async fn failed_dispatch_checkpoint_leaves_no_claimable_job_and_restore_resumes_it() {
    use xihe_ecs_agent::{App, GraphTask, SqliteCheckpoint, SystemSpec, TaskGraph};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.db");
    let queue = dir.path().join("queue.db");
    let db = Coordinator::open(&queue, Duration::from_secs(10)).unwrap();
    let cp = SqliteCheckpoint::open(&file, "main").unwrap();
    let mut app = App::new();
    let mut graph = TaskGraph::default();
    graph
        .add(GraphTask::remote("q", "read", "payload"))
        .unwrap();
    app.insert_resource(graph);
    cp.save(app.world()).await.unwrap();
    let fault = rusqlite::Connection::open(&file).unwrap();
    fault.execute_batch("CREATE TRIGGER reject_save BEFORE INSERT ON xihe_checkpoints BEGIN SELECT RAISE(FAIL,'failed checkpoint'); END").unwrap();
    let install = |app: &mut App| {
        let driver =
            ClusterDriver::new(app, db.clone(), "restore", Duration::from_millis(5)).unwrap();
        app.add_system(SystemSpec::new("dispatch", driver));
    };
    install(&mut app);
    assert!(app.run(3).await.is_err());
    let key = r#"["restore",0,"q",0]"#;
    assert!(db.status(key).await.unwrap().is_none());
    let stored: String = rusqlite::Connection::open(&queue)
        .unwrap()
        .query_row("SELECT state FROM xihe_jobs WHERE id=?1", [key], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, "staged");
    drop(app);
    fault.execute_batch("DROP TRIGGER reject_save").unwrap();
    let mut resumed = App::new();
    cp.restore(resumed.world_mut()).await.unwrap();
    install(&mut resumed);
    resumed.run(3).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while db.status(key).await.unwrap() != Some(JobState::Queued) {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    let mut check = App::new();
    cp.restore(check.world_mut()).await.unwrap();
    assert_eq!(
        check.world().resource::<TaskGraph>().unwrap().state("q"),
        Some(&xihe_ecs_agent::TaskState::Running)
    );
}
