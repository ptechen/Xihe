//! 有预算的自主学习。问题由宿主脱敏，证据必须来自多个已批准的不同主机。
use super::{Result, Review, complete, database, fingerprint, generate, normalize, now};
use crate::ChatClient;
use reqwest::{Client, Url, redirect::Policy};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

/// 宿主授权的公开问题，派生问题只能继承原访问范围。
#[derive(Clone, Serialize, Deserialize)]
pub struct Topic {
    /// 脱敏后的问题。
    pub question: String,
    /// 至少两个独立来源。
    pub sources: Vec<String>,
    /// 是否另行授权训练。
    pub train: bool,
    /// 证据有效期（秒）。
    pub ttl: u64,
}

/// 宿主固定的活动上限。
pub struct StudyPolicy {
    /// 跨重启累计尝试次数。
    pub budget: u32,
    /// 失败后的最短重试间隔（秒）。
    pub cooldown: u32,
    /// 失败派生的公开问题上限，零表示关闭发现。
    pub max_discovered: u32,
}

/// 同时包含有效答案和来源内容指纹。
pub struct Evidence {
    /// 经独立验收的答案。
    pub answer: String,
    /// 各主机返回的原文 SHA-256。
    pub sources: BTreeMap<String, String>,
    /// 到期时间（Unix 秒）。
    pub expires: f64,
}

/// 可撤回的训练队列。实现负责审核样本及幂等处理重放。
pub trait StudyTraining: Send + Sync {
    /// 已接受的样本是否已排队。
    fn schedule(&self, source: &str, question: &str, answer: &str) -> Result<bool>;
    /// 撤回该来源。重启时会再次执行。
    fn revoke(&self, source: &str) -> Result<()>;
}

/// 可由离线测试替换的固定来源读取器。
#[async_trait::async_trait]
pub trait StudySource: Sync {
    /// 读取宿主提供的 HTTPS 地址，不能从问题构造地址。
    async fn fetch(&self, url: &Url) -> Result<String>;
}

/// 无重定向、无代理、无认证、限制响应类型与长度的 HTTPS 读取器。
pub struct HttpsSource(Client);
impl HttpsSource {
    /// 每个地址最多等待十秒。
    pub fn new() -> Result<Self> {
        Ok(Self(
            Client::builder()
                .https_only(true)
                .no_proxy()
                .redirect(Policy::none())
                .timeout(Duration::from_secs(10))
                .user_agent("Xihe-Study/1.0")
                .build()?,
        ))
    }
}
fn endpoint(raw: &str) -> Result<(Url, String)> {
    let url = Url::parse(raw)?;
    let host = url
        .host_str()
        .ok_or("missing host")?
        .trim_end_matches('.')
        .to_lowercase();
    if host.is_empty()
        || url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        || raw.contains('\\')
        || raw.split_once("://").is_none_or(|(_, tail)| {
            tail.split(['/', '?'])
                .next()
                .is_none_or(|s| s.is_empty() || s.contains('@'))
        })
    {
        return Err("expected a fixed HTTPS source without credentials".into());
    }
    Ok((url, host))
}
#[async_trait::async_trait]
impl StudySource for HttpsSource {
    async fn fetch(&self, url: &Url) -> Result<String> {
        endpoint(url.as_str())?;
        let mut reply = self
            .0
            .get(url.clone())
            .header("Accept", "application/json, text/plain")
            .send()
            .await?;
        let kind = reply
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if reply.status() != 200 || !matches!(kind.as_str(), "application/json" | "text/plain") {
            return Err("source unavailable".into());
        }
        let mut data = Vec::new();
        while let Some(chunk) = reply.chunk().await? {
            if chunk.len() > 262144 - data.len() {
                return Err("source too large".into());
            }
            data.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8(data)?)
    }
}

