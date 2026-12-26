//! Inbound text is deliberately dispatched through Origin::Incoming. It cannot
//! grant itself the desktop's memory, history, tools, adapters or task API.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

use tokio::sync::Mutex as AsyncMutex;

const FEISHU: &str = "https://open.feishu.cn/open-apis";
const WEIXIN: &str = "https://ilinkai.weixin.qq.com/ilink/bot";

#[derive(Default)]
pub(super) struct Session {
    tenant: AsyncMutex<(u64, String)>,
    context: Mutex<String>,
    #[cfg(test)]
    endpoint: Option<String>,
}

struct Text {
    id: String,
    body: String,
    context: String,
    topic: String,
}

pub(super) fn valid(service: &str, secret: &str, address: &str) -> bool {
    let ident = |s: &str, p: &str| {
        s.starts_with(p)
            && s.len() > p.len()
            && s.len() < 160
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    };
    let credential = |s: &str| s.len() >= 12 && s.bytes().all(|b| b.is_ascii_graphic());
    match service {
        "weixin" => {
            credential(secret)
                && address.ends_with("@im.wechat")
                && address.len() < 160
                && address
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-@.".contains(&b))
        }
        "feishu_app" => {
            secret
                .split_once(':')
                .is_some_and(|(app, key)| ident(app, "cli_") && credential(key))
                && address
                    .split_once(':')
                    .is_some_and(|(chat, user)| ident(chat, "oc_") && ident(user, "ou_"))
        }
        _ => false,
    }
}

async fn json_response(request: reqwest::RequestBuilder) -> Result<Value> {
    let mut response = request
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| "渠道请求失败")?;
    let mut body = vec![];
    while let Some(bytes) = response.chunk().await.map_err(|_| "读取中断")? {
        if body.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err("事件过大".into());
        }
        body.extend_from_slice(&bytes);
    }
    let data: Value = serde_json::from_slice(&body).map_err(|_| "渠道返回格式错误")?;
    if !data.is_object()
        || ["ret", "errcode", "code"]
            .iter()
            .any(|k| data.get(k).is_some_and(|v| *v != 0))
    {
        return Err(if data["ret"] == -14 || data["errcode"] == -14 {
            "登录已失效，请重新连接"
        } else {
            "渠道拒绝请求"
        }
        .into());
    }
    Ok(data)
}

