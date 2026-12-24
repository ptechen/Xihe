//! 消息渠道只映射至主账户。跨渠道查询不返回任务正文。
use super::*;

fn authorized(key: &str, actual: Option<&str>) -> bool {
    env::var(key)
        .ok()
        .zip(actual)
        .is_some_and(|(secret, value)| matches_secret(&secret, value))
}

fn dispatch(
    desk: &Desk,
    channel: Channel,
    event: &str,
    text: &str,
) -> std::result::Result<String, StatusCode> {
    let text = text.trim();
    let mut req = Request {
        event: event.into(),
        ..Default::default()
    };
    match text.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => return Err(BAD),
        _ if !text.starts_with('/') => {
            req.action = "submit".into();
            req.question = text.into();
        }
        ["/status", id] => {
            req.action = "status".into();
            req.key = (*id).into();
        }
        [
            op @ ("/approve" | "/deny" | "/accept" | "/reject" | "/cancel" | "/resume"),
            id,
            version,
        ] => {
            req.action = op[1..].into();
            req.key = (*id).into();
            req.revision = Some(version.parse().map_err(|_| BAD)?);
        }
        _ => return Err(BAD),
    }
    let row = desk.handle(channel, req).map_err(|_| BAD)?;
    let id = row["id"].as_str().ok_or(BAD)?;
    let state = row["state"].as_str().ok_or(BAD)?;
    let rev = &row["revision"];
    let mut summary = format!("{id} {state} v{rev}");
    let name = match channel {
        Channel::Telegram => "telegram",
        Channel::Feishu => "feishu",
        Channel::Web => "web",
    };
    if row["channel"] == name {
        let detail = row["detail"].to_string();
        summary.push('\n');
        summary.push_str(if detail.chars().count() <= 1700 {
            &detail
        } else {
            "内容过长，请到工作台核对全文。"
        });
    }
    if matches!(state, "running" | "approval" | "review") {
        summary.push_str(&format!("\n/status {id}"));
    }
    let actions: &[&str] = match state {
        "approval" => &["approve", "deny"],
        "review" if row["detail"]["clean"] == true => &["accept", "reject"],
        "review" => &["reject"],
        "suspended" => &["resume"],
        _ => &[],
    };
    for op in actions {
        summary.push_str(&format!("\n/{op} {id} {rev}"));
    }
    Ok(summary)
}

pub(super) async fn telegram(
    State(owners): State<Arc<Owners>>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> HttpResult {
    let msg = &data["message"];
    let id = msg["from"]["id"].as_i64().ok_or(DENIED)?.to_string();
    if !authorized(
        "XIHE_TG_SECRET",
        headers
            .get("x-telegram-bot-api-secret-token")
            .and_then(|s| s.to_str().ok()),
    ) || !authorized("XIHE_TG_USER", Some(&id))
        || msg["chat"]["type"] != "private"
        || msg["chat"]["id"] != msg["from"]["id"]
    {
        return Err(DENIED);
    }
    let event = data["update_id"].as_u64().ok_or(BAD)?.to_string();
    let summary = dispatch(
        &owners.0[0].1,
        Channel::Telegram,
        &event,
        msg["text"].as_str().ok_or(BAD)?,
    )?;
    Ok(Json(
        json!({"method":"sendMessage","chat_id":id,"text":summary}),
    ))
}

pub(super) async fn feishu(
    State(owners): State<Arc<Owners>>,
    Json(data): Json<Value>,
) -> HttpResult {
    if data["type"] == "url_verification" {
        if !authorized("XIHE_FEISHU_TOKEN", data["token"].as_str()) {
            return Err(DENIED);
        }
        return Ok(Json(
            json!({"challenge":data["challenge"].as_str().ok_or(BAD)?}),
        ));
    }
    let h = &data["header"];
    let sender = &data["event"]["sender"];
    let msg = &data["event"]["message"];
    if !authorized("XIHE_FEISHU_TOKEN", h["token"].as_str())
        || h["event_type"] != "im.message.receive_v1"
        || msg["chat_type"] != "p2p"
        || msg["message_type"] != "text"
        || sender["sender_type"] != "user"
        || !authorized("XIHE_FEISHU_USER", sender["sender_id"]["open_id"].as_str())
    {
        return Err(DENIED);
    }
    let event = h["event_id"].as_str().ok_or(BAD)?;
    let content: Value =
        serde_json::from_str(msg["content"].as_str().ok_or(BAD)?).map_err(|_| BAD)?;
    let summary = dispatch(
        &owners.0[0].1,
        Channel::Feishu,
        event,
        content["text"].as_str().ok_or(BAD)?,
    )?;
    if let Ok(token) = env::var("XIHE_FEISHU_TENANT_TOKEN")
        && !token.is_empty()
    {
        let id = msg["message_id"].as_str().ok_or(BAD)?;
        if !id.strip_prefix("om_").is_some_and(|s| {
            (1..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }) {
            return Err(BAD);
        }
        reply(&token, id, event, &summary)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
    }
    Ok(Json(json!({"code":0})))
}

async fn reply(token: &str, id: &str, event: &str, text: &str) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()?;
    let uuid = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("xihe:feishu:{event}").as_bytes(),
    );
    let mut response=client.post(format!("https://open.feishu.cn/open-apis/im/v1/messages/{id}/reply")).bearer_auth(token)
        .json(&json!({"msg_type":"text","content":json!({"text":text}).to_string(),"uuid":uuid.to_string()})).send().await?;
    let mut data = vec![];
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > 65536 - data.len() {
            return Err("oversize response".into());
        }
        data.extend_from_slice(&chunk);
    }
    if response.status() != 200 || serde_json::from_slice::<Value>(&data)?["code"] != 0 {
        return Err("reply unavailable".into());
    }
    Ok(())
}
