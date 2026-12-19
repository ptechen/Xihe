//! 固定分组的已审样本集。训练数据与评测数据在任何增删或排序后仍保持隔离。
use super::*;
use crate::{Entity, EvolutionSystem, Experience, Feedback};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

/// 相同问题规范化后总是进入同一组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Partition {
    /// 可以导出用于训练。
    Train,
    /// 独立验收，禁止导出到训练集。
    Holdout,
}

#[derive(serde::Serialize)]
struct Entry {
    question: String,
    answer: String,
    holdout: bool,
}

/// 宿主只提交已获授权、已脱敏的问答。不会自动读取模型对话或工具日志。
#[derive(Default)]
pub struct Corpus {
    rows: BTreeMap<String, Entry>,
    fixtures: BTreeMap<String, (ToolDescriptor, Vec<(Value, String)>)>,
}

fn key(question: &str) -> (String, Partition) {
    let normalized = question
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let hash = Sha256::digest(normalized.as_bytes());
    let group = if hash[0] < 51 {
        Partition::Holdout
    } else {
        Partition::Train
    };
    (format!("{hash:x}"), group)
}

impl Corpus {
    /// 在技能发现、训练、采集前确定分组。约五分之一的问题留作独立评测。
    pub fn partition(question: &str) -> Partition {
        key(question).1
    }
    /// 输入独立审定的标准问答。拒绝空字段和同一规范化问题的冲突答案。
    pub fn add_reviewed(&mut self, question: &str, answer: &str) -> SysResult<Partition> {
        if question.trim().is_empty() || answer.trim().is_empty() {
            return Err(invalid("empty reviewed sample"));
        }
        let (id, group) = key(question);
        if let Some(existing) = self.rows.get(&id) {
            if existing.answer != answer {
                return Err(invalid("conflicting answers"));
            }
        } else {
            self.rows.insert(
                id,
                Entry {
                    question: question.into(),
                    answer: answer.into(),
                    holdout: group == Partition::Holdout,
                },
            );
        }
        Ok(group)
    }
    /// 线上发现过的样本不能成为独立验收证据。仅捕获已验收且属于训练分组的样本。
    pub fn capture(&mut self, e: &Experience, question: &str, answer: &str) -> SysResult<bool> {
        if !e.finished
            || e.feedback != Some(Feedback::Accepted)
            || Self::partition(question) != Partition::Train
        {
            return Ok(false);
        }
        self.add_reviewed(question, answer)?;
        Ok(true)
    }
    /// 从本轮数据集中删除一项。已导出的副本由宿主管理。
    pub fn remove(&mut self, question: &str) -> bool {
        self.rows.remove(&key(question).0).is_some()
    }
    /// 设置独立验收使用的静态工具响应。不会接触生产工具。
    pub fn fixture(&mut self, tool: ToolDescriptor, replies: Vec<(Value, String)>) {
        self.fixtures.insert(tool.name.clone(), (tool, replies));
    }
    /// 返回训练和验收样本数量。
    pub fn counts(&self) -> (usize, usize) {
        let test = self.rows.values().filter(|e| e.holdout).count();
        (self.rows.len() - test, test)
    }
    /// 仅写入训练分组，按稳定顺序输出每行一个 messages 对象。
    pub fn export_training(&self, mut out: impl Write) -> io::Result<usize> {
        let mut n = 0;
        for row in self.rows.values().filter(|e| !e.holdout) {
            serde_json::to_writer(
                &mut out,
                &json!({"messages":[{"role":"user","content":row.question},{"role":"assistant","content":row.answer}]}),
            )?;
            out.write_all(b"\n")?;
            n += 1;
        }
        Ok(n)
    }
    /// 以不同于训练记录的格式导出仅供最终验收的标准答案。
    pub fn export_holdout(&self, mut out: impl Write) -> io::Result<usize> {
        let mut n = 0;
        for row in self.rows.values().filter(|e| e.holdout) {
            serde_json::to_writer(
                &mut out,
                &json!({"question":row.question,"expected":row.answer}),
            )?;
            out.write_all(b"\n")?;
            n += 1;
        }
        Ok(n)
    }
    /// 从留出集生成严格匹配的实验。模型标识应包含版本与推理设置。
    pub fn experiment(&self, instruction: &str, model_revision: &str) -> SysResult<Experiment> {
        if model_revision.trim().is_empty() {
            return Err(invalid("missing model revision"));
        }
        let mut hash = Sha256::new();
        serde_json::to_writer(
            &mut hash,
            &(
                "xihe-exact-v1",
                instruction,
                model_revision,
                &self.rows,
                &self.fixtures,
            ),
        )
        .map_err(|_| invalid("invalid corpus"))?;
        let version = format!("{:x}", hash.finalize());
        let cases = self
            .rows
            .iter()
            .filter(|(_, e)| e.holdout)
            .map(|(id, e)| {
                let mut case = Case::exact(id, &e.question, &e.answer);
                for (tool, replies) in self.fixtures.values() {
                    case = case.fixture(tool.clone(), replies.clone())
                }
                case
            })
            .collect();
        Ok(Experiment {
            version,
            benchmark: Benchmark::new(instruction, cases)?,
        })
    }
}

/// 内容版本与留出集不可分开修改，检查点恢复时据此判定是否可继续。
pub struct Experiment {
    version: String,
    benchmark: Benchmark,
}
impl Experiment {
    /// 数据、模型设置、工具替身和指令的联合版本。
    pub fn version(&self) -> &str {
        &self.version
    }
    /// 独立验收套件。
    pub fn benchmark(&self) -> &Benchmark {
        &self.benchmark
    }
    /// 将版本和验收任务一起交给持续进化系统。
    pub fn into_evolution(
        self,
        entity: Entity,
        factory: impl Fn(&str) -> LlmService + Send + Sync + 'static,
    ) -> EvolutionSystem {
        EvolutionSystem::new(entity, self.benchmark, factory).continuous(self.version)
    }
}