/// 一次派发最多消耗一次预算。
#[derive(Debug, PartialEq, Eq)]
pub enum StudyOutcome {
    /// 没有到期项、暂停或预算已耗尽。
    Idle,
    /// 执行中暂停、撤权或配置变更。
    Cancelled,
    /// 练习客户端失败或答案不完整。
    Unavailable,
    /// 验收器弃权。
    Inconclusive,
    /// 无提示练习通过。
    Mastered,
    /// 证据不足或有冲突。
    Unverified,
    /// 已发布经复核的证据。
    Verified,
    /// 证据已交给授权训练队列。
    Scheduled,
}
struct Store {
    db: Connection,
    topics: BTreeMap<String, Topic>,
    generation: u64,
}

/// 单宿主调度。下载和推理期间可从另一线程暂停或撤销。
pub struct StudyLoop {
    campaign: String,
    templates: BTreeMap<String, Topic>,
    policy: StudyPolicy,
    queue: Option<Arc<dyn StudyTraining>>,
    store: Mutex<Store>,
    worker: tokio::sync::Mutex<()>,
}

/// 操作只接收宿主定义的名称，永不从模型输出读取权限。
pub trait StudyControl {
    /// 暂停或恢复。切换两次也会取消原来的请求。
    fn pause(&self, paused: bool) -> Result<()>;
    /// 永久撤销本活动下的主题及派生问题。
    fn revoke(&self, name: &str) -> Result<()>;
    /// 用独立验收结果更新优先级。
    fn observe(&self, name: &str, accepted: bool) -> Result<()>;
}

