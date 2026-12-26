//! Credentials stay in the host process and are never returned in a snapshot.
mod inbox;
mod webhook;
use super::*;
use std::time::Duration;
use tokio::sync::watch;
use webhook::OutboundHook;

#[derive(Clone)]
pub(super) struct Channel {
    pub info: ChannelInfo,
    pub(super) id: String,
    pub(super) secret: String,
    chat: i64,
    pub(super) address: String,
    session: Arc<inbox::Session>,
    http: reqwest::Client,
    pub(super) cancel: watch::Sender<bool>,
}

impl Channel {
    pub(super) fn new(
        agent: String,
        model: String,
        service: String,
        secret: String,
        chat: String,
    ) -> Result<Self> {
        let address = chat.trim().to_owned();
        let chat = chat.trim().parse::<i64>().unwrap_or(0);
        let secret = secret.trim().to_owned();
        let valid = match service.as_str() {
            "webhook" => secret.valid_hook(),
            "telegram" => {
                chat > 0
                    && secret.split_once(':').is_some_and(|(bot, key)| {
                        bot.parse::<u64>().is_ok()
                            && key.len() >= 20
                            && key
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    })
            }
            "feishu" => secret
                .strip_prefix("https://open.feishu.cn/open-apis/bot/v2/hook/")
                .is_some_and(|id| {
                    id.len() >= 16 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                }),
            _ => inbox::valid(&service, &secret, &address),
        };
        if !valid || secret.len() > 2048 {
            return Err("请检查机器人凭据和私聊 ID".into());
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .timeout(Duration::from_secs(35))
            .build()
            .map_err(|_| "消息客户端不可用")?;
        let status = if !matches!(service.as_str(), "feishu" | "webhook") {
            "正在连接"
        } else {
            "等待任务推送"
        }
        .to_owned();
        let id = Uuid::new_v4().to_string();
        Ok(Self {
            info: ChannelInfo {
                agent,
                model,
                service,
                id: id.clone(),
                primary: true,
                status,
            },
            id,
            http,
            address,
            session: Default::default(),
            secret,
            chat,
            cancel: watch::channel(false).0,
        })
    }

    pub(super) fn key(&self) -> (String, String) {
        (self.info.agent.clone(), self.info.model.clone())
    }

    async fn post(&self, op: &str, data: Value) -> Result<Value> {
        let url = if self.info.service == "telegram" {
            format!("https://api.telegram.org/bot{}/{op}", self.secret)
        } else {
            self.secret.clone()
        };
        let mut response = self
            .http
            .post(url)
            .json(&data)
            .send()
            .await
            .map_err(|_| "消息服务连接失败")?;
        if !response.status().is_success() {
            return Err("消息服务拒绝请求，请检查凭据与网络".into());
        }
        let mut body = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "消息读取失败")? {
            if body.len() + chunk.len() > 1024 * 1024 {
                return Err("消息响应过大".into());
            }
            body.extend_from_slice(&chunk);
        }
        let v: Value = serde_json::from_slice(&body).map_err(|_| "消息响应无效")?;
        if self.info.service == "telegram" && v["ok"] == true {
            return Ok(v["result"].clone());
        }
        if self.info.service == "feishu" && (v["code"] == 0 || v["StatusCode"] == 0) {
            return Ok(v);
        }
        Err("消息未获确认".into())
    }

    fn incoming(&self, item: &Value, after: u64) -> Option<String> {
        let m = &item["message"];
        let text = m["text"].as_str()?.trim();
        (m["chat"]["type"] == "private"
            && m["chat"]["id"] == self.chat
            && m["from"]["id"] == self.chat
            && m["from"]["is_bot"] == false
            && m["date"].as_u64()? >= after
            && !text.is_empty()
            && text.len() <= 16000)
            .then(|| text.to_string())
    }

    async fn poll(self, workspace: std::sync::Weak<Workspace>) {
        let Some(after) = workspace.upgrade().and_then(|ws| ws.since(&self).ok()) else {
            return;
        };
        let mut offset = 0i64;
        let mut cancel = self.cancel.subscribe();
        while !*cancel.borrow_and_update() {
            let response = tokio::select! {
                _=cancel.changed()=>break,
                v=self.post("getUpdates",json!({"allowed_updates":["message"],"timeout":20,"limit":10,"offset":offset}))=>v
            };
            let Some(host) = workspace.upgrade() else {
                break;
            };
            let Ok(Value::Array(updates)) = response else {
                host.channel_status(&self, "轮询失败，稍后重试");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            };
            host.channel_status(&self, "私聊监听中");
            for item in updates {
                let Some(id) = item["update_id"].as_i64().filter(|n| *n >= offset) else {
                    continue;
                };
                if let Some(text) = self.incoming(&item, after)
                    && host.receive(&self, &id.to_string(), &text, "").is_err()
                {
                    host.channel_status(&self, "接收失败，稍后重试");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    break;
                }
                offset = id.saturating_add(1);
            }
        }
    }
}

impl State {
    pub(super) fn destination(&self, a: &Agent, origin: &Origin) -> Result<Channel> {
        let target = match origin {
            Origin::Incoming(_, id, _) => Some(id.as_str()),
            Origin::Scheduled(model, id) => Some(
                self.saved
                    .data
                    .desk(&a.id, model)
                    .and_then(|d| d.schedules.iter().find(|t| t.id == *id))
                    .ok_or("计划已变更")?
                    .destination
                    .as_str(),
            ),
            _ => None,
        };
        self.channels
            .values()
            .find(|c| {
                c.info.agent == a.id
                    && c.info.model == a.model
                    && target.map_or(c.info.primary, |id| c.id == id)
                    && !*c.cancel.borrow()
            })
            .cloned()
            .ok_or_else(|| "请核对原渠道和接收方再恢复计划".into())
    }
}

