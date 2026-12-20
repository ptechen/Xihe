//! 本机两个独立进程。证书和数据库只存活于本次示例的临时目录。
use std::{env, fs, path::PathBuf, time::Duration};
use tokio::{net::TcpListener, process::Command};
use xihe_ecs_agent::{LlmService, MockProvider, agent_cluster::*, ecs_schedule::StopToken};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    if let Some(dir) = args.next() {
        let dir = PathBuf::from(dir);
        let address = args
            .next()
            .ok_or("missing endpoint")?
            .to_string_lossy()
            .parse()?;
        let client = Identity::new(
            fs::read(dir.join("client.der"))?,
            fs::read(dir.join("key.der"))?,
        );
        let worker = RemoteWorker::new(
            address,
            "localhost".into(),
            fs::read(dir.join("server.der"))?,
            client,
        )?;
        let job = worker
            .react_once(
                LlmService::from_provider(MockProvider::text("hello from worker")),
                "respond briefly",
            )
            .await?;
        assert_eq!(job.as_deref(), Some("greeting"));
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let server = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let client = rcgen::generate_simple_self_signed(vec!["worker".into()])?;
    fs::write(dir.path().join("server.der"), server.cert.der())?;
    fs::write(dir.path().join("client.der"), client.cert.der())?;
    fs::write(
        dir.path().join("key.der"),
        client.signing_key.serialize_der(),
    )?;
    let db = Coordinator::open(dir.path().join("jobs.sqlite"), Duration::from_secs(30))?;
    db.submit(Job::new("greeting", "text", "say hello")).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let stop = StopToken::new();
    let shutdown = stop.clone();
    let service = db.clone();
    let task = tokio::spawn(async move {
        let identity = Identity::new(
            server.cert.der().to_vec(),
            server.signing_key.serialize_der(),
        );
        let workers = vec![Enrollment {
            worker: "demo".into(),
            capability: "text".into(),
            certificate: client.cert.der().to_vec(),
        }];
        service.serve(listener, identity, workers, shutdown).await
    });
    let status = Command::new(env::current_exe()?)
        .arg(dir.path())
        .arg(address.to_string())
        .kill_on_drop(true)
        .status()
        .await?;
    stop.stop("finished");
    task.await??;
    if !status.success() {
        return Err("worker failed".into());
    }
    let state = db.status("greeting").await?;
    assert_eq!(state, Some(JobState::Finished("hello from worker".into())));
    println!("协调器收到了独立进程返回的结果 {state:?}");
    Ok(())
}
