//! 只传递宿主登记的不可变标识。样本、权重和执行参数由各节点在本地解析。
use super::*;

fn artifact(s: &str) -> bool {
    valid_key(s)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// 一个推理能力上的当前发布指针。修订号只增不减。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelVersion {
    /// 当前修订号。
    pub revision: i64,
    /// 已在宿主制品库登记的模型标识。
    pub version: String,
}

/// 协调器派发给专用训练工作节点的计划。每个任务只允许一次在有效租约下提交。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrainingJob {
    /// 唯一任务名。
    pub id: String,
    /// 训练节点的证书能力。
    pub trainer: String,
    /// 模型发布目标的推理能力。
    pub target: String,
    /// 已脱敏并授权的数据集快照标识。
    pub dataset: String,
    /// 计划基于的已发布版本，首次发布为空。
    pub parent: Option<ModelVersion>,
}
impl TrainingJob {
    /// 转换为持久队列任务。默认禁止租约失效后自动重复训练。
    pub fn job(&self) -> SysResult<Job> {
        if !valid_key(&self.id)
            || !valid_key(&self.trainer)
            || !valid_key(&self.target)
            || self.trainer == self.target
            || !artifact(&self.dataset)
            || self
                .parent
                .as_ref()
                .is_some_and(|v| v.revision <= 0 || !artifact(&v.version))
        {
            return Err(error("invalid training plan"));
        }
        Ok(Job::new(
            &self.id,
            &self.trainer,
            serde_json::to_string(self).map_err(error)?,
        ))
    }

    /// 从专用队列读取计划并核对工作项身份，执行前仍须由宿主授权。
    pub fn parse(job: &Job) -> SysResult<Self> {
        let plan: Self = serde_json::from_str(&job.prompt).map_err(error)?;
        if plan.job()? != *job {
            return Err(error("mismatched training plan"));
        }
        Ok(plan)
    }
}
impl Coordinator {
    /// 核对任务身份和已提交的训练结果。只有通过宿主的独立验收且父版本仍匹配才能发布。
    pub async fn release_training(
        &self,
        plan: &TrainingJob,
        approved: impl FnOnce(&str) -> bool,
    ) -> SysResult<Option<ModelVersion>> {
        let Some(JobState::Finished(version)) =
            self.reconcile(&[plan.job()?], false).await?.pop().flatten()
        else {
            return Ok(None);
        };
        if !artifact(&version)
            || plan.parent.as_ref().is_some_and(|p| p.version == version)
            || !approved(&version)
        {
            return Ok(None);
        }
        let revision = plan
            .parent
            .as_ref()
            .map_or(0, |p| p.revision)
            .checked_add(1)
            .ok_or_else(|| error("model revision overflow"))?;
        let next = ModelVersion { revision, version };
        #[cfg(feature = "postgres")]
        if let Some(pg) = self.pg() {
            return Ok(pg.release_training(plan, &next).await?.then_some(next));
        }
        let plan = plan.clone();
        self.transaction(move |tx, _| {
            let n = if let Some(prev) = plan.parent {
                tx.execute(
                    "UPDATE xihe_models SET revision=?2,version=?3
                            WHERE capability=?1 AND revision=?4 AND version=?5",
                    params![
                        plan.target,
                        next.revision,
                        next.version,
                        prev.revision,
                        prev.version
                    ],
                )
            } else {
                tx.execute(
                    "INSERT INTO xihe_models VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
                    params![plan.target, next.revision, next.version],
                )
            }
            .map_err(error)?;
            Ok((n == 1).then_some(next))
        })
        .await
    }
}
