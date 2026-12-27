//! 独立任务的输入、权限和宿主验收。只有问题及允许的工具对模型可见。
use crate::Guardrails;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};

/// 发现、选型和最终报告使用不同的业务对象与模板。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    /// 允许积累经验。
    Discovery,
    /// 选择并冻结候选。
    Validation,
    /// 仅报告，禁止反馈。
    Holdout,
}

/// 同一任务的所有实验组共享这些上限。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// 模型轮数。
    pub turns: usize,
    /// 工具调用数。
    pub calls: usize,
    /// 本任务的累计 token 上限。
    pub tokens: u64,
    /// 任务墙钟限时。
    pub seconds: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            turns: 6,
            calls: 8,
            tokens: 16000,
            seconds: 90,
        }
    }
}

/// 一项经宿主审核的任务。文件名是任务内部的逻辑名，不直接作为操作系统路径。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpec {
    /// 报告中的非敏感标识。
    pub id: String,
    /// 任务族。
    pub family: String,
    /// 同一源工单或业务对象共享此键。
    pub object: String,
    /// 同一生成模板的所有改写共享此键。
    pub template: String,
    /// 固定分组。
    pub split: Split,
    /// 模型可见的问题。
    pub question: String,
    /// 初始文件快照。
    pub files: BTreeMap<String, String>,
    /// 可写的逻辑名，包括允许新建的文件。
    pub writable: BTreeSet<String>,
    /// 工具许可。
    pub tools: BTreeSet<String>,
    /// 各组相同预算。
    #[serde(default)]
    pub budget: Budget,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl TaskSpec {
    /// 检查输入预算及逻辑名。
    pub fn validate(&self) -> io::Result<()> {
        let b = &self.budget;
        if [
            &self.id,
            &self.family,
            &self.object,
            &self.template,
            &self.question,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
            || self
                .tools
                .iter()
                .any(|s| crate::Skill::sequence([s]).is_none())
            || self.files.len() + self.writable.len() > 256
            || self.files.values().any(|v| v.len() > 65536)
            || self.files.keys().chain(&self.writable).any(|s| {
                s.len() > 256
                    || s.contains(['\\', '\0'])
                    || s.split('/').any(|p| matches!(p, "" | "." | ".."))
            })
            || !(1..=64).contains(&b.turns)
            || !(1..=256).contains(&b.calls)
            || b.tokens == 0
            || !(1..=3600).contains(&b.seconds)
        {
            return Err(invalid("invalid task metadata, files, tools or limits"));
        }
        Ok(())
    }

    /// 转换为 ReAct 的执行权限。
    pub fn limits(&self) -> io::Result<Guardrails> {
        self.validate()?;
        let b = &self.budget;
        Ok(Guardrails::new()
            .allow_tools(self.tools.iter().cloned())
            .with_tool_calls(b.calls)
            .with_turns(b.turns)
            .with_token_budget(b.tokens)
            .with_time_limit(Duration::from_secs(b.seconds)))
    }
}

/// 在花费模型预算前拒绝重复或跨组泄漏。返回有序任务输入的版本。
pub trait TaskManifest {
    /// 验证三个分组并计算内容指纹。
    fn fingerprint(&self) -> io::Result<String>;
}

impl TaskManifest for [TaskSpec] {
    fn fingerprint(&self) -> io::Result<String> {
        let mut ids = BTreeSet::new();
        let mut questions = BTreeSet::new();
        let mut splits = BTreeSet::new();
        let mut keys = BTreeMap::new();
        let norm = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        for task in self {
            task.validate()?;
            if !ids.insert(norm(&task.id)) || !questions.insert(norm(&task.question)) {
                return Err(invalid("duplicate task ID or normalized question"));
            }
            for (kind, key) in [("object", &task.object), ("template", &task.template)] {
                if keys
                    .insert((kind, norm(key)), task.split)
                    .is_some_and(|split| split != task.split)
                {
                    return Err(invalid("object or template crosses partitions"));
                }
            }
            splits.insert(task.split);
        }
        if splits.len() != 3 {
            return Err(invalid("missing experiment split"));
        }
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }
}

mod acceptance;
mod workspace;
pub use acceptance::{Rule, Verdict, Verify};
pub use workspace::{Evidence, Workspace};
mod mcp;
mod process;
mod web;
pub use mcp::{McpClient, McpHttp, McpItem, McpKind, McpProgress};
pub use process::{HostCommand, Program};
pub use web::{BROWSER_SCRIPT, BrowserPage, WebSearch};
mod semantic;
mod skills;
pub use semantic::{DecisionAdvice, LearnDecision, SemanticMemory};
pub use skills::{SkillDirectory, SkillInstructions};
#[cfg(feature = "persist")]
mod ledger;
#[cfg(feature = "persist")]
pub use ledger::{OperationLedger, OperationStatus};
mod profile;
pub use profile::{PreparedTask, TaskProfile};
mod flow;
pub use flow::{FlowAdvice, FlowRecord, LearnFlow};
mod contract;
pub use contract::{Assessment, Checks, CompileChecks, Target};

#[cfg(feature = "openai")]
mod runner;
#[cfg(feature = "openai")]
pub use runner::run_task_worker;