impl StudyLoop {
    /// 恢复活动、撤销记录与派生问题。策略改变后旧证据立即失效。
    pub fn open(
        root: impl AsRef<Path>,
        campaign: &str,
        templates: BTreeMap<String, Topic>,
        policy: StudyPolicy,
        queue: Option<Arc<dyn StudyTraining>>,
    ) -> Result<Self> {
        if campaign.trim().is_empty()
            || templates.is_empty()
            || policy.cooldown == 0
            || policy.budget == 0
        {
            return Err("invalid study policy".into());
        }
        for (name, t) in &templates {
            let hosts = t
                .sources
                .iter()
                .map(|s| endpoint(s).map(|(_, h)| h))
                .collect::<Result<BTreeSet<_>>>()?;
            if name.trim().is_empty()
                || t.question.trim().is_empty()
                || t.ttl == 0
                || hosts.len() < 2
                || hosts.len() != t.sources.len()
                || (t.train && queue.is_none())
            {
                return Err("invalid topic, source independence or training grant".into());
            }
        }
        let mut db = database(root.as_ref(), "study.db")?;
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS gaps(id TEXT,name TEXT,question TEXT,template TEXT,PRIMARY KEY(id,name));
          CREATE TABLE IF NOT EXISTS campaigns(id TEXT PRIMARY KEY,used INTEGER,paused INTEGER);
          CREATE TABLE IF NOT EXISTS revoked(id TEXT,name TEXT,PRIMARY KEY(id,name));
          CREATE TABLE IF NOT EXISTS agenda(id TEXT,name TEXT,policy TEXT,misses INTEGER,due REAL,answer TEXT,evidence TEXT,expires REAL,PRIMARY KEY(id,name));")?;
        tx.execute("INSERT OR IGNORE INTO campaigns VALUES(?,0,0)", [campaign])?;
        let mut topics = templates.clone();
        if policy.max_discovered > 0 {
            let mut stmt = tx.prepare("SELECT name,question,template FROM gaps WHERE id=?")?;
            let mut rows = stmt.query([campaign])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                if templates.contains_key(&name) {
                    return Err("reserved topic name".into());
                }
                if let Some(t) = templates.get(&row.get::<_, String>(2)?) {
                    topics.insert(
                        name,
                        Topic {
                            question: row.get(1)?,
                            ..t.clone()
                        },
                    );
                }
            }
        }
        let old = tx
            .prepare("SELECT name FROM agenda WHERE id=?")?
            .query_map([campaign], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for name in old.iter().filter(|k| !topics.contains_key(*k)) {
            tx.execute(
                "DELETE FROM agenda WHERE id=? AND name=?",
                params![campaign, name],
            )?;
        }
        for (name, topic) in &topics {
            tx.execute("INSERT INTO agenda VALUES(?,?,?,0,0,NULL,NULL,0)
              ON CONFLICT(id,name) DO UPDATE SET policy=excluded.policy,misses=0,due=0,answer=NULL,evidence=NULL,expires=0
              WHERE policy<>excluded.policy",params![campaign,name,fingerprint(&json!(topic),true)])?;
        }
        tx.commit()?;
        let study = Self {
            campaign: campaign.into(),
            templates,
            policy,
            queue,
            store: Mutex::new(Store {
                db,
                topics,
                generation: 0,
            }),
            worker: tokio::sync::Mutex::new(()),
        };
        study.sync_revocations()?;
        Ok(study)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>> {
        self.store
            .lock()
            .map_err(|_| "study store unavailable".into())
    }
    fn source(&self, name: &str) -> String {
        fingerprint(&json!([self.campaign, name]), true)
    }
    fn blocked(&self, s: &Store, name: &str, generation: u64) -> Result<bool> {
        Ok(s.generation != generation
            || s.db.query_row(
                "SELECT paused OR EXISTS(SELECT 1 FROM revoked WHERE id=?1 AND name=?2)
            FROM campaigns WHERE id=?1",
                params![self.campaign, name],
                |r| r.get::<_, bool>(0),
            )?)
    }

    /// 跨存储写入中断后可显式重试。重启时也会重放。
    pub fn sync_revocations(&self) -> Result<()> {
        if let Some(queue) = &self.queue {
            let s = self.lock()?;
            let mut stmt = s.db.prepare("SELECT name FROM revoked WHERE id=?")?;
            for name in stmt.query_map([&self.campaign], |r| r.get::<_, String>(0))? {
                queue.revoke(&self.source(&name?))?;
            }
        }
        Ok(())
    }

    /// 只接受宿主提取的公开问题。模板约束来源、时效及训练权限。
    pub fn learn_from_failure(&self, template: &str, public: &str) -> Result<Option<String>> {
        let t = self.templates.get(template).ok_or("unknown template")?;
        if public.trim().is_empty() || public.chars().count() > 8192 {
            return Err("invalid public question".into());
        }
        let name = format!(
            "gap-{}",
            fingerprint(&json!([template, normalize(public)]), true)
        );
        let mut s = self.lock()?;
        if self.policy.max_discovered == 0
            || self.blocked(&s, template, s.generation)?
            || self.blocked(&s, &name, s.generation)?
        {
            return Ok(None);
        }
        if self.templates.contains_key(&name) {
            return Err("reserved topic name".into());
        }
        if s.topics.contains_key(&name) {
            self.record(&s, &name, false)?;
            return Ok(Some(name));
        }
        let tx = s.db.transaction()?;
        let count: u32 = tx.query_row(
            "SELECT COUNT(*) FROM gaps WHERE id=?",
            [&self.campaign],
            |r| r.get(0),
        )?;
        if count >= self.policy.max_discovered.min(self.policy.budget) {
            return Ok(None);
        }
        let topic = Topic {
            question: public.into(),
            ..t.clone()
        };
        tx.execute(
            "INSERT INTO gaps VALUES(?,?,?,?)",
            params![self.campaign, name, public, template],
        )?;
        tx.execute(
            "INSERT INTO agenda VALUES(?,?,?,1,0,NULL,NULL,0)",
            params![self.campaign, name, fingerprint(&json!(topic), true)],
        )?;
        tx.commit()?;
        s.topics.insert(name.clone(), topic);
        Ok(Some(name))
    }

    fn record(&self, s: &Store, name: &str, accepted: bool) -> Result<()> {
        if s.db.execute(
            "UPDATE agenda SET misses=CASE WHEN ?1 THEN 0 ELSE misses+1 END,
            due=CASE WHEN ?1 THEN due ELSE min(due,?2) END WHERE id=?3 AND name=?4",
            params![
                accepted,
                now()? + u64::from(self.policy.cooldown),
                self.campaign,
                name
            ],
        )? != 1
        {
            return Err("unknown topic".into());
        }
        Ok(())
    }

    /// 每次读取前重新验收，过期或已撤销证据不可用。
    pub fn recall(&self, name: &str, review: &impl Review) -> Result<Option<Evidence>> {
        let (question, answer, sources, expires, generation) = {
            let s = self.lock()?;
            let Some(t) = s.topics.get(name) else {
                return Ok(None);
            };
            let data=s.db.query_row("SELECT answer,evidence,expires FROM agenda WHERE id=? AND name=? AND answer IS NOT NULL AND expires>?",
                params![self.campaign,name,now()?],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,f64>(2)?))).optional()?;
            let Some((answer, sources, expires)) = data else {
                return Ok(None);
            };
            (t.question.clone(), answer, sources, expires, s.generation)
        };
        if review.verify(&question, &answer) != Some(true) {
            return Ok(None);
        }
        let s = self.lock()?;
        if generation != s.generation || expires <= now()? as f64 {
            return Ok(None);
        }
        Ok(Some(Evidence {
            answer,
            sources: serde_json::from_str(&sources)?,
            expires,
        }))
    }

