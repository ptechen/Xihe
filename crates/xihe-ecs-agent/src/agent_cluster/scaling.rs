//! 按任务族伸缩副本。宿主适配部署后端并按任期隔离旧的扩缩容命令。
use super::*;
use crate::ecs_schedule::StopToken;

/// 由宿主指定容量、积压目标和缩容等待时间。
pub struct ReplicaPolicy {
    /// 仅计算此能力待领取和执行中的任务。
    pub capability: String,
    /// 最少副本，允许为零。
    pub min: u32,
    /// 最多副本。
    pub max: u32,
    /// 每个副本的理想任务数量。
    pub jobs_per_replica: u32,
    /// 连续多少次负载低于当前目标才缩容。
    pub down_after: u32,
    /// 采样间隔。
    pub interval: Duration,
}

/// 宿主采集的资源使用情况。以现有副本数和目标利用率换算所需副本数。
#[derive(Clone, Copy, Debug)]
pub struct Utilization {
    /// 当前正在服务的副本数。
    pub replicas: u32,
    /// CPU 或内存等资源的平均使用率，按百分比计算。
    pub percent: u32,
    /// 目标使用率，范围 1 到 100。
    pub target: u32,
}
impl Utilization {
    fn desired(self) -> SysResult<u32> {
        if self.percent > 100 || !(1..=100).contains(&self.target) {
            return Err(error("invalid utilization"));
        }
        Ok((u64::from(self.replicas) * u64::from(self.percent))
            .div_ceil(u64::from(self.target))
            .min(u64::from(u32::MAX)) as u32)
    }
}

