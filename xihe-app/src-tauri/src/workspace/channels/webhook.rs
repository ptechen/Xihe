//! Optional outbound connectors. A webhook response never triggers an action on this device.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    WeCom,
    Slack,
    Json,
}

impl Format {
    fn parse(endpoint: &str) -> Option<Self> {
        let url = reqwest::Url::parse(endpoint).ok()?;
        let domain = url.domain()?.trim_end_matches('.');
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !domain.contains('.')
            || domain.ends_with(".localhost")
        {
            return None;
        }
        match domain {
            "hooks.slack.com" => {
                let parts: Vec<_> = url.path_segments()?.collect();
                (url.port().is_none()
                    && url.query().is_none()
                    && parts.len() == 4
                    && parts[0] == "services"
                    && parts[1..].iter().all(|s| !s.is_empty()))
                .then_some(Self::Slack)
            }
            "qyapi.weixin.qq.com" => (url.port().is_none()
                && url.path() == "/cgi-bin/webhook/send"
                && url
                    .query_pairs()
                    .any(|(name, value)| name == "key" && !value.is_empty()))
            .then_some(Self::WeCom),
            _ => Some(Self::Json),
        }
    }
    fn payload(self, text: &str) -> Value {
        match self {
            Self::Json => {
                json!({"type":"xihe.task.result","id":Uuid::new_v4().to_string(),"text":text})
            }
            Self::Slack => {
                json!({"text":"Xihe","blocks":[{"type":"section","text":{"type":"plain_text","text":text}}]})
            }
            Self::WeCom => {
                let content = if text.len() > 2048 {
                    format!(
                        "{}\n…完整结果见 Xihe",
                        &text[..text.floor_char_boundary(2000)]
                    )
                } else {
                    text.to_owned()
                };
                json!({"msgtype":"text","text":{"content":content}})
            }
        }
    }
    fn confirmed(self, body: &[u8]) -> bool {
        match self {
            Self::Json => true,
            Self::Slack => body.trim_ascii() == b"ok",
            Self::WeCom => serde_json::from_slice::<Value>(body).is_ok_and(|v| v["errcode"] == 0),
        }
    }
}

pub(super) trait OutboundHook {
    fn valid_hook(&self) -> bool;
    async fn deliver_hook(&self, http: &reqwest::Client, text: &str) -> Result<Value>;
}

impl OutboundHook for str {
    fn valid_hook(&self) -> bool {
        Format::parse(self).is_some()
    }
    async fn deliver_hook(&self, http: &reqwest::Client, text: &str) -> Result<Value> {
        let format = Format::parse(self).ok_or("请填写 HTTPS Webhook 地址")?;
        let mut response = http
            .post(self)
            .json(&format.payload(text))
            .send()
            .await
            .map_err(|_| "消息服务连接失败")?;
        if !response.status().is_success() {
            return Err("消息服务拒绝请求，请检查凭据与网络".into());
        }
        if format != Format::Json {
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| "消息读取失败")? {
                if body.len() + chunk.len() > 16384 {
                    return Err("消息响应过大".into());
                }
                body.extend_from_slice(&chunk);
            }
            if !format.confirmed(&body) {
                return Err("消息未获确认".into());
            }
        }
        Ok(Value::Null)
    }
}

#[test]
fn provider_specific_payloads_and_acknowledgements() {
    let wx = Format::parse("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=test").unwrap();
    assert_eq!(wx, Format::WeCom);
    let msg = wx.payload(&"中文".repeat(1024));
    assert!(msg["text"]["content"].as_str().unwrap().len() <= 2048);
    assert!(wx.confirmed(br#"{"errcode":0}"#));
    assert!(!wx.confirmed(br#"{"errcode":1}"#));
    let slack = Format::parse("https://hooks.slack.com/services/A/B/C").unwrap();
    assert_eq!(slack, Format::Slack);
    assert_eq!(
        slack.payload("hello")["blocks"][0]["text"]["type"],
        "plain_text"
    );
    assert!(slack.confirmed(b"ok\n"));
    assert!(!slack.confirmed(b"error"));
    assert!(!"https://hooks.slack.com/services/A".valid_hook());
    assert!(!"https://qyapi.weixin.qq.com/cgi-bin/webhook/send".valid_hook());
    assert_eq!(
        Format::parse("https://receiver.example.com/api"),
        Some(Format::Json)
    );
}
#[test]
fn hooks_are_outbound_only_and_redacted() {
    for endpoint in [
        "http://example.org/x",
        "https://user@example.org/x",
        "https://127.0.0.1/x",
        "https://example.org/x#frag",
    ] {
        assert!(!endpoint.valid_hook());
    }
    let c = Channel::new(
        "a".into(),
        "m".into(),
        "webhook".into(),
        "https://hooks.example.org/private-route?token=secret".into(),
        String::new(),
    )
    .unwrap();
    assert_eq!(c.info.status, "等待任务推送");
    assert!(!json!(c.info).to_string().contains("secret"));
}
