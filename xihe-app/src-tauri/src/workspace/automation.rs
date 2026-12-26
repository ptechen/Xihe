//! Session-only event endpoint. No web-facing listener or remote approvals.
use super::*;
use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode},
    routing::post,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    event: String,
    text: String,
}

impl Workspace {
    pub(super) async fn hook(
        self: &Arc<Self>,
        agent: String,
        model: String,
        enabled: bool,
    ) -> Result<Value> {
        if !enabled {
            let mut slot = self.hook.lock().map_err(|_| "事件触发已停止")?;
            self.query(|db| db.execute("DELETE FROM grants WHERE route LIKE 'hook:%'", []))?;
            if let Some(task) = slot.take() {
                task.abort()
            }
            self.changed();
            return Ok(Value::Null);
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let url = format!(
            "http://{}/tasks",
            listener.local_addr().map_err(|e| e.to_string())?
        );
        let route = format!("hook:{}", Uuid::new_v4());
        let mut slot = self.hook.lock().map_err(|_| "事件触发已停止")?;
        if slot.is_some() {
            return Err("已有事件入口，请先关闭".into());
        }
        self.allow_route(
            RemoteGrant {
                profile: String::new(),
                agent,
                model,
                route: route.clone(),
            },
            true,
            true,
        )?;
        let token = format!("Bearer {}", Uuid::new_v4());
        let info = json!(format!(
            "POST {url}\nAuthorization: {token}\nContent-Type: application/json\n\n{{\"event\":\"job-001\",\"text\":\"/task ...\"}}"
        ));
        let weak = Arc::downgrade(self);
        let app = Router::new()
            .route(
                "/tasks",
                post(move |headers: HeaderMap, Json(body): Json<Event>| {
                    let route = route.clone();
                    let host = weak.upgrade();
                    let authorized = headers
                        .get("authorization")
                        .is_some_and(|v| v.as_bytes() == token.as_bytes());
                    async move {
                        if !authorized {
                            return Err(StatusCode::UNAUTHORIZED);
                        }
                        if body.event.is_empty()
                            || body.event.len() > 128
                            || !matches!(
                                body.text.split_whitespace().next(),
                                Some("/task" | "/status" | "/trigger")
                            )
                        {
                            return Err(StatusCode::BAD_REQUEST);
                        }
                        let host = host.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                        tokio::task::spawn_blocking(move || {
                            if let Some(name) = body.text.strip_prefix("/trigger ") {
                                host.trigger(&route, &body.event, name.trim())
                            } else {
                                host.remote_command(&route, &body.event, &body.text)
                            }
                        })
                        .await
                        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                        .map(Json)
                        .map_err(|_| StatusCode::CONFLICT)
                    }
                }),
            )
            .layer(DefaultBodyLimit::max(80 * 1024));
        *slot = Some(tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        }));
        Ok(info)
    }

    pub(super) fn diagnose(&self) -> Result<Value> {
        let s = self.lock()?;
        let check = self.query(|db| {
            db.query_row(
                "SELECT (SELECT quick_check FROM pragma_quick_check LIMIT 1),(SELECT
                count(*) FROM inbound WHERE state IN ('new','interrupted')),(SELECT
                count(*) FROM outbox WHERE status IN ('failed','unknown'))",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, usize>(1)?,
                        r.get::<_, usize>(2)?,
                    ))
                },
            )
        })?;
        let library = &s.saved.data;
        let paused = library
            .desks
            .iter()
            .flat_map(|d| &d.schedules)
            .filter(|t| !t.enabled && t.status != "已完成")
            .count();
        Ok(json!(format!(
            "SQLite {} · 可写 {} · 后台 {}\n模型 {} · 已连接渠道 {} · 暂停计划 {}\n待处理收件 {} · 未确认送达 {} · 运行中 {}\nNode {} · OpenClaw CLI {} · 缺少依赖的扩展 {}",
            check.0,
            tempfile::tempfile_in(&self.root).is_ok(),
            library.background,
            library.models.len(),
            s.channels.len(),
            paused,
            check.1,
            check.2,
            s.running.len(),
            crate::extensions::binary("node").is_some(),
            crate::extensions::binary("openclaw").is_some(),
            library
                .addons
                .iter()
                .filter(|a| !a.missing.is_empty())
                .count()
        )))
    }
}