impl Coordinator {
    /// 自动调整副本数量。调用者提供幂等的部署回调，参数依次为任期、能力和目标数量。
    /// 仅在持有主身份时运行。新主接管后重新校准，单次缩容采用观察窗口中的最高需求。
    pub async fn autoscale<F: std::future::Future<Output = SysResult>>(
        &self,
        policy: ReplicaPolicy,
        stop: &StopToken,
        apply: impl FnMut(i64, String, u32) -> F,
    ) -> SysResult {
        self.scale_loop(
            policy,
            stop,
            None,
            || std::future::ready(Ok(None)),
            false,
            apply,
        )
        .await
    }
    /// 每次采样都对账。以积压与资源需求的较大值为目标，缩容仍受观察窗口限制。
    pub async fn reconcile_capacity<F: std::future::Future<Output = SysResult>>(
        &self,
        policy: ReplicaPolicy,
        stop: &StopToken,
        mut sample: impl FnMut() -> SysResult<Option<Utilization>>,
        check: impl FnMut(i64, String, u32) -> F,
    ) -> SysResult {
        self.scale_loop(
            policy,
            stop,
            None,
            || std::future::ready(sample()),
            true,
            check,
        )
        .await
    }
    fn scale_epoch(&self, policy: &ReplicaPolicy) -> SysResult<i64> {
        let epoch = self
            .epoch()
            .ok_or_else(|| error("autoscaling requires an elected coordinator"))?;
        if !valid_key(&policy.capability)
            || policy.min > policy.max
            || policy.max == 0
            || policy.interval.is_zero()
            || policy.jobs_per_replica == 0
            || policy.down_after == 0
        {
            return Err(error("invalid replica policy"));
        }
        Ok(epoch)
    }
    async fn scale_loop<
        F: std::future::Future<Output = SysResult>,
        S: std::future::Future<Output = SysResult<Option<Utilization>>>,
    >(
        &self,
        policy: ReplicaPolicy,
        stop: &StopToken,
        initial_replicas: Option<u32>,
        mut sample: impl FnMut() -> S,
        reconcile: bool,
        mut apply: impl FnMut(i64, String, u32) -> F,
    ) -> SysResult {
        let epoch = self.scale_epoch(&policy)?;
        let mut previous = initial_replicas.map(|n| n.clamp(policy.min, policy.max));
        let (mut low, mut peak) = (0u32, 0u32);
        while !stop.is_stopped() {
            let usage = tokio::select! {_=stop.wait()=>break,r=sample()=>r?};
            // 在外部采样返回后检查主身份，不使用采样前的旧任期。
            let count = self.backlog(&policy.capability).await?;
            let mut target = count
                .div_ceil(policy.jobs_per_replica)
                .max(usage.map(Utilization::desired).transpose()?.unwrap_or(0))
                .clamp(policy.min, policy.max);
            // 接管时从实际副本数开始计低负载窗口，后续以已下发的目标为准。
            if previous.is_none() {
                previous = usage.map(|u| u.replicas.clamp(policy.min, policy.max));
            }
            let decrease = previous.is_some_and(|n| target < n);
            if decrease {
                low += 1;
                peak = peak.max(target);
                target = peak;
            } else {
                low = 0;
                peak = 0;
            }
            let change = previous != Some(target) && (!decrease || low >= policy.down_after);
            if change {
                previous = Some(target);
                low = 0;
                peak = 0;
            }
            if (change || reconcile) && !stop.is_stopped() {
                apply(
                    epoch,
                    policy.capability.clone(),
                    previous.expect("initial target"),
                )
                .await?;
            }
            tokio::select! {_=stop.wait()=>break,_=tokio::time::sleep(policy.interval)=>{}}
        }
        Ok(())
    }
    pub(super) async fn backlog(&self, cap: &str) -> SysResult<u32> {
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return pg.backlog(cap).await;
        }
        let capability = cap.to_owned();
        self.transaction(move|tx,_|tx.query_row("SELECT COUNT(*) FROM xihe_jobs WHERE capability=?1 AND state IN ('queued','running')",[capability],|r|r.get(0)).map_err(error)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn scales_from_zero_with_a_fenced_callback_then_drains() {
        let ttl = Duration::from_secs(5);
        let db = Coordinator::open(":memory:", ttl)
            .unwrap()
            .campaign("primary", ttl)
            .await
            .unwrap()
            .unwrap();
        let policy = ReplicaPolicy {
            capability: "qa".into(),
            min: 0,
            max: 3,
            jobs_per_replica: 2,
            down_after: 2,
            interval: Duration::from_millis(5),
        };
        let stop = StopToken::new();
        let mut targets = vec![];
        let action = |epoch, cap: String, n| {
            assert_eq!(epoch, 1);
            targets.push(n);
            let step = targets.len();
            let db = &db;
            let stop = &stop;
            async move {
                if step == 1 {
                    for id in 0..5 {
                        db.submit(Job::new(id.to_string(), &cap, "")).await?;
                    }
                } else if step == 2 {
                    for _ in 0..5 {
                        let Response::Claimed(Some(l)) =
                            db.handle("w".into(), cap.clone(), Request::Claim).await?
                        else {
                            panic!()
                        };
                        db.handle(
                            "w".into(),
                            cap.clone(),
                            Request::Complete {
                                id: l.job.id,
                                attempt: l.attempt,
                                result: Ok("done".into()),
                            },
                        )
                        .await?;
                    }
                } else {
                    stop.stop("done");
                }
                Ok(())
            }
        };
        tokio::time::timeout(Duration::from_secs(3), db.autoscale(policy, &stop, action))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(targets, [0, 3, 0]);
    }
}

/// 对一个专用工作负载按每 Pod 预算采样 CPU 和内存。
#[derive(Clone)]
struct PodBudget {
    selector: String,
    cpu: u64,
    memory: u64,
    target: u32,
}
impl PodBudget {
    fn usage(&self, text: &str) -> SysResult<Option<Utilization>> {
        let mut replicas = 0u32;
        let (mut cpu, mut mem) = (0u128, 0u128);
        for line in text.lines().filter(|s| !s.trim().is_empty()) {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [_, c, m] = fields.as_slice() else {
                return Err(error("invalid pod metrics"));
            };
            let parse = |s: &str, unit: &str| {
                s.strip_suffix(unit)
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(u128::from)
                    .ok_or_else(|| error("unavailable resource reading"))
            };
            cpu += parse(c, "m")?;
            mem += parse(m, "Mi")?;
            replicas += 1;
        }
        if replicas == 0 {
            return Ok(None);
        }
        let ratio = |sum: u128, budget: u64| {
            (sum * 100).div_ceil(u128::from(replicas) * u128::from(budget))
        };
        Ok(Some(Utilization {
            replicas,
            percent: ratio(cpu, self.cpu).max(ratio(mem, self.memory)).min(100) as u32,
            target: self.target,
        }))
    }
}

/// 使用宿主提供的 kubectl 和当前配置，按任期和资源版本更新一个 Deployment。
#[derive(Clone)]
pub struct KubernetesDeployment {
    metrics: Option<PodBudget>,
    executable: std::path::PathBuf,
    namespace: String,
    name: String,
    capability: String,
}
impl KubernetesDeployment {
    /// 绑定可执行文件绝对路径、命名空间、部署名和能力。不会调用 shell。
    pub fn new(
        executable: impl Into<std::path::PathBuf>,
        namespace: &str,
        name: &str,
        capability: &str,
    ) -> SysResult<Self> {
        let executable = executable.into();
        let label = |s: &str| {
            !s.is_empty()
                && s.len() <= 253
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        };
        if !executable.is_absolute() || !label(namespace) || !label(name) || !valid_key(capability)
        {
            return Err(error("invalid deployment"));
        }
        Ok(Self {
            executable,
            metrics: None,
            namespace: namespace.into(),
            name: name.into(),
            capability: capability.into(),
        })
    }
    /// 指定隔离的标签选择器、每 Pod 毫核和 MiB 预算，以及期望利用率。需要 metrics-server。
    pub fn with_metrics(
        mut self,
        selector: &str,
        millicores: u64,
        memory_mib: u64,
        target: u32,
    ) -> SysResult<Self> {
        if selector.trim().is_empty()
            || selector.starts_with('-')
            || millicores == 0
            || memory_mib == 0
            || !(1..=100).contains(&target)
        {
            return Err(error("invalid resource budget"));
        }
        self.metrics = Some(PodBudget {
            selector: selector.into(),
            cpu: millicores,
            memory: memory_mib,
            target,
        });
        Ok(self)
    }
    /// 在宿主选择的命名空间获取实时用量。启用采样后错误会中断对账，避免误缩容。
    pub async fn sample(&self) -> SysResult<Option<Utilization>> {
        let Some(b) = &self.metrics else {
            return Ok(None);
        };
        let mut cmd = tokio::process::Command::new(&self.executable);
        cmd.kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .args([
                "--namespace",
                &self.namespace,
                "top",
                "pod",
                "--selector",
                &b.selector,
                "--no-headers",
            ]);
        let out = tokio::time::timeout(Duration::from_secs(20), cmd.output())
            .await
            .map_err(|_| error("metrics timeout"))?
            .map_err(error)?;
        if !out.status.success() {
            return Err(error("metrics request failed"));
        }
        b.usage(std::str::from_utf8(&out.stdout).map_err(error)?)
    }
    async fn command(&self, verb: &str, flags: &[&str]) -> SysResult<Vec<u8>> {
        let mut c = tokio::process::Command::new(&self.executable);
        c.kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .args([
                "--namespace",
                &self.namespace,
                verb,
                "deployment",
                &self.name,
            ])
            .args(flags);
        let out = tokio::time::timeout(Duration::from_secs(20), c.output())
            .await
            .map_err(|_| error("deployment timeout"))?
            .map_err(error)?;
        if !out.status.success() {
            return Err(error(
                "deployment command failed or resource version changed",
            ));
        }
        Ok(out.stdout)
    }
    fn patch(
        current: &serde_json::Value,
        epoch: i64,
        replicas: u32,
    ) -> SysResult<serde_json::Value> {
        use serde_json::json;
        let rv = current
            .pointer("/metadata/resourceVersion")
            .and_then(|v| v.as_str())
            .ok_or_else(|| error("missing resource version"))?;
        let mut patch = vec![json!({"op":"test","path":"/metadata/resourceVersion","value":rv})];
        if let Some(annotations) = current
            .pointer("/metadata/annotations")
            .filter(|v| !v.is_null())
        {
            if let Some(old) = annotations.get("xihe.runtime/epoch") {
                let previous = old
                    .as_str()
                    .and_then(|s| s.parse::<i64>().ok())
                    .ok_or_else(|| error("invalid deployment term"))?;
                if previous == epoch
                    && current.pointer("/spec/replicas").and_then(|v| v.as_u64())
                        == Some(u64::from(replicas))
                {
                    return Ok(json!([]));
                }
                if previous > epoch {
                    return Err(error("stale deployment term"));
                }
            }
        } else {
            patch.push(json!({"op":"add","path":"/metadata/annotations","value":{}}));
        }
        patch.push(json!({"op":"add","path":"/metadata/annotations/xihe.runtime~1epoch","value":epoch.to_string()}));
        patch.push(json!({"op":"add","path":"/spec/replicas","value":replicas}));
        Ok(json!(patch))
    }
    /// 作为 autoscale 的部署回调使用。并发变更、旧任期和失败命令均显式报错。
    pub async fn apply(&self, epoch: i64, capability: &str, replicas: u32) -> SysResult {
        if epoch <= 0 || capability != self.capability {
            return Err(error("wrong deployment target"));
        }
        self.apply_current(&self.current().await?, epoch, replicas)
            .await
    }
    async fn current(&self) -> SysResult<serde_json::Value> {
        let data = self.command("get", &["-o", "json"]).await?;
        serde_json::from_slice(&data).map_err(error)
    }
    async fn apply_current(
        &self,
        current: &serde_json::Value,
        epoch: i64,
        replicas: u32,
    ) -> SysResult {
        let patch = Self::patch(current, epoch, replicas)?;
        if patch.as_array().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        self.command("patch", &["--type=json", "-p", &patch.to_string()])
            .await?;
        Ok(())
    }
    /// 跟随协调器的副本策略执行，失败后由宿主决定是否重新参选。
    pub async fn follow(
        &self,
        coordinator: &Coordinator,
        policy: ReplicaPolicy,
        stop: &StopToken,
    ) -> SysResult {
        coordinator.scale_epoch(&policy)?;
        if policy.capability != self.capability {
            return Err(error("wrong deployment target"));
        }
        // top 可能仅覆盖部分 Pod。接管基线和第一次条件更新使用同一份 Deployment。
        let current = tokio::select! {
            biased;
            _ = stop.wait() => return Ok(()),
            result = self.current() => result?,
        };
        let replicas = current
            .pointer("/spec/replicas")
            .and_then(|n| n.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| error("invalid deployment replica count"))?;
        let mut initial = Some(current);
        coordinator
            .scale_loop(
                policy,
                stop,
                Some(replicas),
                || self.sample(),
                true,
                |epoch, cap, n| {
                    let snapshot = initial.take();
                    async move {
                        match snapshot {
                            Some(current) => self.apply_current(&current, epoch, n).await,
                            None => self.apply(epoch, &cap, n).await,
                        }
                    }
                },
            )
            .await
    }
}
#[test]
fn deployment_uses_optimistic_concurrency_and_rejects_old_leaders() {
    let obj = serde_json::json!({"metadata":{"annotations":{"xihe.runtime/epoch":"7"},"resourceVersion":"13"}});
    assert!(KubernetesDeployment::patch(&obj, 6, 1).is_err());
    let mut current = obj.clone();
    current["spec"] = serde_json::json!({"replicas":3});
    assert_eq!(
        KubernetesDeployment::patch(&current, 7, 3).unwrap(),
        serde_json::json!([])
    );
    current["spec"]["replicas"] = serde_json::json!(1);
    assert_eq!(
        KubernetesDeployment::patch(&current, 7, 3).unwrap()[2]["value"],
        3
    );
    let p = KubernetesDeployment::patch(&obj, 8, 3).unwrap();
    assert_eq!(p[0]["value"], "13");
    assert_eq!(p[1]["value"], "8");
    assert_eq!(p[2]["value"], 3);
}

#[cfg(unix)]
#[tokio::test]
async fn deployment_adapter_sends_one_conditional_update_to_the_bound_target() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("fake-kubectl");
    std::fs::write(&bin, r#"#!/bin/sh
set -eu
test "$1" = "--namespace" && test "$2" = "probe" && { test "$4" = "pod" || { test "$4" = "deployment" && test "$5" = "workers"; }; } || exit 1
case "$3" in
    top) printf 'node-a 200m 500Mi\nnode-b 400m 300Mi\n' ;;
    get) echo '{"metadata":{"resourceVersion":"12"}}' ;;
    patch) test "$6" = "--type=json" && test "$7" = "-p" || exit 1
           echo "$8" > "$0.out" ;;
    *) exit 1 ;;