impl Workspace {
    pub(super) fn primary(&self, id: &str) -> Result<()> {
        let mut s = self.lock()?;
        let key = s.channels.get(id).ok_or("连接已失效")?.key();
        self.query(|db| {
            db.execute(
                "UPDATE vault SET preferred=(id=?1) WHERE agent=?2 AND model=?3",
                rusqlite::params![id, key.0, key.1],
            )
        })?;
        for c in s.channels.values_mut().filter(|c| c.key() == key) {
            c.info.primary = c.id == id
        }
        self.changed();
        Ok(())
    }
    pub(super) fn disconnect(&self, id: &str) -> Result<()> {
        let mut s = self.lock()?;
        self.forget(id)?;
        if let Some(c) = s.channels.remove(id) {
            c.cancel.send_replace(true);
        }
        self.clear_channel(id)
    }
    pub(super) fn channel(
        self: &Arc<Self>,
        agent: String,
        model: String,
        service: String,
        secret: String,
        chat: String,
    ) -> Result<()> {
        if service == "off" {
            let ids = self
                .lock()?
                .channels
                .values()
                .filter(|c| c.info.agent == agent && c.info.model == model)
                .map(|c| c.id.clone())
                .collect::<Vec<_>>();
            for id in ids {
                self.disconnect(&id)?
            }
            return Ok(());
        }
        self.lock()?.bound(&agent, &model)?;
        self.attach_channel(Channel::new(agent, model, service, secret, chat)?)
    }
    pub(super) fn attach_channel(self: &Arc<Self>, mut c: Channel) -> Result<()> {
        let mut s = self.lock()?;
        s.pinned(&c.info.agent, &c.info.model)?;
        let key = c.key();
        if s.channels
            .values()
            .any(|old| old.secret == c.secret && old.key() != key)
        {
            return Err("该机器人已绑定其他智能体".into());
        }
        if let Some(old) = s
            .channels
            .values()
            .find(|old| old.key() == key && old.info.service == c.info.service)
            .cloned()
        {
            self.forget(&old.id)?;
            self.clear_channel(&old.id)?;
            old.cancel.send_replace(true);
            s.channels.remove(&old.id);
        }
        c.info.primary = !s
            .channels
            .values()
            .any(|old| old.key() == key && old.info.primary);
        s.channels.insert(c.id.clone(), c.clone());
        self.changed();
        if c.info.service == "telegram" {
            tokio::spawn(c.poll(Arc::downgrade(self)));
        } else if matches!(c.info.service.as_str(), "feishu_app" | "weixin") {
            tokio::spawn(c.inbox(Arc::downgrade(self)));
        }
        Ok(())
    }
    pub(super) fn channel_status(&self, c: &Channel, message: &str) {
        if let Ok(mut s) = self.lock()
            && let Some(entry) = s.channels.get_mut(&c.id)
            && entry.info.status != message
        {
            entry.info.status = message.into();
            self.changed();
        }
    }
}
impl Channel {
    pub(super) async fn deliver(
        &self,
        text: &str,
        id: &str,
        reply: Option<&str>,
    ) -> (&'static str, String) {
        use sha2::{Digest, Sha256};
        let reference = Uuid::from_slice(&Sha256::digest(id.as_bytes())[..16])
            .expect("16 bytes")
            .to_string();
        let c = self;
        let mut cancel = c.cancel.subscribe();
        if *cancel.borrow_and_update() {
            return ("failed", String::new());
        }
        let mut answer: String = text.chars().take(1900).collect();
        if answer.len() < text.len() {
            answer.push_str("\n…完整结果见 Xihe")
        }
        let send = async {
            if c.info.service == "webhook" {
                return c.secret.deliver_hook(&c.http, &answer).await;
            }
            if matches!(c.info.service.as_str(), "feishu_app" | "weixin") {
                return c.send_text(answer, &reference, reply).await;
            }
            let body = if c.info.service == "feishu" {
                json!({"msg_type":"text","content":{"text":answer}})
            } else {
                json!({"chat_id":c.chat,"text":answer,"link_preview_options":{"is_disabled":true}})
            };
            c.post("sendMessage", body).await
        };
        tokio::select! {
            _=cancel.changed()=>("unknown",String::new()),
            v=send=>match v{
                Ok(v)=>{
                    let receipt=v.get("message_id").or_else(||v["data"].get("message_id"))
                        .map(|value|value.as_str().map(str::to_owned).unwrap_or_else(||value.to_string())).unwrap_or_default();
                    ("sent",receipt)
                },
                Err(e) if e.contains("拒绝") || e.contains("请先私聊")=>("failed",String::new()),
                Err(_)=>("unknown",String::new()),
            }
        }
    }
}

#[test]
fn only_recent_authorized_direct_messages_are_accepted() {
    let c = Channel::new(
        "a".into(),
        "m".into(),
        "telegram".into(),
        "1234:xxxxxxxxxxxxxxxxxxxx".into(),
        "12".into(),
    )
    .unwrap();
    let mut event = json!({"message":{"chat":{"type":"private","id":12},"from":{"id":12,"is_bot":false},"date":42,"text":"hello"}});
    assert_eq!(c.incoming(&event, 40).as_deref(), Some("hello"));
    assert_eq!(c.incoming(&event, 43), None);
    event["message"]["from"]["id"] = json!(13);
    assert_eq!(c.incoming(&event, 40), None);
    assert!(
        Channel::new(
            "a".into(),
            "m".into(),
            "feishu".into(),
            "https://other.invalid/hook".into(),
            "".into()
        )
        .is_err()
    );
}
