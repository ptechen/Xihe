//! 每个请求通过独立的双向 TLS 连接发送。服务端根据已验证的客户端叶证书决定工作者和能力。
use super::*;
use crate::ecs_schedule::StopToken;
use std::{
    collections::{BTreeMap, HashSet},
    io::ErrorKind,
    net::SocketAddr,
    sync::Arc,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{Instant, sleep_until, timeout, timeout_at},
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        self, ClientConfig, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
        server::WebPkiClientVerifier,
    },
};

/// 本端的 DER 证书及 PKCS#8 私钥。私钥不通过协议传递。
pub struct Identity {
    certificate: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    /// 由宿主提供节点独立的证书和密钥。
    pub fn new(certificate: Vec<u8>, key: Vec<u8>) -> Self {
        Self {
            certificate: certificate.into(),
            key: key.into(),
        }
    }
}

/// 管理员为独立的工作节点证书指定唯一身份和可领取的任务类型。
pub struct Enrollment {
    /// 节点名称。
    pub worker: String,
    /// 允许领取的一种能力。
    pub capability: String,
    /// 客户端叶证书的 DER 字节。
    pub certificate: Vec<u8>,
}

const LIMIT: u32 = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

async fn send(stream: &mut (impl AsyncWrite + Unpin), item: &impl Serialize) -> SysResult {
    let data = serde_json::to_vec(item).map_err(error)?;
    if data.len() > LIMIT as usize {
        return Err(error("frame too large"));
    }
    stream.write_u32(data.len() as u32).await.map_err(error)?;
    stream.write_all(&data).await.map_err(error)?;
    stream.flush().await.map_err(error)
}

async fn receive<T: serde::de::DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> SysResult<T> {
    let len = stream.read_u32().await.map_err(error)?;
    if len > LIMIT {
        return Err(error("frame too large"));
    }
    let mut buf = vec![0; len as usize];
    stream.read_exact(&mut buf).await.map_err(error)?;
    serde_json::from_slice(&buf).map_err(error)
}

fn crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

impl Coordinator {
    /// 在调用方绑定的地址服务。仅接受清单中已登记的客户端证书。停止时等待在途请求退出。
    pub async fn serve(
        &self,
        listener: TcpListener,
        identity: Identity,
        nodes: Vec<Enrollment>,
        stop: StopToken,
    ) -> SysResult {
        let mut clients = RootCertStore::empty();
        let mut by_cert = BTreeMap::new();
        let mut names = HashSet::new();
        for node in nodes {
            if !valid_key(&node.worker)
                || !valid_key(&node.capability)
                || !names.insert(node.worker.clone())
                || by_cert.contains_key(&node.certificate)
            {
                return Err(error("invalid or duplicate enrollment"));
            }
            clients
                .add(CertificateDer::from(node.certificate.clone()))
                .map_err(error)?;
            by_cert.insert(node.certificate, (node.worker, node.capability));
        }
        let by_cert = Arc::new(by_cert);
        let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(clients), crypto())
            .build()
            .map_err(error)?;
        let config = ServerConfig::builder_with_provider(crypto())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(error)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![identity.certificate], identity.key.into())
            .map_err(error)?;
        let tls = TlsAcceptor::from(Arc::new(config));
        let mut pending = JoinSet::new();
        let mut heartbeat = tokio::time::interval(Duration::from_millis(
            self.term.map_or(1000, |(_, ms)| ms as u64 / 3),
        ));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _=stop.wait()=>break,
                _=heartbeat.tick(),if self.term.is_some()=>self.renew_primary().await?,
                Some(_)=pending.join_next(),if !pending.is_empty()=>{},
                incoming=listener.accept(),if pending.len() < self.connection_limit=>{
                    let (socket,_)=incoming.map_err(error)?;
                    let tls=tls.clone();
                    let by_cert=by_cert.clone();
                    let db=self.clone();
                    pending.spawn(async move {
                        let result=timeout(TIMEOUT,async {
                            let mut stream=tls.accept(socket).await.map_err(error)?;
                            let cert=stream.get_ref().1.peer_certificates().and_then(|chain|chain.first()).ok_or_else(||error("missing client"))?;
                            let (worker,cap)=by_cert.get(cert.as_ref()).cloned().ok_or_else(||error("unknown worker"))?;
                            let request=receive(&mut stream).await?;
                            let response=db.handle(worker,cap,request).await?;
                            send(&mut stream,&response).await?;
                            stream.shutdown().await.map_err(error)
                        }).await;
                        if !matches!(result,Ok(Ok(()))) {tracing::debug!("cluster connection closed without acknowledgement");}
                    });
                }
            }
        }
        while pending.join_next().await.is_some() {}
        Ok(())
    }
}