esac
"#).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let d = KubernetesDeployment::new(&bin, "probe", "workers", "qa").unwrap();
    let d = d.with_metrics("app=worker", 1000, 500, 60).unwrap();
    let sample = d.sample().await.unwrap().unwrap();
    assert_eq!(
        (sample.replicas, sample.percent, sample.desired().unwrap()),
        (2, 80, 3)
    );
    assert!(d.apply(2, "other", 4).await.is_err());
    d.apply(2, "qa", 4).await.unwrap();
    let patch: serde_json::Value =
        serde_json::from_slice(&std::fs::read(bin.with_extension("out")).unwrap()).unwrap();
    assert_eq!(patch[0]["value"], "12");
    assert_eq!(patch[3]["value"], 4);
}

#[cfg(unix)]
#[tokio::test]
async fn deployment_takeover_uses_spec_when_pod_metrics_are_missing_or_partial() {
    use std::os::unix::fs::PermissionsExt;
    let ttl = Duration::from_secs(30);
    let db = Coordinator::open(":memory:", ttl)
        .unwrap()
        .campaign("new-leader", ttl)
        .await
        .unwrap()
        .unwrap();
    for (metrics, expected) in [(None, 1), (Some(""), 1), (Some("one 1000m 10Mi"), 2)] {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("kubectl");
        std::fs::write(
            &bin,
            r#"#!/bin/sh
set -eu
case "$3" in
    top) cat "$0.metrics" ;;
    get) echo '{"metadata":{"resourceVersion":"12"},"spec":{"replicas":8}}' ;;
    patch) echo "$8" >> "$0.out" ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut deployment = KubernetesDeployment::new(&bin, "probe", "workers", "qa").unwrap();
        if let Some(metrics) = metrics {
            std::fs::write(bin.with_extension("metrics"), metrics).unwrap();
            deployment = deployment
                .with_metrics("app=worker", 1000, 500, 50)
                .unwrap();
        }
        let policy = ReplicaPolicy {
            capability: "qa".into(),
            min: 1,
            max: 10,
            jobs_per_replica: 1,
            down_after: 3,
            interval: Duration::from_millis(5),
        };
        let stop = StopToken::new();
        let observe = async {
            loop {
                let log = std::fs::read_to_string(bin.with_extension("out")).unwrap_or_default();
                if log.lines().count() >= 3 {
                    stop.stop("three samples");
                    let targets: Vec<_> = log
                        .lines()
                        .take(3)
                        .map(|line| {
                            let patch: Vec<serde_json::Value> = serde_json::from_str(line).unwrap();
                            patch.last().unwrap()["value"].as_u64().unwrap()
                        })
                        .collect();
                    assert_eq!(targets, [8, 8, expected]);
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::try_join!(deployment.follow(&db, policy, &stop), observe)
        })
        .await
        .unwrap()
        .unwrap();
    }
}