    fn reserve(&self) -> Result<Option<(String, Topic, u64)>> {
        let mut s = self.lock()?;
        let time = now()?;
        let tx = s.db.transaction()?;
        tx.execute("UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND expires<=? AND answer IS NOT NULL",params![self.campaign,time])?;
        let next = tx
            .query_row(
                "SELECT name FROM agenda a WHERE id=? AND due<=?
          AND NOT EXISTS(SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name)
          ORDER BY misses DESC,due,name LIMIT 1",
                params![self.campaign, time],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let Some(name) = next else {
            tx.commit()?;
            return Ok(None);
        };
        if tx.execute(
            "UPDATE campaigns SET used=used+1 WHERE id=? AND paused=0 AND used<?",
            params![self.campaign, self.policy.budget],
        )? != 1
        {
            tx.commit()?;
            return Ok(None);
        }
        tx.execute(
            "UPDATE agenda SET due=? WHERE id=? AND name=?",
            params![time + u64::from(self.policy.cooldown), self.campaign, name],
        )?;
        tx.commit()?;
        let topic = s.topics.get(&name).ok_or("unknown study topic")?.clone();
        Ok(Some((name, topic, s.generation)))
    }

    fn enabled(&self) -> Result<bool> {
        let s = self.lock()?;
        Ok(s.db.query_row(
            "SELECT used < ?2 AND paused=0 AND EXISTS(
                SELECT 1 FROM agenda a WHERE id=?1 AND NOT EXISTS(
                    SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name))
             FROM campaigns WHERE id=?1",
            params![self.campaign, self.policy.budget],
            |row| row.get(0),
        )?)
    }

