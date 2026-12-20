//! 独立主备协调进程和工作进程探针。只使用指定的测试库和专用证书。
use std::{env, fs, net::SocketAddr, path::Path, time::Duration};
use tokio::net::TcpListener;
use xihe_ecs_agent::{
    agent_cluster::*,
    ecs_schedule::{StopToken, SysResult, SystemError},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CAP: &str = "xihe-probe";

fn identity(root: &Path, name: &str) -> Result<Identity> {
    Ok(Identity::new(
        fs::read(root.join(format!("{name}.der")))?,
        fs::read(root.join(format!("{name}-key.der")))?,
    ))
}

async fn coordinate(leader: Coordinator, root: &Path, address: SocketAddr, run: &str) -> SysResult {
    let fail = |e: &dyn std::fmt::Display| SystemError::new("probe", e.to_string());
    let tls = identity(root, "server").map_err(|e| fail(&e))?;
    let mut workers = vec![Enrollment {
        worker: "probe".into(),
        capability: CAP.into(),
        certificate: fs::read(root.join("worker.der")).map_err(|e| fail(&e))?,
    }];
    // Optional dedicated identity for exercising the remote control path in the drill.
    let leader = if root.join("control.der").is_file() {
        workers.push(Enrollment {
            worker: "control".into(),
            capability: CAP.into(),
            certificate: fs::read(root.join("control.der")).map_err(|e| fail(&e))?,
        });
        leader.grant_controller(
            "control",
            CAP,
            ControlGrants {
                submit: true,
                monitor: true,
                cancel: true,
                retry: true,
            },
        )?
    } else {
        leader
    };
    let socket = TcpListener::bind(address).await.map_err(|e| fail(&e))?;
    let jobs: Vec<_> = (0..16)
        .map(|i| Job::new(format!("probe-{run}-{i}"), CAP, format!("msg-{i}")).idempotent(3))
        .collect();
    let ids: Vec<_> = jobs.iter().map(|j| j.id.clone()).collect();
    leader.submit_many(jobs).await?;
    println!("primary={} listening={address}", leader.epoch().unwrap());
    let stop = StopToken::new();
    let serving = leader.serve(socket, tls, workers, stop.clone());
    let verify = async {
        loop {
            let states = leader.status_many(&ids).await?;
            let mut done = 0;
            for (i, s) in states.iter().enumerate() {
                match s {
                    Some(JobState::Finished(v)) if v == &format!("msg-{i}") => done += 1,
                    Some(JobState::Queued | JobState::Running { .. }) => {}
                    _ => return Err(fail(&"incorrect or missing result")),
                }
            }
            if done == ids.len() {
                println!("verified={done}");
                stop.stop("finished");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::try_join!(serving, verify)?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [mode, root, node, listen, run] if mode == "coordinator" => {
            let endpoint = listen.parse()?;
            let root = Path::new(root);
            let db = Coordinator::postgres(
                &env::var("XIHE_PROBE_DATABASE_URL")?,
                Duration::from_secs(12),
            )
            .await?;
            db.supervise(node, Duration::from_secs(6), &StopToken::new(), |leader| {
                coordinate(leader, root, endpoint, run)
            })
            .await?;
        }
        [mode, root, host, first, second] if mode == "worker" => {
            let root = Path::new(root);
            let worker = RemoteWorker::new(
                first.parse()?,
                host.clone(),
                fs::read(root.join("server.der"))?,
                identity(root, "worker")?,
            )?
            .with_standby(second.parse()?);
            let stop = StopToken::new();
            let shutdown = stop.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                shutdown.stop("shutdown");
            });
            worker
                .serve_scaled(stop, Duration::from_millis(500), 1, 2, |job| async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Ok(job.prompt)
                })
                .await?;
        }
        _ => {
            return Err(
                "expected coordinator DIR NAME BIND RUN or worker DIR TLS_NAME PRIMARY STANDBY"
                    .into(),
            );
        }
    }
    Ok(())
}
