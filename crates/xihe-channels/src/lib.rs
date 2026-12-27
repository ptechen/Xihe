//! Credentials stay in the host process and are never returned in a snapshot.

mod inbox;
mod webhook;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;
use xihe_protocol::ChannelInfo;

type Result<T> = std::result::Result<T, String>;

/// Host callbacks for durable delivery. Only advance a cursor after accepting a batch.
pub trait InboxHost: Send + Sync + 'static {
    /// Last accepted timestamp in seconds.
    fn cursor(&self, channel: &Channel) -> Result<u64>;
    /// Publish a credential-free status update.
    fn status(&self, channel: &Channel, message: &str);
    /// Accept or deduplicate one event, checking the optional file grant again.
    fn enqueue(
        &self,
        channel: &Channel,
        event: &str,
        text: &str,
        topic: &str,
        grant: Option<&str>,
    ) -> Result<()>;
    /// Check for explicit permission before downloading a file.
    fn file_grant(&self, channel: &Channel, event: &str) -> Result<Option<String>>;
    /// Record a committed batch timestamp.
    fn advance_cursor(&self, channel: &Channel, after: u64) -> Result<()>;
}

/// Listen for direct messages on a bound channel.
pub trait ChannelReceiver {
    /// Whether the provider supports inbound events.
    fn can_receive(&self) -> bool;
    /// Run until disconnected or the owner goes away.
    fn listen(self, host: Weak<impl InboxHost>) -> impl Future<Output = ()> + Send;
}

impl ChannelReceiver for Channel {
    fn can_receive(&self) -> bool {
        matches!(
            self.info.service.as_str(),
            "telegram" | "feishu_app" | "weixin"
        )
    }
    async fn listen(self, host: Weak<impl InboxHost>) {
        match self.info.service.as_str() {
            "telegram" => self.poll(host).await,
            "feishu_app" | "weixin" => self.inbox(host).await,
            _ => (),
        }
    }
}

/// Deliver a message and return the outcome and provider receipt, if known.
pub trait ChannelSender {
    /// A cancelled in-flight send is reported as unknown and must be reconciled.
    fn deliver(
        &self,
        text: &str,
        id: &str,
        reply: Option<&str>,
    ) -> impl Future<Output = (&'static str, String)> + Send;
}
use std::time::Duration;
use tokio::sync::watch;
use webhook::OutboundHook;

#[derive(Clone)]
/// A shared, cancellable transport. Never serialize the connection itself.
pub struct Channel {
    /// Sanitized metadata safe to include in snapshots.
    pub info: ChannelInfo,
    /// Stable routing identifier restored by the host.
    pub id: String,
    secret: String,
    chat: i64,
    address: String,
    session: Arc<inbox::Session>,
    http: reqwest::Client,
    cancel: watch::Sender<bool>,
}

impl Channel {
    /// Validate a user-selected destination and create its transport.
    pub fn new(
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

    /// Credential for use by the owning host's secrets vault only.
    pub fn secret(&self) -> &str {
        &self.secret
    }
    /// Bound private recipient, for restoring the same route.
    pub fn address(&self) -> &str {
        &self.address
    }
    /// Stop inbound and outbound work on every clone.
    pub fn disconnect(&self) {
        self.cancel.send_replace(true);
    }
    /// Check whether the host has revoked this connection.
    pub fn is_disconnected(&self) -> bool {
        *self.cancel.borrow()
    }
    /// Owning agent and model.
    pub fn key(&self) -> (String, String) {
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

    async fn poll(self, workspace: Weak<impl InboxHost>) {
        let Some(after) = workspace.upgrade().and_then(|ws| ws.cursor(&self).ok()) else {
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
                host.status(&self, "轮询失败，稍后重试");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            };
            host.status(&self, "私聊监听中");
            for item in updates {
                let Some(id) = item["update_id"].as_i64().filter(|n| *n >= offset) else {
                    continue;
                };
                if let Some(text) = self.incoming(&item, after)
                    && host
                        .enqueue(&self, &id.to_string(), &text, "", None)
                        .is_err()
                {
                    host.status(&self, "接收失败，稍后重试");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    break;
                }
                offset = id.saturating_add(1);
            }
        }
    }
}

impl ChannelSender for Channel {
    async fn deliver(&self, text: &str, id: &str, reply: Option<&str>) -> (&'static str, String) {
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