    /// 周期派发。预算耗尽、活动暂停、全部撤权或收到停止信号时结束。
    pub async fn run(
        &self,
        source: &impl StudySource,
        extract: impl Fn(&str, &str) -> Option<String>,
        review: &impl Review,
        practice: Option<&ChatClient>,
        interval: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<()> {
        if interval.is_zero() {
            return Err("invalid study interval".into());
        }
        while !*stop.borrow() && self.enabled()? {
            self.tick(source, &extract, review, practice).await?;
            if !self.enabled()? {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(interval) => {},
                _ = stop.wait_for(|value| *value) => break,
            }
        }
        Ok(())
    }

    /// 预扣一次预算。可先用无提示、无工具的客户端练习，再访问固定来源。
    pub async fn tick(
        &self,
        source: &impl StudySource,
        extract: impl Fn(&str, &str) -> Option<String>,
        review: &impl Review,
        practice: Option<&ChatClient>,
    ) -> Result<StudyOutcome> {
        use StudyOutcome::*;
        let _guard = self.worker.lock().await;
        let Some((name, topic, generation)) = self.reserve()? else {
            return Ok(Idle);
        };
        if let Some(client) = practice {
            let Ok(reply) = generate(client, &topic.question).await else {
                return Ok(Unavailable);
            };
            if !complete(&reply) {
                return Ok(Unavailable);
            }
            let Some(pass) = review.verify(&topic.question, &reply.content) else {
                return Ok(Inconclusive);
            };
            let s = self.lock()?;
            if self.blocked(&s, &name, generation)? {
                return Ok(Cancelled);
            }
            self.record(&s, &name, pass)?;
            if pass {
                s.db.execute(
                    "UPDATE agenda SET due=? WHERE id=? AND name=?",
                    params![
                        now()?.checked_add(topic.ttl).ok_or("ttl overflow")?,
                        self.campaign,
                        name
                    ],
                )?;
                return Ok(Mastered);
            }
        }
        let mut votes = BTreeMap::<String, BTreeMap<String, String>>::new();
        for raw in &topic.sources {
            if self.blocked(&*self.lock()?, &name, generation)? {
                return Ok(Cancelled);
            }
            let (url, host) = endpoint(raw)?;
            if let Ok(data) = source.fetch(&url).await
                && data.len() <= 262144
                && let Some(value) = extract(&name, &data)
                    .filter(|s| !s.trim().is_empty() && s.chars().count() <= 32768)
            {
                votes
                    .entry(value)
                    .or_default()
                    .insert(host, format!("{:x}", Sha256::digest(data)));
            }
        }
        let pair = votes
            .pop_first()
            .filter(|(_, e)| votes.is_empty() && e.len() >= 2);
        let verified = match pair {
            Some((answer, evidence)) => match review.verify(&topic.question, &answer) {
                Some(true) => Some((answer, evidence)),
                Some(false) => None,
                None => return Ok(Inconclusive),
            },
            None => None,
        };
        let s = self.lock()?;
        if self.blocked(&s, &name, generation)? {
            return Ok(Cancelled);
        }
        let Some((answer, evidence)) = verified else {
            s.db.execute(
                "UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND name=?",
                params![self.campaign, name],
            )?;
            return Ok(Unverified);
        };
        let expires = now()?.checked_add(topic.ttl).ok_or("ttl overflow")?;
        s.db.execute("UPDATE agenda SET answer=?1,evidence=?2,expires=?3,due=?3,misses=0 WHERE id=?4 AND name=?5",
            params![answer,serde_json::to_string(&evidence)?,expires,self.campaign,name])?;
        if topic.train
            && let Some(queue) = &self.queue
            && queue.schedule(&self.source(&name), &topic.question, &answer)?
        {
            return Ok(Scheduled);
        }
        Ok(Verified)
    }
}

impl StudyControl for StudyLoop {
    fn pause(&self, paused: bool) -> Result<()> {
        let mut s = self.lock()?;
        s.db.execute(
            "UPDATE campaigns SET paused=? WHERE id=?",
            params![paused, self.campaign],
        )?;
        s.generation += 1;
        Ok(())
    }
    fn revoke(&self, name: &str) -> Result<()> {
        let mut s = self.lock()?;
        if !s.topics.contains_key(name) {
            return Err("unknown topic".into());
        }
        let tx = s.db.transaction()?;
        let mut targets = tx
            .prepare("SELECT name FROM gaps WHERE id=? AND template=?")?
            .query_map(params![self.campaign, name], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        targets.push(name.into());
        for target in &targets {
            tx.execute(
                "INSERT OR IGNORE INTO revoked VALUES(?,?)",
                params![self.campaign, target],
            )?;
            tx.execute(
                "UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND name=?",
                params![self.campaign, target],
            )?;
            tx.execute(
                "DELETE FROM gaps WHERE id=? AND name=?",
                params![self.campaign, target],
            )?;
        }
        tx.commit()?;
        s.generation += 1;
        drop(s);
        self.sync_revocations()
    }
    fn observe(&self, name: &str, accepted: bool) -> Result<()> {
        let s = self.lock()?;
        if !self.blocked(&s, name, s.generation)? {
            self.record(&s, name, accepted)?;
        }
        Ok(())
    }
}