/// 连接指定协调器的工作节点。证书和服务端名字由宿主独立配置。
#[derive(Clone)]
pub struct RemoteWorker {
    endpoints: Vec<SocketAddr>,
    server: ServerName<'static>,
    tls: TlsConnector,
}

// 失去单个任务的租约不影响工作节点继续领取其他任务。
enum Attempt {
    Idle,
    Completed(String),
    Lost(&'static str),
}

impl RemoteWorker {
    /// 信任指定服务端证书，并核对该证书中的服务器名称。
    pub fn new(
        address: SocketAddr,
        server: String,
        certificate: Vec<u8>,
        identity: Identity,
    ) -> SysResult<Self> {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(certificate))
            .map_err(error)?;
        let config = ClientConfig::builder_with_provider(crypto())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(error)?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![identity.certificate], identity.key.into())
            .map_err(error)?;
        Ok(Self {
            endpoints: vec![address],
            server: server.try_into().map_err(error)?,
            tls: TlsConnector::from(Arc::new(config)),
        })
    }

    /// 添加使用同一服务端身份、节点清单和持久化队列的备用入口。
    /// 仅在建立连接时切换，发送请求后不会自动重发领取操作。
    pub fn with_standby(mut self, address: SocketAddr) -> Self {
        if !self.endpoints.contains(&address) {
            self.endpoints.push(address);
        }
        self
    }

    async fn rpc(
        &self,
        request: Request,
        preferred: &mut usize,
        lease_deadline: Option<Instant>,
    ) -> SysResult<(Instant, Response)> {
        let connect_by = Instant::now() + TIMEOUT;
        let (index, mut stream) = connect_before(
            &self.endpoints,
            *preferred,
            lease_deadline.map_or(connect_by, |end| end.min(connect_by)),
            |address| async move {
                let Ok(socket) = TcpStream::connect(address).await else {
                    return Ok(None);
                };
                // 握手期间的传输中断允许换入口。证书和协议错误直接返回。
                match self.tls.connect(self.server.clone(), socket).await {
                    Ok(stream) => Ok(Some(stream)),
                    Err(err) => match err.kind() {
                        ErrorKind::UnexpectedEof
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::BrokenPipe
                        | ErrorKind::TimedOut => Ok(None),
                        _ => Err(error(err)),
                    },
                }
            },
        )
        .await?;

        // 只允许在发送之前切换入口。之后无论响应是否丢失，都不能自动重发。
        let sent_at = Instant::now();
        let reply_by = sent_at + TIMEOUT;
        let deadline = lease_deadline.map_or(reply_by, |end| end.min(reply_by));
        if deadline <= sent_at {
            return Err(error("lease expired before sending request"));
        }
        let response = timeout_at(deadline, async {
            send(&mut stream, &request).await?;
            receive(&mut stream).await
        })
        .await
        .map_err(error)??;
        *preferred = index;
        Ok((sent_at, response))
    }

    pub(super) async fn control(
        &self,
        cap: &str,
        action: ClusterAction,
    ) -> SysResult<serde_json::Value> {
        match self
            .rpc(
                Request::Control {
                    expected: cap.to_owned(),
                    action,
                },
                &mut 0,
                None,
            )
            .await?
            .1
        {
            Response::Control(result) => Ok(result),
            _ => Err(error("control action rejected")),
        }
    }
    pub(super) async fn round(
        &self,
        topic: &str,
        window: Duration,
        value: Option<String>,
    ) -> SysResult<Duration> {
        let request = Request::Round {
            topic: topic.into(),
            ms: window.as_millis() as i64,
            value,
        };
        match self.rpc(request, &mut 0, None).await?.1 {
            Response::Window(ms) if ms <= window.as_millis() as u64 => {
                Ok(Duration::from_millis(ms))
            }
            _ => Err(error("round rejected")),
        }
    }
    /// 仅发送宿主审核过的短值。每个证书身份在同一能力和主题内只保留最新一票。
    pub async fn vote(&self, topic: &str, value: &str, revision: i64) -> SysResult<bool> {
        if !valid_key(topic) || !valid_key(value) || revision < 1 {
            return Err(error("invalid ballot"));
        }
        match self
            .rpc(
                Request::Vote {
                    topic: topic.into(),
                    value: value.into(),
                    revision,
                },
                &mut 0,
                None,
            )
            .await?
            .1
        {
            Response::Ack(ok) => Ok(ok),
            _ => Err(error("invalid ballot response")),
        }
    }
    /// 同能力已投票者中过半且达到法定数量才返回建议。宿主仍需独立验收。
    pub async fn consensus(&self, topic: &str, quorum: u32) -> SysResult<Option<String>> {
        if !valid_key(topic) || quorum < 2 {
            return Err(error("invalid consensus request"));
        }
        match self
            .rpc(
                Request::Consensus {
                    topic: topic.into(),
                    quorum,
                },
                &mut 0,
                None,
            )
            .await?
            .1
        {
            Response::Consensus(value) => Ok(value),
            _ => Err(error("invalid consensus response")),
        }
    }
    /// 获取证书能力上的已验收模型版本，执行前由宿主解析和复验制品。
    pub async fn model_version(&self) -> SysResult<Option<ModelVersion>> {
        match self.rpc(Request::Model, &mut 0, None).await?.1 {
            Response::Model(v) => Ok(v),
            _ => Err(error("model lookup rejected")),
        }
    }
    /// 只获取证书登记能力上的团队技能。调用者仍须通过 Learning::propose 进行独立验证。
    pub async fn suggested_skill(&self) -> SysResult<Option<crate::Skill>> {
        let mut endpoint = 0;
        match self.rpc(Request::Skill, &mut endpoint, None).await?.1 {
            Response::Skill(Some(tools)) => crate::Skill::sequence(tools)
                .map(Some)
                .ok_or_else(|| error("invalid skill")),
            Response::Skill(None) => Ok(None),
            _ => Err(error("invalid skill response")),
        }
    }

    /// 持续拉取任务。关停在当前任务确认后生效，调用者决定空闲轮询间隔。
    pub async fn serve<F: Future<Output = Result<String, String>>>(
        &self,
        stop: StopToken,
        idle: Duration,
        execute: impl Fn(Job) -> F,
    ) -> SysResult {
        if idle.is_zero() {
            return Err(error("idle delay must be positive"));
        }
        while !stop.is_stopped() {
            if matches!(self.attempt(&execute).await?, Attempt::Idle) {
                tokio::select! {
                    _=stop.wait()=>break,
                    _=tokio::time::sleep(idle)=>{},
                }
            }
        }
        Ok(())
    }

    /// 按新领取和空轮询动态调整并发。上下限由宿主指定，缩容或停机不取消正在执行的任务。
    pub async fn serve_scaled<F: Future<Output = Result<String, String>>>(
        &self,
        stop: StopToken,
        idle: Duration,
        min: usize,
        max: usize,
        execute: impl Fn(Job) -> F,
    ) -> SysResult {
        use futures::{StreamExt, stream::FuturesUnordered};
        if idle.is_zero() || min == 0 || min > max {
            return Err(error("invalid worker pool settings"));
        }
        let mut desired = min;
        let mut failure = None;
        let mut pause = false;
        let (start, mut started) = tokio::sync::mpsc::unbounded_channel();
        let run = |job| {
            let _ = start.send(());
            execute(job)
        };
        let mut tasks = FuturesUnordered::new();
        loop {
            let stopping = stop.is_stopped() || failure.is_some();
            if stopping && tasks.is_empty() {
                return failure.map_or(Ok(()), Err);
            }
            if !stopping && !pause {
                while tasks.len() < desired {
                    tasks.push(self.attempt(&run));
                }
            }
            tokio::select! {
                _=stop.wait(),if !stopping=>{},
                Some(_)=started.recv(),if !stopping=>{desired=desired.saturating_add(1).min(max);pause=false;},
                Some(r)=tasks.next(),if !tasks.is_empty()=>match r{
                    Ok(Attempt::Completed(_) | Attempt::Lost(_))=>{},
                    Ok(Attempt::Idle)=>{desired=desired.saturating_sub(1).max(min);pause=true;},
                    Err(e) if e.retryable=>{desired=min;pause=true;},
                    Err(e)=>{failure.get_or_insert(e);}
                },
                _=tokio::time::sleep(idle),if pause && !stopping=>pause=false,
            }
        }
    }
    /// 领取一个任务，执行期间自动续租。无任务返回 None。失联、取消或租约失效时报告错误。
    pub async fn run_once<F: Future<Output = Result<String, String>>>(
        &self,
        execute: impl FnOnce(Job) -> F,
    ) -> SysResult<Option<String>> {
        match self.attempt(execute).await? {
            Attempt::Idle => Ok(None),
            Attempt::Completed(id) => Ok(Some(id)),
            Attempt::Lost(reason) => Err(error(reason)),
        }
    }

    async fn lease_ack(
        &self,
        request: Request,
        preferred: &mut usize,
        deadline: Instant,
    ) -> SysResult<Option<Instant>> {
        match self.rpc(request, preferred, Some(deadline)).await {
            Ok((sent, Response::Ack(true))) => Ok(Some(sent)),
            Ok((_, Response::Ack(false))) => Ok(None),
            Ok(_) => Err(error("invalid lease acknowledgement")),
            Err(_) if Instant::now() >= deadline => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn attempt<F: Future<Output = Result<String, String>>>(
        &self,
        execute: impl FnOnce(Job) -> F,
    ) -> SysResult<Attempt> {
        // 每份租约独立记住签发或最近续租的入口，不影响同一工作节点上并发的其他任务。
        let mut preferred = 0;
        let (mut since, Response::Claimed(next)) =
            self.rpc(Request::Claim, &mut preferred, None).await?
        else {
            return Err(error("invalid claim response"));
        };
        let Some(Lease {
            job,
            attempt,
            duration_ms,
        }) = next
        else {
            return Ok(Attempt::Idle);
        };
        let Some(ttl) = checked_lease(duration_ms, since.elapsed())? else {
            return Ok(Attempt::Lost("lease expired before execution"));
        };
        let id = job.id.clone();
        let work = execute(job);
        tokio::pin!(work);
        let mut result = loop {
            let deadline = since + ttl;
            tokio::select! {
                biased;
                _ = sleep_until(deadline) => return Ok(Attempt::Lost("lease expired")),
                result = &mut work => break result,
                _ = sleep_until(since + ttl / 3) => {
                    let request = Request::Renew { id: id.clone(), attempt };
                    // 续租得到确认前，连接和请求仍受旧租约的截止时间约束。
                    let Some(sent_at) = self.lease_ack(request, &mut preferred, deadline).await? else {
                        return Ok(Attempt::Lost("lease lost"));
                    };
                    since = sent_at;
                }
            }
        };
        if result.as_ref().map_or_else(|e| e.len(), |s| s.len()) > MAX_TEXT {
            result = Err("result too large".into());
        }
        match self
            .lease_ack(
                Request::Complete {
                    id: id.clone(),
                    attempt,
                    result,
                },
                &mut preferred,
                since + ttl,
            )
            .await?
        {
            Some(_) => Ok(Attempt::Completed(id)),
            None => Ok(Attempt::Lost("late result rejected")),
        }
    }

    /// 用单独的本地应用完成一个文本任务。只使用调用方提供的模型，不安装任何工具。
    pub async fn react_once(
        &self,
        service: crate::LlmService,
        instruction: &str,
    ) -> SysResult<Option<String>> {
        self.run_once(|job| async move {
            let mut app = crate::App::new();
            app.insert_resource(service);
            app.add(crate::ReactPlugin::new(8))
                .await
                .map_err(|_| "could not initialize agent")?;
            let id = app
                .world_mut()
                .spawn_with((crate::ReactAgent::new("remote", instruction).ask(job.prompt),));
            app.run(8).await.map_err(|_| "agent runtime error")?;
            app.world()
                .get::<crate::ReactAgent>(id)
                .and_then(|a| a.answer())
                .map(str::to_owned)
                .ok_or_else(|| "agent did not finish".into())
        })
        .await
    }
}

// 为后续入口保留连接时间。立即拒绝连接时，剩余入口可继续使用未消耗的时间。
async fn connect_before<T, F: Future<Output = SysResult<Option<T>>>>(
    endpoints: &[SocketAddr],
    preferred: usize,
    deadline: Instant,
    connect: impl Fn(SocketAddr) -> F,
) -> SysResult<(usize, T)> {
    for offset in 0..endpoints.len() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let index = (preferred + offset) % endpoints.len();
        let share = (deadline - now) / (endpoints.len() - offset) as u32;
        if let Ok(result) = timeout_at(now + share, connect(endpoints[index])).await
            && let Some(stream) = result?
        {
            return Ok((index, stream));
        }
    }
    Err(SystemError::retryable("cluster", "coordinator unavailable"))
}

