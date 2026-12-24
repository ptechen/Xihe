//! Keep messages grouped by conversation. Only the current process owns live streams.
use super::{
    Error, Result,
    catalog::{Agent, Catalog, Model, valid},
    id,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::task::AbortHandle;
use xihe_ecs_agent::agent_llm::{ChatClient, ChatMessage, GenerationRequest, TokenUsage};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Deserialize)]
pub(super) struct Route {
    agent: String,
    #[serde(default)]
    model: String,
}

#[derive(Serialize, Deserialize)]
struct Turn {
    text: String,
    time: u64,
    replies: Vec<Reply>,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    id: String,
    agent: String,
    name: String,
    color: u8,
    model: String,
    label: String,
    text: String,
    status: String,
    tokens: u64,
    #[serde(default)]
    usage: Option<TokenUsage>,
    elapsed: u64,
    error: String,
}

pub(super) struct Run {
    pub id: String,
    pub provider: ChatClient,
    pub request: GenerationRequest,
    pub stream: bool,
}

struct Live {
    started: Instant,
    room: String,
    text: String,
    abort: AbortHandle,
}

pub(super) struct Store {
    db: Connection,
    pub catalog: Catalog,
    jobs: HashMap<String, Live>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if path != Path::new(":memory:") {
            opts.open(path).map_err(|_| Error("无法创建工作台数据库"))?;
        }
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS catalog(id INTEGER PRIMARY KEY, data TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS rooms(id TEXT PRIMARY KEY,title TEXT,updated INTEGER,pinned INTEGER,
                turns INTEGER,tokens INTEGER,data TEXT NOT NULL);")?;
        let data: Option<String> = db
            .query_row("SELECT data FROM catalog WHERE id=1", [], |row| row.get(0))
            .optional()?;
        let catalog = match data {
            Some(data) => serde_json::from_str(&data)?,
            None => Catalog::default(),
        };
        let mut store = Self {
            db,
            catalog,
            jobs: HashMap::new(),
        };
        store.update(|_| Ok(()))?;
        Ok(store)
    }

    pub fn update<T>(&mut self, edit: impl FnOnce(&mut Catalog) -> Result<T>) -> Result<T> {
        let mut next = self.catalog.clone();
        let result = edit(&mut next)?;
        self.db.execute(
            "INSERT OR REPLACE INTO catalog VALUES(1,?)",
            [serde_json::to_string(&next)?],
        )?;
        self.catalog = next;
        Ok(result)
    }