#[tokio::test]
async fn new_leader_waits_for_the_full_downscale_window() {
    let ttl = Duration::from_secs(10);
    let db = Coordinator::open(":memory:", ttl)
        .unwrap()
        .campaign("new-leader", ttl)
        .await
        .unwrap()
        .unwrap();
    let policy = ReplicaPolicy {
        capability: "qa".into(),
        min: 1,
        max: 10,
        jobs_per_replica: 1,
        down_after: 3,
        interval: Duration::from_millis(1),
    };
    let stop = StopToken::new();
    let mut targets = vec![];
    let mut samples = [5, 25, 5].into_iter();
    db.reconcile_capacity(
        policy,
        &stop,
        || {
            Ok(Some(Utilization {
                replicas: 8,
                percent: samples.next().unwrap(),
                target: 50,
            }))
        },
        |_, _, n| {
            targets.push(n);
            if targets.len() == 3 {
                stop.stop("done");
            }
            std::future::ready(Ok(()))
        },
    )
    .await
    .unwrap();
    assert_eq!(targets, [8, 8, 4]);
}

#[tokio::test]
async fn reconciles_drift_without_oscillating_during_drain() {
    let ttl = Duration::from_secs(10);
    let db = Coordinator::open(":memory:", ttl)
        .unwrap()
        .campaign("leader", ttl)
        .await
        .unwrap()
        .unwrap();
    let policy = ReplicaPolicy {
        capability: "qa".into(),
        min: 1,
        max: 6,
        jobs_per_replica: 2,
        down_after: 2,
        interval: Duration::from_millis(1),
    };
    let stop = StopToken::new();
    let mut targets = vec![];
    let mut samples = [100, 100, 10, 10].into_iter();
    db.reconcile_capacity(
        policy,
        &stop,
        || {
            Ok(Some(Utilization {
                replicas: 2,
                percent: samples.next().unwrap(),
                target: 50,
            }))
        },
        |_, _, target| {
            targets.push(target);
            if targets.len() == 4 {
                stop.stop("done");
            }
            std::future::ready(Ok(()))
        },
    )
    .await
    .unwrap();
    assert_eq!(targets, [4, 4, 4, 1]);
}