fn checked_lease(duration_ms: i64, elapsed: Duration) -> SysResult<Option<Duration>> {
    if !LEASE_MS.contains(&(duration_ms as u128)) {
        return Err(error("invalid lease duration"));
    }
    let ttl = Duration::from_millis(duration_ms as u64);
    Ok((elapsed < ttl).then_some(ttl))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connection_timeout_leaves_time_for_the_other_endpoint() {
        let endpoints = [
            SocketAddr::from(([127, 0, 0, 1], 1)),
            SocketAddr::from(([127, 0, 0, 1], 2)),
        ];
        // 模拟 TCP 建连永远收不到响应，避免依赖机器路由或外部网络。
        for preferred in [0, 1] {
            let deadline = Instant::now() + Duration::from_millis(300);
            let (index, address) =
                connect_before(&endpoints, preferred, deadline, |addr| async move {
                    if addr == endpoints[preferred] {
                        std::future::pending::<()>().await;
                    }
                    Ok(Some(addr))
                })
                .await
                .unwrap();
            assert_eq!(index, 1 - preferred);
            assert_eq!(address, endpoints[index]);
            assert!(Instant::now() < deadline);
        }
    }

    #[test]
    fn reject_delayed_or_invalid_leases_before_starting_work() {
        assert!(checked_lease(-1, Duration::ZERO).is_err());
        assert!(checked_lease(0, Duration::ZERO).is_err());
        assert_eq!(
            checked_lease(300, Duration::from_millis(300)).unwrap(),
            None
        );
        assert_eq!(
            checked_lease(300, Duration::from_millis(299)).unwrap(),
            Some(Duration::from_millis(300))
        );
    }
}