    fn turns(&self, room: &str) -> Result<Vec<Turn>> {
        let raw: String = self
            .db
            .query_row("SELECT data FROM rooms WHERE id=?", [room], |r| r.get(0))
            .optional()?
            .ok_or(Error("找不到此会话"))?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn save(&self, room: &str, turns: &[Turn]) -> Result<()> {
        let total = turns
            .iter()
            .flat_map(|t| &t.replies)
            .fold(0_u64, |n, r| n.saturating_add(r.tokens))
            .min(i64::MAX as u64);
        let title = turns[0]
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(38)
            .collect::<String>();
        self.db.execute(
            "INSERT INTO rooms VALUES(?1,?2,?3,0,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET
            updated=?3,turns=?4,tokens=?5,data=?6",
            params![
                room,
                title,
                now(),
                turns.len(),
                total,
                serde_json::to_string(turns)?
            ],
        )?;
        Ok(())
    }

    pub fn room_action(&self, key: &str, action: &str, value: &str) -> Result<()> {
        let changed = match action {
            "pin" => self
                .db
                .execute("UPDATE rooms SET pinned=1-pinned WHERE id=?", [key])?,
            "rename" if valid(value, 200) => self.db.execute(
                "UPDATE rooms SET title=? WHERE id=?",
                params![value.trim(), key],
            )?,
            "delete" if !self.jobs.values().any(|j| j.room == key) => {
                self.db.execute("DELETE FROM rooms WHERE id=?", [key])?
            }
            _ => return Err(Error("请检查会话标题或先停止生成")),
        };
        if changed != 1 {
            return Err(Error("找不到此会话"));
        }
        Ok(())
    }

    pub fn state(&self, room: &str) -> Result<Value> {
        let mut stmt=self.db.prepare("SELECT id,title,updated,pinned,turns,tokens FROM rooms ORDER BY pinned DESC,updated DESC")?;
        let rooms=stmt.query_map([],|row|{
            let key:String=row.get(0)?;
            Ok(json!({"id":key,"title":row.get::<_,String>(1)?,"updated":row.get::<_,u64>(2)?,
                "pinned":row.get::<_,bool>(3)?,"turns":row.get::<_,usize>(4)?,"tokens":row.get::<_,u64>(5)?,
                "active":self.jobs.values().filter(|j|j.room==key).count()}))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut turns = if rooms.iter().any(|r| r["id"] == room) {
            self.turns(room)?
        } else {
            Vec::new()
        };
        if let Some(last) = turns.last_mut() {
            for r in &mut last.replies {
                if let Some(job) = self.jobs.get(&r.id) {
                    r.status = "running".into();
                    r.text.clone_from(&job.text);
                    r.elapsed = job.started.elapsed().as_millis() as u64;
                }
            }
        }
        let unlocked: Vec<_> = self
            .catalog
            .models
            .iter()
            .filter(|m| m.key.is_some())
            .map(|m| &m.id)
            .collect();
        Ok(json!({
            "agents": self.catalog.agents,
            "models": self.catalog.models,
            "snippets": self.catalog.snippets,
            "dark": self.catalog.dark,
            "unlocked": unlocked,
            "rooms": rooms,
            "turns": turns,
            "active": self.jobs.len()
        }))
    }

    // An agent only receives completed pairs from its own route. Changing the endpoint
    // creates a new model id, so old private prompts cannot travel with an override.
    fn request(agent: &Agent, model: &Model, turns: &[Turn], text: &str) -> GenerationRequest {
        let mut messages = Vec::new();
        let mut budget = 96000usize;
        for t in turns.iter().rev().take(24) {
            if let Some(r) = t
                .replies
                .iter()
                .find(|r| r.agent == agent.id && r.model == model.id && r.status == "done")
            {
                let Some(left) = budget.checked_sub(t.text.len() + r.text.len()) else {
                    break;
                };
                budget = left;
                messages.push(ChatMessage::assistant(&r.text));
                messages.push(ChatMessage::user(&t.text));
            }
        }
        let mut request = GenerationRequest::new(&model.name).with_system(&agent.prompt);
        request.messages.extend(messages.into_iter().rev());
        request.with_user(text)
    }

    pub fn prepare(
        &self,
        room: String,
        text: String,
        routes: Vec<Route>,
    ) -> Result<(String, Vec<Run>)> {
        if !valid(&text, 65536)
            || !(1..=6).contains(&routes.len())
            || routes.len() + self.jobs.len() > 16
        {
            return Err(Error(
                "每次选择 1 至 6 个智能体，输入不能超过 64 KB，最多同时生成 16 条回复",
            ));
        }
        if self.jobs.values().any(|job| job.room == room) {
            return Err(Error("此会话还在生成中"));
        }
        let (room, mut turns) = if room.is_empty() {
            (id(), vec![])
        } else {
            let turns = self.turns(&room)?;
            (room, turns)
        };
        if turns.len() >= 128 || serde_json::to_vec(&turns)?.len() > 4 * 1024 * 1024 {
            return Err(Error("会话已达到上限，请新建对话"));
        }
        let mut unique = HashSet::new();
        let mut runs = Vec::new();
        let mut replies = Vec::new();
        for route in routes {
            let agent = self.catalog.agent(&route.agent)?;
            if !unique.insert(&agent.id) {
                return Err(Error("不能重复选择智能体"));
            }
            let model = self.catalog.model(if route.model.is_empty() {
                &agent.model
            } else {
                &route.model
            })?;
            let id = id();
            runs.push(Run {
                id: id.clone(),
                provider: model.provider()?,
                request: Self::request(agent, model, &turns, &text),
                stream: model.stream,
            });
            // No automatic restart or retries. Only a live job can report "running".
            replies.push(Reply {
                id,
                agent: agent.id.clone(),
                name: agent.name.clone(),
                color: agent.color,
                model: model.id.clone(),
                label: model.name.clone(),
                text: String::new(),
                status: "stopped".into(),
                tokens: 0,
                usage: None,
                elapsed: 0,
                error: String::new(),
            });
        }
        turns.push(Turn {
            text,
            time: now(),
            replies,
        });
        self.save(&room, &turns)?;
        Ok((room, runs))
    }

    pub fn begin(&mut self, room: &str, id: String, abort: AbortHandle) {
        self.jobs.insert(
            id,
            Live {
                started: Instant::now(),
                room: room.into(),
                text: String::new(),
                abort,
            },
        );
    }

    pub fn append(&mut self, id: &str, text: &str) -> Result<()> {
        let job = self.jobs.get_mut(id).ok_or(Error("已停止"))?;
        if job.text.len() + text.len() > 256 * 1024 {
            return Err(Error("回复超过 256 KB，已停止"));
        }
        job.text.push_str(text);
        Ok(())
    }

    pub fn finish(&mut self, id: &str, outcome: Option<Result<TokenUsage>>) -> Result<()> {
        let job = self.jobs.remove(id).ok_or(Error("生成已结束"))?;
        if outcome.is_none() {
            job.abort.abort();
        }
        let mut turns = self.turns(&job.room)?;
        let reply = turns
            .last_mut()
            .and_then(|t| t.replies.iter_mut().find(|r| r.id == id))
            .ok_or(Error("回复不存在"))?;
        reply.text = job.text;
        reply.elapsed = job.started.elapsed().as_millis() as u64;
        match outcome {
            Some(Ok(tokens)) if !reply.text.trim().is_empty() => {
                reply.status = "done".into();
                reply.tokens = tokens.total_tokens;
                reply.usage = Some(tokens);
            }
            Some(result) => {
                reply.status = "failed".into();
                reply.error = result
                    .err()
                    .unwrap_or(Error("模型未返回文本，请检查流式设置"))
                    .0
                    .into();
            }
            None => {}
        }
        self.save(&job.room, &turns)
    }
}
