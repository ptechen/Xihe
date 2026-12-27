//! One independent scheduler per studio. A desktop holds one lease for its
//! lifetime. All other sockets carry one bounded, length-prefixed JSON frame.
use crate::{Request, Result, Workspace, open_workspace};
use serde_json::Value;
use std::{
    fs,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::UnixStream as Lease,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};

fn socket(root: &Path) -> Result<PathBuf> {
    let dir = root.join(".ipc");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let meta = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
    if !meta.is_dir()
        || meta.permissions().mode() & 0o077 != 0
        || meta.uid() != fs::metadata(root).map_err(|e| e.to_string())?.uid()
    {
        return Err("工作空间的 .ipc 目录必须为当前用户私有".into());
    }
    Ok(dir.join("rpc"))
}
pub struct Client {
    path: PathBuf,
    lease: Lease,
}
impl Client {
    pub fn attach(root: PathBuf) -> Result<Self> {
        use std::io::Write;
        let path = socket(&root)?;
        let mut started = false;
        for _ in 0..120 {
            if let Ok(mut lease) = Lease::connect(&path) {
                lease.write_all(&[0; 4]).map_err(|e| e.to_string())?;
                return Ok(Self { path, lease });
            }
            if !started {
                let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
                    .arg("--xihe-runtime")
                    .arg(&root)
                    .arg("--attached")
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("后台服务启动失败，{e}"))?;
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                started = true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("后台未就绪，请检查工作空间、旧进程和套接字路径".into())
    }
    pub async fn release_for_update(&self) {
        let _ = self.lease.shutdown(std::net::Shutdown::Both);
        // Allow the six idle ticks in run() to elapse. Other windows and
        // explicitly started services keep their own lifetime.
        for _ in 0..70 {
            if !self.path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    pub async fn dispatch(&self, request: Request) -> Result<Value> {
        let exchange = async {
            let mut stream = UnixStream::connect(&self.path).await?;
            let data = serde_json::to_vec(&request)?;
            stream
                .write_u32(data.len().try_into().map_err(std::io::Error::other)?)
                .await?;
            stream.write_all(&data).await?;
            let size = stream.read_u32().await? as usize;
            if size > 256 * 1024 * 1024 {
                return Err(std::io::Error::other("工作空间响应超过 256 MiB"));
            }
            let mut reply = vec![0; size];
            stream.read_exact(&mut reply).await?;
            Ok(serde_json::from_slice::<Result<Value>>(&reply)?)
        };
        tokio::time::timeout(Duration::from_secs(600), exchange)
            .await
            .map_err(|_| "服务超时，请先核对任务状态")?
            .map_err(|e| format!("后台连接中断，请重开应用并核对任务状态，{e}"))?
    }
}
async fn serve(host: Arc<Workspace>, mut peer: UnixStream) -> std::io::Result<()> {
    let size = tokio::time::timeout(Duration::from_secs(5), peer.read_u32()).await?? as usize;
    if size == 0 {
        let _ = peer.read_u8().await;
        return Ok(());
    }
    if size > 32 * 1024 * 1024 {
        return Err(std::io::Error::other("请求过大"));
    }
    let mut buf = vec![0; size];
    tokio::time::timeout(Duration::from_secs(15), peer.read_exact(&mut buf)).await??;
    let response = match serde_json::from_slice(&buf) {
        Ok(req) => host.dispatch(req).await,
        Err(_) => Err("后台接口版本不一致，请退出旧后台".to_owned()),
    };
    let bytes = serde_json::to_vec(&response)?;
    peer.write_u32(bytes.len().try_into().map_err(std::io::Error::other)?)
        .await?;
    peer.write_all(&bytes).await
}
#[tokio::main]
pub async fn run(root: PathBuf, attached: bool) -> Result<()> {
    let host = Arc::new(open_workspace(root.clone())?);
    let path = socket(&root)?;
    // Only the workspace lock owner can unlink a stale socket.
    if path.exists() {
        fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    let uid = fs::metadata(&path).map_err(|e| e.to_string())?.uid();
    host.background();
    let mut peers = tokio::task::JoinSet::new();
    let mut idle = tokio::time::interval(Duration::from_secs(1));
    let mut empty = 0;
    loop {
        tokio::select! {
            _=idle.tick()=>{
                if attached && peers.is_empty()&&!host.keep_alive(){empty+=1}else{empty=0}
                if empty>5 {break}
            }
            _=peers.join_next(),if !peers.is_empty()=>{},
            incoming=listener.accept(),if peers.len()<64=>{
                let (peer,_)=incoming.map_err(|e|e.to_string())?;
                if peer.peer_cred().is_ok_and(|c|c.uid()==uid){
                    peers.spawn(serve(host.clone(),peer));
                }
            }
        }
    }
    let _ = fs::remove_file(path);
    Ok(())
}
