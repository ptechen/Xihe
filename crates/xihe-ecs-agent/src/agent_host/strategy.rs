//! 提示策略配对实验。真实问题只存摘要，候选无权修改工具和权限。
use super::{Result, complete, database, fingerprint, generate, legacy_json, normalize};
use crate::ChatClient;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path, sync::Arc};

/// 一次应用凭据。验收绑定实际使用的指令，迟到的反馈不影响新策略。
pub struct Applied {
    /// 加过前缀的完整请求。
    pub prompt: String,
    arm: String,
    owner: Arc<()>,
}

/// 试验和线上回滚共用的门槛。
pub struct SearchPolicy {
    /// 最少独立样例和线上回顾窗口。
    pub minimum: usize,
    /// 最低通过率。
    pub floor: f64,
    /// 跨进程及重启的累计实验预算。
    pub budget: usize,
}

impl Default for SearchPolicy {
    fn default() -> Self {
        Self {
            minimum: 20,
            floor: 0.9,
            budget: 10,
        }
    }
}

/// 一次配对实验的状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 无失败信号或预算不足。
    Idle,
    /// 已用尽所有预设组合。
    Exhausted,
    /// 指令失去授权。
    Blocked,
    /// 未产生净改进。
    Rejected,
    /// 替换当前指令。
    Promoted,
    /// 推理出错或不完整，已扣除试验预算。
    Interrupted,
    /// 另一宿主已改变当前策略。
    Stale,
}

struct Author {
    client: ChatClient,
    goal: String,
    approve: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

struct Validation {
    evaluator: ChatClient,
    batch: Box<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
}

/// 使用隔离客户端生成新策略，宿主逐次复核权限。
pub struct StrategySearch {
    db: Connection,
    hints: Vec<String>,
    policy: SearchPolicy,
    author: Option<Author>,
    validation: Option<Validation>,
    owner: Arc<()>,
}

/// 基于真实反馈为后续请求选择前缀。
pub trait PromptPolicy {
    /// 发出请求前预留问题指纹，防止验证集泄漏。
    fn apply(&self, question: &str) -> Result<Applied>;
    /// 接收本实例签发的凭据。仅当前策略的失败可触发新实验。
    fn observe(&self, applied: Applied, accepted: bool) -> Result<bool>;
}

impl PromptPolicy for StrategySearch {
    fn apply(&self, question: &str) -> Result<Applied> {
        if question.trim().is_empty() {
            return Err("empty question".into());
        }
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO prompts VALUES(?)",
            [Sha256::digest(normalize(question)).as_slice()],
        )?;
        let arm: String = tx.query_row("SELECT arm FROM route WHERE id=1", [], |r| r.get(0))?;
        tx.commit()?;
        let prompt = self
            .prompt(&arm, question)?
            .ok_or("unauthorized instruction")?;
        Ok(Applied {
            prompt,
            arm,
            owner: self.owner.clone(),
        })
    }

    fn observe(&self, applied: Applied, accepted: bool) -> Result<bool> {
        if !Arc::ptr_eq(&self.owner, &applied.owner) {
            return Err("foreign strategy receipt".into());
        }
        let tx = self.db.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE route SET reviewed=reviewed+1,accepted=accepted+?,misses=misses+?
            WHERE id=1 AND arm=?",
            params![accepted, !accepted, applied.arm],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        let (prior, n, good): (String, usize, usize) = tx.query_row(
            "SELECT prior,reviewed,accepted FROM route WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if n >= self.policy.minimum {
            if applied.arm != "[]" && (good as f64) < self.policy.floor * n as f64 {
                let fallback = if self.instructions(&prior)?.is_some() {
                    &prior
                } else {
                    "[]"
                };
                tx.execute(
                    "UPDATE trials SET outcome='rollback' WHERE arm=? AND outcome='promoted'",
                    [applied.arm],
                )?;
                tx.execute("UPDATE route SET arm=?,prior='[]' WHERE id=1", [fallback])?;
            }
            tx.execute("UPDATE route SET reviewed=0,accepted=0 WHERE id=1", [])?;
        }
        tx.commit()?;
        Ok(!accepted)
    }
}

