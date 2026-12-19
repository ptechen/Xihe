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

impl Coordinator {
    /// 自动调整副本数量。调用者提供幂等的部署回调，参数依次为任期、能力和目标数量。
    /// 仅在持有主身份时运行。新主接管后重新校准，单次缩容采用观察窗口中的最高需求。
    pub async fn autoscale<F: std::future::Future<Output = SysResult>>(
        &self,
        policy: ReplicaPolicy,
        stop: &StopToken,
        mut apply: impl FnMut(i64, String, u32) -> F,
    ) -> SysResult {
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
        let mut previous = None;
        let (mut low, mut peak) = (0u32, 0u32);
        while !stop.is_stopped() {
            let count = self.backlog(&policy.capability).await?;
            let mut target = count
                .div_ceil(policy.jobs_per_replica)
                .clamp(policy.min, policy.max);
            let decrease = previous.is_some_and(|n| target < n);
            if decrease {
                low += 1;
                peak = peak.max(target);
                target = peak;
            } else {
                low = 0;
                peak = 0;
            }
            if previous != Some(target) && (!decrease || low >= policy.down_after) {
                if stop.is_stopped() {
                    break;
                }
                apply(epoch, policy.capability.clone(), target).await?;
                previous = Some(target);
                low = 0;
                peak = 0;
            }
            tokio::select! {_=stop.wait()=>break,_=tokio::time::sleep(policy.interval)=>{}}
        }
        Ok(())
    }
    async fn backlog(&self, cap: &str) -> SysResult<u32> {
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