/// 按认证工作者心跳为宿主登记的远程能力更新排队代价。离线代价由宿主指定。
pub struct CapacityWatcher {
    leader: tokio::sync::watch::Receiver<Coordinator>,
    targets: Vec<(crate::Entity, String)>,
    interval: Duration,
    window: Duration,
    offline: u32,
}
impl CapacityWatcher {
    /// 传入 ClusterDriver::failover_handle().subscribe() 以接收新主。
    pub fn new(
        leader: tokio::sync::watch::Receiver<Coordinator>,
        targets: Vec<(crate::Entity, String)>,
        interval: Duration,
        window: Duration,
        offline: u32,
    ) -> SysResult<Self> {
        if interval.is_zero() || window.is_zero() || targets.iter().any(|(_, c)| !valid_key(c)) {
            return Err(error("invalid discovery policy"));
        }
        Ok(Self {
            leader,
            targets,
            interval,
            window,
            offline,
        })
    }
}
#[async_trait::async_trait]
impl crate::System for CapacityWatcher {
    fn name(&self) -> &str {
        "remote_capacity"
    }
    fn access(&self) -> crate::Access {
        let mask = self
            .targets
            .iter()
            .fold(0, |mask, (id, _)| mask | crate::Shard::of(*id).bit());
        crate::Shard::all()
            .filter(|s| mask & s.bit() != 0)
            .fold(crate::Access::empty(), |a, s| {
                a.and_write_shard::<crate::WorkerProfile>(s)
            })
    }
    fn period(&self) -> Option<crate::ecs_schedule::Period> {
        Some(crate::ecs_schedule::Period::Time(self.interval))
    }
    async fn run(&mut self, ctx: crate::SystemContext) -> SysResult {
        let leader = self.leader.borrow_and_update().clone();
        let live = match leader.discover(self.window).await {
            Ok(v) => v,
            Err(e) if e.retryable => return Ok(()),
            Err(e) => return Err(e),
        };
        if self.leader.has_changed().unwrap_or(false) {
            return Ok(());
        }
        let pressure: std::collections::HashMap<_, _> = live
            .into_iter()
            .map(|a| {
                let pressure = a.pressure();
                (a.capability, pressure)
            })
            .collect();
        ctx.world
            .with_existing(&self.access(), |world| {
                for (id, cap) in &self.targets {
                    let cost = pressure.get(cap).copied().unwrap_or(self.offline);
                    if world
                        .get::<crate::WorkerProfile>(*id)
                        .and_then(|p| p.remote_pressure(cap))
                        .is_some_and(|old| old != cost)
                    {
                        world
                            .get_mut::<crate::WorkerProfile>(*id)
                            .unwrap()
                            .set_remote_pressure(cap, cost);
                    }
                }
            })
            .await;
        Ok(())
    }
}

