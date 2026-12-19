//! 在本机回环网络验证真实 TLS 连接、工作节点隔离和独占派发。
#![cfg(feature = "cluster")]
use std::time::Duration;
use tokio::net::TcpListener;
use xihe::{LlmService, MockProvider, agent_cluster::*, ecs_schedule::StopToken};

fn identity(name: &str) -> (Identity, Vec<u8>) {
    let pair = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let der = pair.cert.der().to_vec();
    (
        Identity::new(der.clone(), pair.signing_key.serialize_der()),
        der,
    )
}

#[tokio::test]
async fn encrypted_workers_are_scoped_and_renew_while_running() {
    let broker = Coordinator::open(":memory:", Duration::from_millis(900)).unwrap();
    let server = broker.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (server_key, server_cert) = identity("localhost");
    let (a, a_cert) = identity("worker-a");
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
                        worker: "a".into(),
                        capability: "text".into(),
                        certificate: a_cert,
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