impl Channel {
    // Owner-initiated iLink binding only. Tokens go to the local confirmation form.
    pub(in crate::workspace) async fn wechat_bind(code: &str, pin: &str) -> Result<Value> {
        if code.len() > 4096 || pin.len() > 12 || !pin.bytes().all(|c| c.is_ascii_digit()) {
            return Err("微信验证码无效".into());
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(35))
            .build()
            .map_err(|_| "消息客户端不可用")?;
        if code.is_empty() {
            let reply = json_response(
                client
                    .post(format!("{WEIXIN}/get_bot_qrcode?bot_type=3"))
                    .json(&json!({"local_token_list":[]})),
            )
            .await?;
            let qr = reply["qrcode"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .ok_or("无法获取绑定码")?;
            let content = reply["qrcode_img_content"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 2048)
                .ok_or("无法显示绑定码")?;
            return Ok(json!({"code":qr,"content":content}));
        }
        let mut poll = client
            .get(format!("{WEIXIN}/get_qrcode_status"))
            .query(&[("qrcode", code)]);
        if !pin.is_empty() {
            poll = poll.query(&[("verify_code", pin)])
        }
        Self::binding_status(json_response(poll).await?)
    }
    fn binding_status(reply: Value) -> Result<Value> {
        match reply["status"].as_str().unwrap_or("") {
            "wait" | "scaned" => Ok(json!({"waiting":true})),
            s if s.contains("need_verifycode") => Ok(json!({"pin":true})),
            "confirmed" => {
                if reply["baseurl"]
                    .as_str()
                    .is_some_and(|url| url.trim_end_matches('/') != "https://ilinkai.weixin.qq.com")
                {
                    return Err("该账号需要其他服务地址，请手动连接".into());
                }
                let user = reply["ilink_user_id"].as_str().unwrap_or_default();
                let secret = reply["bot_token"].as_str().unwrap_or_default();
                if !valid("weixin", secret, user) || secret.len() > 2048 {
                    return Err("绑定信息无效".into());
                }
                Ok(json!({"user":user,"token":secret}))
            }
            _ => Err("绑定已失效或需要其他验证，请重新扫码或手动连接".into()),
        }
    }
    fn endpoint(&self, base: &'static str) -> &str {
        #[cfg(test)]
        if let Some(url) = self.session.endpoint.as_deref() {
            return url;
        }
        base
    }
    async fn ilink(&self, method: &str, mut payload: Value) -> Result<Value> {
        payload["base_info"] = json!({"channel_version":"2.4.8","bot_agent":"Xihe/0.1.0"});
        let uin = STANDARD.encode((Uuid::new_v4().as_u128() as u32).to_string());
        json_response(
            self.http
                .post(format!("{}/{method}", self.endpoint(WEIXIN)))
                .bearer_auth(&self.secret)
                .header("AuthorizationType", "ilink_bot_token")
                .header("X-WECHAT-UIN", uin)
                .header("iLink-App-Id", "bot")
                .header("iLink-App-ClientVersion", "132104")
                .json(&payload),
        )
        .await
    }
    async fn tenant(&self) -> Result<String> {
        let mut token = self.session.tenant.lock().await;
        if jobs::now() < token.0 {
            return Ok(token.1.clone());
        }
        let (app, key) = self.secret.split_once(':').ok_or("应用配置错误")?;
        let data = json_response(
            self.http
                .post(format!(
                    "{}/auth/v3/tenant_access_token/internal",
                    self.endpoint(FEISHU)
                ))
                .json(&json!({"app_id":app,"app_secret":key})),
        )
        .await?;
        let access = data["tenant_access_token"]
            .as_str()
            .ok_or("授权失败")?
            .to_owned();
        *token = (
            jobs::now().saturating_add(
                data["expire"]
                    .as_u64()
                    .unwrap_or(60)
                    .saturating_sub(60)
                    .min(6900),
            ),
            access.clone(),
        );
        Ok(access)
    }
    fn parse_message(&self, item: &Value, after: u64) -> Option<Text> {
        let msg = if self.info.service == "weixin" {
            if item["from_user_id"] != self.address
                || item["message_type"] != 1
                || item["create_time_ms"].as_u64()? < after
                || item["group_id"].as_str().is_some_and(|s| !s.is_empty())
                || matches!(item["message_state"].as_u64(), Some(0 | 1))
            {
                return None;
            }
            let items = item["item_list"].as_array()?;
            let body = if let Some(m) = items.iter().find(|v| v["type"] == 1) {
                m["text_item"]["text"].as_str()?.trim().to_owned()
            } else {
                let voice = items.iter().find(|v| v["type"] == 3)?;
                let transcript = voice["voice_item"]["text"].as_str()?.trim();
                if transcript.is_empty() {
                    return None;
                }
                format!("[语音] {transcript}")
            };
            Text {
                id: item["message_id"].as_u64()?.to_string(),
                body,
                topic: String::new(),
                context: item["context_token"].as_str()?.to_owned(),
            }
        } else {
            let (chat, user) = self.address.split_once(':')?;
            if item["chat_id"] != chat
                || item["sender"]["id"] != user
                || item["sender"]["sender_type"] != "user"
                || !matches!(item["msg_type"].as_str(), Some("text" | "post"))
                || item["deleted"] == true
                || item["create_time"].as_str()?.parse::<u64>().ok()? < after
            {
                return None;
            }
            let body: Value = serde_json::from_str(item["body"]["content"].as_str()?).ok()?;
            Text {
                id: item["message_id"].as_str()?.to_owned(),
                body: if item["msg_type"] == "text" {
                    body["text"].as_str()?.trim().to_owned()
                } else {
                    Self::post_text(&body)?
                },
                topic: item["thread_id"].as_str().unwrap_or_default().into(),
                context: String::new(),
            }
        };
        (!msg.body.is_empty()
            && msg.body.len() <= 16000
            && !msg.id.is_empty()
            && msg.id.len() < 256)
            .then_some(msg)
    }
    fn post_text(body: &Value) -> Option<String> {
        let post = body
            .get("zh_cn")
            .or_else(|| body.get("en_us"))
            .unwrap_or(body);
        let mut text = post["title"].as_str().unwrap_or("").to_owned();
        for line in post["content"].as_array()? {
            text.push('\n');
            for part in line.as_array()? {
                if matches!(part["tag"].as_str(), Some("text" | "a" | "md")) {
                    text.push_str(part["text"].as_str().unwrap_or_default());
                }
            }
        }
        // Formatting, link labels and transcriptions cannot become approval commands.
        (!text.trim().is_empty()).then(|| format!("[飞书] {}", text.trim()))
    }
    // Only the sender's own attachment in the quoted message can supply source data.
    async fn file_task(&self, item: &Value, command: &str) -> Result<String> {
        let invalid = "请回复同一会话内本人发送的 UTF-8 文本文件";
        let safe = |s: &str| {
            !s.is_empty()
                && s.len() < 256
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        };
        let id = item["parent_id"]
            .as_str()
            .filter(|s| safe(s))
            .ok_or(invalid)?;
        let question = command.strip_prefix("/file").unwrap_or("").trim();
        if question.is_empty() || question.len() > 8192 || question.contains(['\r', '\n']) {
            return Err(invalid.into());
        }
        let token = self.tenant().await?;
        let url = format!("{}/im/v1/messages/{id}", self.endpoint(FEISHU));
        let data = json_response(self.http.get(&url).bearer_auth(&token)).await?;
        let file = &data["data"]["items"][0];
        let (chat, user) = self.address.split_once(':').ok_or(invalid)?;
        if file["message_id"] != id
            || file["chat_id"] != chat
            || file["sender"]["id"] != user
            || file["sender"]["sender_type"] != "user"
            || file["deleted"] == true
            || file["msg_type"] != "file"
            || file["thread_id"].as_str().unwrap_or_default()
                != item["thread_id"].as_str().unwrap_or_default()
        {
            return Err(invalid.into());
        }
        let body: Value = serde_json::from_str(file["body"]["content"].as_str().ok_or(invalid)?)
            .map_err(|_| invalid)?;
        let key = body["file_key"]
            .as_str()
            .filter(|s| safe(s))
            .ok_or(invalid)?;
        let name = body["file_name"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(
            name.rsplit_once('.').map(|p| p.1),
            Some("txt" | "md" | "json" | "csv" | "tsv" | "log")
        ) {
            return Err(invalid.into());
        }
        let mut r = self
            .http
            .get(format!("{url}/resources/{key}?type=file"))
            .bearer_auth(token)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| invalid)?;
        let mut buf = Vec::new();
        while let Some(chunk) = r.chunk().await.map_err(|_| invalid)? {
            if buf.len() + chunk.len() > 65536 {
                return Err(invalid.into());
            }
            buf.extend_from_slice(&chunk);
        }
        let source = std::str::from_utf8(&buf).map_err(|_| invalid)?;
        if source.trim().is_empty() || source.contains('\0') {
            return Err(invalid.into());
        }
        Ok(format!("/task {question}\n{source}"))
    }
    async fn fetch(&self, cursor: &mut String, after: u64) -> Result<Vec<Value>> {
        if self.info.service == "weixin" {
            let v = self
                .ilink("getupdates", json!({"get_updates_buf":cursor}))
                .await?;
            if let Some(next) = v["get_updates_buf"].as_str().filter(|s| !s.is_empty()) {
                *cursor = next.to_owned()
            }
            return Ok(v["msgs"].as_array().cloned().unwrap_or_default());
        }
        let (chat, _) = self.address.split_once(':').ok_or("会话无效")?;
        let token = self.tenant().await?;
        let mut req = self
            .http
            .get(format!("{}/im/v1/messages", self.endpoint(FEISHU)))
            .bearer_auth(token)
            .query(&[
                ("container_id_type", "chat"),
                ("container_id", chat),
                ("page_size", "50"),
                ("sort_type", "ByCreateTimeAsc"),
                ("start_time", &(after / 1000).to_string()),
            ]);
        if !cursor.is_empty() {
            req = req.query(&[("page_token", &*cursor)]);
        }
        let v = json_response(req).await?;
        if v["code"] != 0 {
            return Err("消息获取失败".into());
        }
        *cursor = if v["data"]["has_more"] == true {
            v["data"]["page_token"]
                .as_str()
                .ok_or("缺少游标")?
                .to_owned()
        } else {
            String::new()
        };
        Ok(v["data"]["items"].as_array().cloned().unwrap_or_default())
    }
    pub(super) async fn send_text(
        &self,
        text: String,
        reference: &str,
        reply: Option<&str>,
    ) -> Result<Value> {
        if self.info.service == "weixin" {
            let context = self.session.context.lock().map_err(|_| "会话失效")?.clone();
            if context.is_empty() {
                return Err("请先私聊机器人".into());
            }
            return self
                .ilink(
                    "sendmessage",
                    json!({"msg":{"from_user_id":"","to_user_id":self.address,
                "client_id":reference,"message_type":2,"message_state":2,"context_token":context,
                "item_list":[{"type":1,"text_item":{"text":text}}]}}),
                )
                .await;
        }
        let (chat, _) = self.address.split_once(':').ok_or("会话无效")?;
        let mut data =
            json!({"msg_type":"text","content":json!({"text":text}).to_string(),"uuid":reference});
        let endpoint = self.endpoint(FEISHU);
        let url = if let Some(parent) = reply.filter(|s| !s.is_empty()) {
            if !parent
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err("话题消息标识无效".into());
            }
            data["reply_in_thread"] = json!(true);
            format!("{endpoint}/im/v1/messages/{parent}/reply")
        } else {
            data["receive_id"] = json!(chat);
            format!("{endpoint}/im/v1/messages?receive_id_type=chat_id")
        };
        let v = json_response(
            self.http
                .post(url)
                .bearer_auth(self.tenant().await?)
                .json(&data),
        )
        .await?;
        if v["code"] != 0 {
            return Err("飞书发送未确认".into());
        }
        Ok(v)
    }
    pub(super) async fn inbox(self, workspace: std::sync::Weak<Workspace>) {
        let mut cancel = self.cancel.subscribe();
        let mut cursor = String::new();
        let Some(since) = workspace.upgrade().and_then(|ws| ws.since(&self).ok()) else {
            return;
        };
        let mut after = since * 1000;
        let mut watermark = after;
        let wx = self.info.service == "weixin";
        while !*cancel.borrow_and_update() {
            let previous = cursor.clone();
            let result =
                tokio::select! {_=cancel.changed()=>break,v=self.fetch(&mut cursor,after)=>v};
            let Some(host) = workspace.upgrade() else {
                break;
            };
            let delay = match result {
                Err(e) => {
                    host.channel_status(&self, &e);
                    if e.starts_with("登录") {
                        break;
                    }
                    self.session.tenant.lock().await.0 = 0;
                    25
                }
                Ok(items) => {
                    host.channel_status(&self, "正在监听指定会话");
                    let mut committed = true;
                    for item in items {
                        if !wx
                            && let Some(t) = item["create_time"]
                                .as_str()
                                .and_then(|s| s.parse::<u64>().ok())
                        {
                            watermark = watermark.max(t);
                        }
                        let Some(msg) = self.parse_message(&item, after) else {
                            continue;
                        };
                        if wx && let Ok(mut context) = self.session.context.lock() {
                            *context = msg.context;
                        }
                        let received = if !wx && msg.body.split_whitespace().next() == Some("/file")
                        {
                            use rusqlite::OptionalExtension;
                            let grant=host.query(|db|db.query_row("SELECT token FROM grants WHERE route=?1 AND NOT EXISTS(SELECT 1 FROM inbound WHERE route=?1 AND event=?2)",rusqlite::params![self.id,msg.id],|r|r.get::<_,String>(0)).optional());
                            match grant {
                                Ok(Some(token)) => {
                                    let body = self
                                        .file_task(&item, &msg.body)
                                        .await
                                        .unwrap_or_else(|_| "/file".into());
                                    host.receive_bound(
                                        &self,
                                        &msg.id,
                                        &body,
                                        &msg.topic,
                                        Some(&token),
                                    )
                                }
                                Ok(None) => host.receive(&self, &msg.id, "/file", &msg.topic),
                                Err(e) => Err(e),
                            }
                        } else {
                            host.receive(&self, &msg.id, &msg.body, &msg.topic)
                        };
                        if received.is_err() {
                            committed = false;
                            break;
                        }
                    }
                    if !committed {
                        cursor = previous;
                        host.channel_status(&self, "接收失败，稍后重试");
                        5
                    } else if !wx && cursor.is_empty() {
                        after = watermark;
                        let _ = host.query(|db| {
                            db.execute(
                                "UPDATE cursors SET since=max(since,?) WHERE route=?",
                                rusqlite::params![after / 1000, self.id],
                            )
                        });
                        5
                    } else {
                        1
                    }
                }
            };
            drop(host);
            tokio::select! {_=cancel.changed()=>return,_=tokio::time::sleep(Duration::from_secs(delay))=>{}}
        }
    }
}