#[tokio::test]
async fn refreshing_discovered_pressure_replaces_it_without_changing_host_load() {
    use crate::{System, SystemContext, WorkerProfile, World, WorldHandle};
    let ttl = Duration::from_secs(30);
    let db = Coordinator::open(":memory:", ttl).unwrap();
    db.submit(Job::new("one", "qa", "work")).await.unwrap();
    let Response::Claimed(Some(lease)) = db
        .handle("worker".into(), "qa".into(), Request::Claim)
        .await
        .unwrap()
    else {
        panic!("expected a claimed job");
    };
    let profile = db.discover(ttl).await.unwrap()[0]
        .profile(1, &[], "test", 1)
        .offer("local", 2, &[], "local");
    assert_eq!(profile.estimate("qa"), Some(2));
    let mut world = World::new();
    let id = world.spawn_with((profile,));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let (_tx, rx) = tokio::sync::watch::channel(db.clone());
    let mut watcher = CapacityWatcher::new(rx, vec![(id, "qa".into())], ttl, ttl, 99).unwrap();
    watcher.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|world| {
        let profile = world.get_mut::<WorkerProfile>(id).unwrap();
        assert_eq!(profile.estimate("qa"), Some(2));
        assert_eq!(profile.estimate("local"), Some(2));
        profile.set_load(3);
        assert_eq!(profile.estimate("qa"), Some(5));
    })
    .await;
    db.handle(
        "worker".into(),
        "qa".into(),
        Request::Complete {
            id: lease.job.id,
            attempt: lease.attempt,
            result: Ok("done".into()),
        },
    )
    .await
    .unwrap();
    watcher.run(ctx.clone()).await.unwrap();
    ctx.with_world_mut(|world| {
        let profile = world.get::<WorkerProfile>(id).unwrap();
        assert_eq!(profile.estimate("qa"), Some(4));
        assert_eq!(profile.estimate("local"), Some(5));
    })
    .await;
}

#[tokio::test]
async fn discovers_returning_workers_without_granting_new_roles() {
    use crate::{System, SystemContext, WorkerProfile, World, WorldHandle};
    let ttl = Duration::from_secs(30);
    let db = Coordinator::open(":memory:", ttl).unwrap();
    let mut world = World::new();
    let id = world.spawn_with((WorkerProfile::default().remote_offer("qa", 3, &[], "test", 2),));
    let ctx = SystemContext::new(WorldHandle::new(world));
    let (_tx, rx) = tokio::sync::watch::channel(db.clone());
    let mut watcher = CapacityWatcher::new(rx, vec![(id, "qa".into())], ttl, ttl, 99).unwrap();
    for expected in [102, 3] {
        watcher.run(ctx.clone()).await.unwrap();
        ctx.with_world_mut(|w| {
            assert_eq!(
                w.get::<WorkerProfile>(id).unwrap().estimate("qa"),
                Some(expected)
            )
        })
        .await;
        db.handle("worker".into(), "qa".into(), Request::Claim)
            .await
            .unwrap();
    }
}
