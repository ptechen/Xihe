//! A wake-up hint never includes task text, a response, a model ID or a pairing address.
//! The endpoint is deployment-controlled, never supplied by a peer.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::Duration;

pub(super) struct Notice {
    endpoint: reqwest::Url,
    body: Value,
}

impl Workspace {
    pub(in crate::workspace) async fn test_push(&self, peer: &str) -> Result<()> {
        let notice = {
            let hub = self.devices.lock().map_err(|_| "设备互联已停止")?;
            let db = hub.node.db()?;
            if !hub.active() || !db.peers()?.iter().any(|p| p.id == peer) {
                return Err("请先连接已配对设备".into());
            }
            Notice::new(db, json!({"type":"wake","target":peer}))?
        };
        notice.send().await
    }
}
impl Notice {
    pub(super) fn configured() -> Option<reqwest::Url> {
        let url = std::env::var("XIHE_PUSH_URL")
            .ok()
            .or_else(|| option_env!("XIHE_PUSH_URL").map(str::to_owned))?;
        let url = reqwest::Url::parse(&url).ok()?;
        (url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none())
        .then_some(url)
    }

    pub(super) fn envelope(db: &Ledger, action: Value) -> Result<Value> {
        let payload = json!({"protocol":"xihe.push/1","source":db.peer_id().to_string(),
            "at":jobs::now(),"nonce":Uuid::new_v4().to_string(),"action":action})
        .to_string();
        let signature = db.sign(payload.as_bytes()).map_err(|_| "设备签名失败")?;
        Ok(json!({"payload":payload,"signature":STANDARD.encode(signature)}))
    }
    pub(super) fn new(db: &Ledger, action: Value) -> Result<Self> {
        Ok(Self {
            endpoint: Self::configured().ok_or("推送地址未配置")?,
            body: Self::envelope(db, action)?,
        })
    }
    pub(super) async fn send(self) -> Result<()> {
        let result = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| "无法创建推送客户端")?
            .post(self.endpoint)
            .json(&self.body)
            .send()
            .await
            .map_err(|_| "推送服务未响应")?;
        if !result.status().is_success() {
            return Err("推送服务未确认请求".into());
        }
        Ok(())
    }
}

#[cfg(all(mobile, feature = "mobile-push"))]
impl Workspace {
    pub(crate) fn report_push_error(&self, error: String) {
        if let Ok(mut hub) = self.devices.lock() {
            hub.node.issue = error;
        }
    }

    // One serialized registration loop handles startup, settings, peer changes and retries.
    pub(crate) async fn sync_push(
        &self,
        app: &tauri::AppHandle,
        registered: &mut Option<Vec<String>>,
    ) -> Result<()> {
        use tauri_plugin_push_notifications::PushNotificationsExt;
        if Notice::configured().is_none() {
            return Ok(());
        }
        let peers = {
            let hub = self.devices.lock().map_err(|_| "设备互联已停止")?;
            let Ok(db) = hub.node.db() else { return Ok(()) };
            if hub.task.is_some() && db.get("notify")? == "1" {
                Some(db.peers()?.into_iter().map(|p| p.id).collect::<Vec<_>>())
            } else if db.get("push_registered")? == "1" {
                None
            } else {
                return Ok(());
            }
        };
        if peers.is_some() && peers == *registered {
            return Ok(());
        }
        let action = if let Some(allowed) = &peers {
            let token = tokio::time::timeout(
                Duration::from_secs(20),
                app.push_notifications().register_for_push(),
            )
            .await
            .map_err(|_| "系统推送注册超时")?
            .map_err(|_| "无法注册系统推送，请检查签名和推送配置")?
            .token;
            json!({"type":"register","platform":std::env::consts::OS,"token":token,"peers":allowed})
        } else {
            json!({"type":"forget"})
        };
        let notice = {
            let hub = self.devices.lock().map_err(|_| "设备互联已停止")?;
            let db = hub.node.db()?;
            if let Some(allowed) = &peers {
                if hub.task.is_none()
                    || db.get("notify")? != "1"
                    || !db.peers()?.iter().map(|p| &p.id).eq(allowed)
                {
                    return Ok(());
                }
                db.set("push_registered", "1")?;
            }
            Notice::new(db, action)?
        };
        *registered = None;
        notice.send().await?;
        if peers.is_none() {
            self.devices
                .lock()
                .map_err(|_| "设备互联已停止")?
                .node
                .db()?
                .set("push_registered", "0")?;
        }
        *registered = peers;
        Ok(())
    }
}

#[test]
fn signs_only_the_wake_hint() {
    let dir = tempfile::tempdir().unwrap();
    let db = Ledger::open(dir.path()).unwrap();
    let data = Notice::envelope(&db, json!({"type":"wake","target":"phone"})).unwrap();
    let payload = data["payload"].as_str().unwrap();
    let sig = STANDARD
        .decode(data["signature"].as_str().unwrap())
        .unwrap();
    assert!(db.verify(payload.as_bytes(), &sig));
    let parsed: Value = serde_json::from_str(payload).unwrap();
    assert_eq!(parsed["action"], json!({"type":"wake","target":"phone"}));
    assert_eq!(parsed.as_object().unwrap().len(), 5);
}