#[test]
fn filter_inbox() {
    let mut wx = json!({"message_id":44,"message_type":1,"create_time_ms":1200,"context_token":"ticket",
        "from_user_id":"friend@im.wechat","item_list":[{"type":1,"text_item":{"text":"ok"}}]});
    let channel = Channel::new(
        "a".into(),
        "m".into(),
        "weixin".into(),
        "abcdefghijklmnopqrst".into(),
        "friend@im.wechat".into(),
    )
    .unwrap();
    assert_eq!(channel.parse_message(&wx, 1200).unwrap().body, "ok");
    assert!(channel.parse_message(&wx, 1300).is_none());
    wx["group_id"] = json!("group");
    assert!(channel.parse_message(&wx, 1000).is_none());
    let fs = Channel::new(
        "a".into(),
        "m".into(),
        "feishu_app".into(),
        "cli_test:abcdefghijkl".into(),
        "oc_1:ou_2".into(),
    )
    .unwrap();
    let mut msg = json!({"chat_id":"oc_1","sender":{"id":"ou_2","sender_type":"user"},"message_id":"m1",
        "msg_type":"text","body":{"content":"{\"text\":\"你好\"}"},"create_time":"1000"});
    assert_eq!(fs.parse_message(&msg, 1000).unwrap().body, "你好");
    msg["sender"]["id"] = json!("ou_other");
    assert!(fs.parse_message(&msg, 1000).is_none());
}