impl StrategySearch {
    /// 每个目录对应一组固定预设。无预设时需要通过 with_author 提供生成器。
    pub fn open(root: impl AsRef<Path>, hints: Vec<String>, policy: SearchPolicy) -> Result<Self> {
        if policy.minimum == 0
            || policy.budget == 0
            || !(0. < policy.floor && policy.floor <= 1.)
            || hints.len() > 64
            || hints.iter().any(|h| h.trim().is_empty())
            || hints.iter().collect::<HashSet<_>>().len() != hints.len()
        {
            return Err("invalid search policy".into());
        }
        let db = database(root.as_ref(), "strategies.db")?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS prompts(digest BLOB PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS trials(id INTEGER PRIMARY KEY, arm TEXT,total INTEGER,gains INTEGER,losses INTEGER,outcome TEXT);
            CREATE TABLE IF NOT EXISTS route(id INTEGER PRIMARY KEY,policy TEXT,arm TEXT,prior TEXT,misses INTEGER,reviewed INTEGER,accepted INTEGER);")?;
        let id = fingerprint(&json!(hints), true);
        db.execute(
            "INSERT OR IGNORE INTO route VALUES(1,?,'[]','[]',0,0,0)",
            [&id],
        )?;
        if db.query_row("SELECT policy FROM route WHERE id=1", [], |r| {
            r.get::<_, String>(0)
        })? != id
        {
            return Err("changed hints require a new domain".into());
        }
        Ok(Self {
            db,
            hints,
            policy,
            author: None,
            validation: None,
            owner: Arc::new(()),
        })
    }

    /// 自动优化只使用宿主提供的独立评测客户端和新样例。
    pub fn with_validation(
        mut self,
        evaluator: ChatClient,
        batch: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        self.validation = Some(Validation {
            evaluator,
            batch: Box::new(batch),
        });
        self
    }

    /// 先提交线上结论，独立试验中断不会撤销已经提交的反馈。
    pub async fn review(&self, applied: Applied, accepted: bool) -> Result<Vec<Outcome>> {
        if self.observe(applied, accepted)?
            && let Some(validation) = &self.validation
        {
            return self
                .optimize(&validation.batch, &validation.evaluator)
                .await;
        }
        Ok(Vec::new())
    }

    /// 生成器只接收目标、已批准的提示及统计量，不接收实时问题或验证答案。
    pub fn with_author(
        mut self,
        client: ChatClient,
        goal: String,
        approve: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        if goal.trim().is_empty() || goal.chars().count() > 2048 {
            return Err("invalid strategy goal".into());
        }
        self.author = Some(Author {
            client,
            goal,
            approve: Box::new(approve),
        });
        Ok(self)
    }

    fn approved(&self, text: &str) -> bool {
        let printable = |c: char| {
            !c.is_control()
                && (!c.is_whitespace() || c == ' ')
                && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        };
        !text.is_empty()
            && text.trim() == text
            && text.chars().count() <= 512
            && text.chars().all(printable)
            && self.author.as_ref().is_some_and(|a| (a.approve)(text))
    }

    fn instructions(&self, arm: &str) -> Result<Option<Vec<String>>> {
        let mut result = vec![];
        for item in serde_json::from_str::<Vec<Value>>(arm)? {
            if let Some(hint) = item.as_u64().and_then(|i| self.hints.get(i as usize)) {
                result.push(hint.clone());
            } else if let Some(text) = item.as_str().filter(|s| self.approved(s)) {
                result.push(text.into());
            } else {
                return Ok(None);
            }
        }
        Ok(Some(result))
    }

    fn prompt(&self, arm: &str, question: &str) -> Result<Option<String>> {
        Ok(self.instructions(arm)?.map(|mut lines| {
            lines.push(question.into());
            lines.join("\n")
        }))
    }

    fn reserve(&self, candidate: Option<&str>, total: usize) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "INSERT INTO trials(arm,total,outcome)
            SELECT ?,?,'interrupted' WHERE (SELECT COUNT(*) FROM trials) < ? RETURNING id",
                params![candidate, total, self.policy.budget],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn author_prompt(
        &self,
        author: &Author,
        current: &[String],
        misses: u64,
    ) -> Result<Option<String>> {
        let previous = self
            .db
            .query_row(
                "SELECT arm,total,gains,losses,outcome FROM trials ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        json!({"total":r.get::<_,usize>(1)?,"gains":r.get::<_,Option<usize>>(2)?,
                "losses":r.get::<_,Option<usize>>(3)?,"outcome":r.get::<_,String>(4)?}),
                    ))
                },
            )
            .optional()?;
        let mut prior = Value::Null;
        if let Some((arm, metrics)) = previous {
            prior = metrics;
            if prior["outcome"] == "rejected"
                && let Some(arm) = arm
                && let Some(hints) = self.instructions(&arm)?
            {
                prior["instructions"] = json!(hints);
            }
        }
        for _ in 0..2 {
            let summary =
                json!({"goal":author.goal,"current":current,"misses":misses,"previous":prior});
            let prompt = format!(
                "Write one short single-line instruction. Return only the instruction. No examples, answers, tool requests or external references.\n{summary}"
            );
            if prompt.chars().count() <= 8192 {
                return Ok(Some(prompt));
            }
            if let Some(obj) = prior.as_object_mut() {
                obj.remove("instructions");
            }
        }
        Ok(None)
    }

    /// 验证时交替调用顺序。每次发送一条无历史、无工具的独立请求。
    pub async fn experiment(
        &self,
        cases: impl FnOnce() -> Vec<(String, String)>,
        evaluator: &ChatClient,
    ) -> Result<Outcome> {
        let (arm, misses, attempts): (String, u64, usize) = self.db.query_row(
            "SELECT arm,misses,(SELECT COUNT(*) FROM trials) FROM route WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if misses == 0 || attempts >= self.policy.budget {
            return Ok(Outcome::Idle);
        }
        let Some(current) = self.instructions(&arm)? else {
            return Ok(Outcome::Blocked);
        };
        let used = self
            .db
            .prepare("SELECT arm FROM trials WHERE arm IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<HashSet<String>>>()?;
        let existing = serde_json::from_str::<Vec<Value>>(&arm)?;
        let options = (0..self.hints.len())
            .filter(|i| !existing.contains(&json!(i)))
            .map(|i| {
                let mut next = existing.clone();
                next.push(json!(i));
                json!(next)
            })
            .chain((0..self.hints.len()).map(|i| json!([i])));
        let preset = options
            .map(|v| legacy_json(&v, true))
            .find(|s| s != &arm && !used.contains(s));
        let (candidate, charge) = if let Some(author) = &self.author
            && (preset.is_none() || attempts % 2 == 0)
        {
            let prompt = self.author_prompt(author, &current, misses)?;
            let Some(id) = self.reserve(None, 0)? else {
                return Ok(Outcome::Idle);
            };
            let Some(prompt) = prompt else {
                return Ok(Outcome::Interrupted);
            };
            let Ok(reply) = generate(&author.client, &prompt).await else {
                return Ok(Outcome::Interrupted);
            };
            if !complete(&reply) {
                return Ok(Outcome::Interrupted);
            }
            let text = reply.content;
            let candidate = legacy_json(&json!([text]), true);
            if !self.approved(&text)
                || self.hints.contains(&text)
                || candidate == arm
                || used.contains(&candidate)
            {
                self.db
                    .execute("UPDATE trials SET outcome='blocked' WHERE id=?", [id])?;
                return Ok(Outcome::Rejected);
            }
            (candidate, Some(id))
        } else if let Some(preset) = preset {
            (preset, None)
        } else {
            return Ok(Outcome::Exhausted);
        };
        let cases = cases();
        if cases.len() < self.policy.minimum
            || cases
                .iter()
                .any(|(q, a)| q.trim().is_empty() || a.trim().is_empty())
        {
            return Err("insufficient independent cases".into());
        }
        let id = {
            let tx = self.db.unchecked_transaction()?;
            let id = if let Some(id) = charge {
                tx.execute(
                    "UPDATE trials SET arm=?,total=? WHERE id=?",
                    params![candidate, cases.len(), id],
                )?;
                id
            } else if let Some(id) = self.reserve(Some(&candidate), cases.len())? {
                id
            } else {
                return Ok(Outcome::Idle);
            };
            for (q, _) in &cases {
                if tx.execute(
                    "INSERT OR IGNORE INTO prompts VALUES(?)",
                    [Sha256::digest(normalize(q)).as_slice()],
                )? != 1
                {
                    return Err("reused or duplicate test prompt".into());
                }
            }
            tx.commit()?;
            id
        };
        let (mut gains, mut losses, mut hits) = (0, 0, 0);
        let mut result = Outcome::Rejected;
        'pairs: for (i, (q, a)) in cases.iter().enumerate() {
            let mut passed = [false; 2];
            for index in [i % 2, 1 - i % 2] {
                let Some(prompt) = self.prompt([&arm, &candidate][index], q)? else {
                    result = Outcome::Blocked;
                    break 'pairs;
                };
                let Ok(reply) = generate(evaluator, &prompt).await else {
                    return Ok(Outcome::Interrupted);
                };
                if !complete(&reply) {
                    return Ok(Outcome::Interrupted);
                }
                passed[index] = reply.content.trim() == a;
            }
            gains += usize::from(!passed[0] && passed[1]);
            losses += usize::from(passed[0] && !passed[1]);
            hits += usize::from(passed[1]);
        }
        if self.instructions(&arm)?.is_none() || self.instructions(&candidate)?.is_none() {
            result = Outcome::Blocked;
        }
        let tx = self.db.unchecked_transaction()?;
        if result != Outcome::Blocked
            && gains > 0
            && losses == 0
            && hits as f64 >= self.policy.floor * cases.len() as f64
        {
            let changed = tx.execute(
                "UPDATE route SET prior=arm,arm=?,misses=0,reviewed=0,accepted=0
                 WHERE id=1 AND arm=? AND misses>0",
                params![candidate, arm],
            )?;
            result = if changed == 1 {
                Outcome::Promoted
            } else {
                Outcome::Stale
            };
        }
        tx.execute(
            "UPDATE trials SET gains=?,losses=?,outcome=? WHERE id=?",
            params![gains, losses, format!("{result:?}").to_lowercase(), id],
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// 每次拒绝后取新的一组验证问题，直至晋级、中断或耗尽预算。
    pub async fn optimize(
        &self,
        mut batch: impl FnMut() -> Vec<(String, String)>,
        evaluator: &ChatClient,
    ) -> Result<Vec<Outcome>> {
        let mut outcomes = vec![];
        for _ in 0..self.policy.budget {
            let result = self.experiment(&mut batch, evaluator).await?;
            outcomes.push(result);
            if result != Outcome::Rejected {
                break;
            }
        }
        Ok(outcomes)
    }
}
