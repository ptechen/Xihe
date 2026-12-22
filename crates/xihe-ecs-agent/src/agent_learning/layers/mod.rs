//! 在现有工作状态和经验窗口之外保存有界的语义事实、流程统计及纠错信息。
use super::{Experience, Feedback, Learning, Reflection, Skill};
mod migration;
pub use migration::{MigrationReport, MigrationVerifier};

/// 上一模型的历史统计。始终与目标实体的验收和晋级计数分开。
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct PriorEvidence {
    /// 源实体独立验收通过数。
    pub accepted: u64,
    /// 源实体拒绝或纠正数。
    pub rejected: u64,
}

/// 同一流程的独立验收结果。纠错提示只取任务序号最新的一次验收。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Procedure {
    /// 完整的工具名序列。
    pub skill: Skill,
    /// 累计通过次数。
    pub accepted: u64,
    /// 累计拒绝或纠正次数。
    pub rejected: u64,
    /// 仅供宿主参考，不计入本地投票。
    #[cfg_attr(feature = "persist", serde(default))]
    pub prior: Option<PriorEvidence>,
    /// 最近反馈对应的纠错建议。再次成功会清除建议。
    pub reflection: Option<Reflection>,
    updated: u64,
}

/// 宿主提供的事实。不会自动进入提示词。
#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub struct Fact {
    /// 本实体范围内的知识键。
    pub key: String,
    /// 当前生效的值。
    pub value: String,
    /// 可用于定位相关流程的可选关联。
    pub related: Option<Skill>,
    /// 防止旧版本覆盖之后的修订。
    pub version: u64,
    updated: u64,
}

/// 当前任务冻结的指导信息，不含任务内容。
pub struct WorkingMemory<'a> {
    /// 策略修订号。
    pub revision: u64,
    /// 仅为建议，模型仍须通过实际工具检查。
    pub suggestion: Option<&'a Skill>,
    /// 本轮采用的纠错提示。
    pub reflection: Option<Reflection>,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "persist", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Layers {
    limit: usize,
    lifetime: u64,
    version: u64,
    facts: Vec<Fact>,
    procedures: Vec<Procedure>,
}

impl Layers {
    pub(super) fn expire(&mut self, now: u64) {
        self.facts
            .retain(|item| now.saturating_sub(item.updated) <= self.lifetime);
        self.procedures
            .retain(|item| now.saturating_sub(item.updated) <= self.lifetime);
    }

    pub(super) fn digest(&mut self, sample: &Experience, now: u64) {
        let Some(skill) = &sample.skill else { return };
        if now.saturating_sub(sample.id) > self.lifetime {
            return;
        }
        let pass = match sample.feedback {
            Some(Feedback::Accepted) => true,
            Some(Feedback::Rejected | Feedback::Correct(_)) => false,
            _ => return,
        };
        let mut entry = self
            .procedures
            .iter()
            .position(|p| p.skill == *skill)
            .map(|i| self.procedures.remove(i))
            .unwrap_or_else(|| Procedure {
                skill: skill.clone(),
                accepted: 0,
                rejected: 0,
                prior: None,
                reflection: None,
                updated: 0,
            });
        if pass {
            entry.accepted += 1;
        } else {
            entry.rejected += 1;
        }
        if sample.id >= entry.updated {
            entry.updated = sample.id;
            entry.reflection = sample.reflection();
        }
        let index = self
            .procedures
            .partition_point(|v| v.updated < entry.updated);
        self.procedures.insert(index, entry);
        if self.procedures.len() > self.limit {
            self.procedures.remove(0);
        }
    }
}

impl Learning {
    /// 启用或重新设定每类汇总的保留条数和保留任务数。已有汇总保留至新上限。
    pub fn with_layers(mut self, limit: usize, lifetime: u64) -> Self {
        let layers = self.layers.get_or_insert_with(|| {
            Box::new(Layers {
                limit,
                lifetime,
                version: 0,
                facts: Vec::new(),
                procedures: Vec::new(),
            })
        });
        layers.limit = limit.max(1);
        layers.lifetime = lifetime;
        layers.expire(self.started);
        layers
            .facts
            .drain(..layers.facts.len().saturating_sub(layers.limit));
        layers
            .procedures
            .drain(..layers.procedures.len().saturating_sub(layers.limit));
        self
    }

    /// 工作记忆。终态被采集后返回 None。情节记忆通过 [Learning::experiences] 读取。
    pub fn working_memory(&self) -> Option<WorkingMemory<'_>> {
        self.trial.as_ref().map(|trial| WorkingMemory {
            revision: trial.revision,
            suggestion: trial.suggestion.as_ref(),
            reflection: trial.reflection,
        })
    }

    /// 最近使用的流程排在最后，保留窗口独立于原始经验记录。
    pub fn procedures(&self) -> &[Procedure] {
        self.layers
            .as_ref()
            .map_or(&[], |memory| memory.procedures.as_slice())
    }

    /// 语义事实的精确查询。
    pub fn fact(&self, key: &str) -> Option<&Fact> {
        self.layers
            .as_ref()?
            .facts
            .iter()
            .find(|f| f.key == key.trim())
    }

    /// 用当前版本更新知识，新增时传 None。冲突、未启用或输入超出边界时返回 None。
    pub fn remember_fact(
        &mut self,
        key: &str,
        value: &str,
        expected: Option<u64>,
        related: Option<Skill>,
    ) -> Option<u64> {
        let key = key.trim();
        if key.is_empty() || key.len() > 128 || value.trim().is_empty() || value.len() > 4096 {
            return None;
        }
        let memory = self.layers.as_mut()?;
        let index = memory.facts.iter().position(|f| f.key == key);
        if index.map(|i| memory.facts[i].version) != expected {
            return None;
        }
        let version = memory.version.checked_add(1)?;
        if let Some(i) = index {
            let old = &memory.facts[i];
            if old.value == value && old.related == related {
                return Some(old.version);
            }
            memory.facts.remove(i);
        } else if memory.facts.len() >= memory.limit {
            memory.facts.remove(0);
        }
        memory.version = version;
        memory.facts.push(Fact {
            key: key.to_owned(),
            value: value.to_owned(),
            related,
            version,
            updated: self.started,
        });
        Some(version)
    }

    /// 按知识的关联键召回流程验收和纠错信息。过期的流程不会再返回。
    pub fn related_procedure(&self, key: &str) -> Option<&Procedure> {
        let skill = self.fact(key)?.related.as_ref()?;
        self.procedures().iter().find(|p| &p.skill == skill)
    }
}