#[tokio::test]
async fn local_protocol_round_trip() {
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };
    let mock = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let endpoint = format!("http://{}", mock.local_addr().unwrap());
    let job = tokio::spawn(async move {
        let mut captured = vec![];
        for reply in [
            json!({"ret":0,"get_updates_buf":"position","msgs":[{"message_id":7,"message_type":1,"create_time_ms":42,
                "from_user_id":"xyz@im.wechat","context_token":"reply-ticket","item_list":[{"type":1,"text_item":{"text":"ping"}}]}]}),
            json!({"ret":0}),
            json!({"code":0,"expire":7200,"tenant_access_token":"tenant-fixture"}),
            json!({"code":0,"data":{"items":[{"message_id":"m1","chat_id":"oc_chat","sender":{"sender_type":"user","id":"ou_user"},
                "create_time":"42","msg_type":"text","body":{"content":"{\"text\":\"ping\"}"}}]}}),
            json!({"code":0,"data":{"message_id":"success"}}),
            json!({"code":0,"data":{"message_id":"thread-reply"}}),
            json!({"code":0,"data":{"items":[{"message_id":"om_file","chat_id":"oc_chat","sender":{"id":"ou_user","sender_type":"user"},"msg_type":"file","body":{"content":"{\"file_name\":\"data.csv\",\"file_key\":\"file_mock\"}"}}]}}),
            json!([1, 2]),
        ] {
            let (socket, _) = mock.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut lines = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length: ") {
                    length = value.trim().parse().unwrap()
                }
                lines.push_str(&line);
            }
            let mut data = vec![0; length];
            reader.read_exact(&mut data).await.unwrap();
            captured.push((
                lines,
                serde_json::from_slice::<Value>(&data).unwrap_or_default(),
            ));
            let payload = format!("{reply}\t \r\n");
            reader.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",payload.len(),payload).as_bytes()).await.unwrap();
        }
        captured
    });
    for (service, credentials, address) in [
        ("weixin", "mock-credentials", "xyz@im.wechat"),
        ("feishu_app", "cli_mock:mock-credentials", "oc_chat:ou_user"),
    ] {
        let mut c = Channel::new(
            "a".into(),
            "m".into(),
            service.into(),
            credentials.into(),
            address.into(),
        )
        .unwrap();
        c.http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        Arc::get_mut(&mut c.session).unwrap().endpoint = Some(endpoint.clone());
        let mut cursor = String::new();
        let items = c.fetch(&mut cursor, 40).await.unwrap();
        let msg = c.parse_message(&items[0], 40).unwrap();
        assert_eq!(msg.body, "ping");
        if service == "weixin" {
            assert_eq!(cursor, "position");
        }
        *c.session.context.lock().unwrap() = msg.context;
        c.send_text("reply".into(), "fixture", None).await.unwrap();
        if service == "feishu_app" {
            c.send_text("thread".into(), "stable", Some("om_test"))
                .await
                .unwrap();
            assert_eq!(
                c.file_task(&json!({"parent_id":"om_file"}), "/file 核对")
                    .await
                    .unwrap(),
                "/task 核对\n[1,2]\t \r\n"
            );
            assert!(
                c.file_task(&json!({"parent_id":"../invalid"}), "/file 核对")
                    .await
                    .is_err()
            );
        }
    }
    let data = job.await.unwrap();
    assert!(data[0].0.starts_with("POST /getupdates "));
    assert!(
        data[0]
            .0
            .to_lowercase()
            .contains("authorizationtype: ilink_bot_token")
    );
    assert_eq!(data[1].1["msg"]["context_token"], "reply-ticket");
    assert_eq!(data[1].1["msg"]["to_user_id"], "xyz@im.wechat");
    assert_eq!(data[2].1["app_id"], "cli_mock");
    assert!(data[3].0.contains("container_id=oc_chat"));
    assert!(data[4].0.contains("Bearer tenant-fixture"));
    assert_eq!(data[4].1["receive_id"], "oc_chat");
    assert!(data[5].0.starts_with("POST /im/v1/messages/om_test/reply "));
    assert_eq!(data[5].1["reply_in_thread"], true);
    assert_eq!(data[5].1["uuid"], "stable");
    assert!(
        data[7]
            .0
            .starts_with("GET /im/v1/messages/om_file/resources/file_mock?type=file ")
    );
}

#[test]
fn binding_and_rich_messages_keep_authority_separate() {
    assert!(Channel::binding_status(json!({"status":"confirmed","ilink_user_id":"u@im.wechat","bot_token":"secret-test-123","baseurl":"https://other.example"})).is_err());
    assert_eq!(
        Channel::binding_status(json!({"status":"confirmed_but_need_verifycode"})).unwrap()["pin"],
        true
    );
    let post =
        Channel::post_text(&json!({"zh_cn":{"content":[[{"tag":"text","text":"/approve id 1"}]]}}))
            .unwrap();
    assert_eq!(post, "[飞书] /approve id 1");
}
