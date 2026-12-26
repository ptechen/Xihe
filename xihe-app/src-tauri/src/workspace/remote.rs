//! Remote commands are handled outside the model. Every grant has a private task and learning scope.
use super::*;
use rusqlite::{OptionalExtension, params};
use xihe_ecs_agent::agent_host::desk::{self, RemoteTasks};

const HELP: &str = "Xihe · /task 任务描述（换行附资料） · /status ID · /approve、/deny、/accept、/reject、/resume、/cancel ID 版本号";
pub(super) fn command(text: &str) -> bool {
    matches!(
        text.split_whitespace().next(),
        Some(
            "/task"
                | "/status"
                | "/approve"
                | "/deny"
                | "/accept"
                | "/reject"
                | "/resume"
                | "/cancel"
                | "/help"
        )
    )
}
fn parse(text: &str, event: &str) -> Result<desk::Request> {
    let mut request = desk::Request {
        event: event.into(),
        ..Default::default()
    };
    let mut parts = text.split_whitespace();
    let cmd = parts.next().unwrap_or_default();
    if !command(text) || cmd == "/help" {
        return Err(HELP.into());
    }
    if cmd == "/task" {
        let goal = text.trim_start()[cmd.len()..].trim();
        let (question, source) = goal.split_once('\n').unwrap_or((goal, ""));
        if question.is_empty() || question.len() > 8192 || source.len() > 65536 {
            return Err(HELP.into());
        }
        request.action = "submit".into();
        request.question = question.into();
        request.source = source.into();
    } else {
        request.action = cmd[1..].into();
        request.key = parts.next().ok_or(HELP)?.to_string();
        if request.action != "status" {
            request.revision = Some(parts.next().and_then(|v| v.parse().ok()).ok_or(HELP)?)
        }
        if parts.next().is_some()
            || request.key.len() != 32
            || !request.key.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(HELP.into());
        }
    }
    Ok(request)
}

pub(super) struct Notice {
    pub id: String,
    pub revision: u64,
    pub state: String,
    pub body: String,
    question: String,
}
impl Notice {
    fn new(row: Value) -> Result<Self> {
        let value: BoardRow = serde_json::from_value(row).map_err(|_| "任务状态无效")?;
        let BoardRow {
            id,
            revision,
            state,
            detail,
            question,
            ..
        } = value;
        let result = detail["artifact"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .or_else(|| detail["answer"].as_str())
            .unwrap_or("");
        let choices =
            |yes: &str, no: &str| format!("/{yes} {id} {revision}\n/{no} {id} {revision}");
        let body = match state.as_str() {
            "approval" => format!(
                "待审批 · {} · 超时后请先恢复\n{}\n参数 {}",
                detail["tool"],
                choices("approve", "deny"),
                detail["arguments"]
            ),
            "review" if detail["clean"] == true => {
                format!(
                    "请验收 · 超时后请先恢复\n{}\n{result}",
                    choices("accept", "reject")
                )
            }
            "review" => format!("未通过检查 · /reject {id} {revision}\n{result}"),
            "suspended" => format!("已挂起\n{}", choices("resume", "cancel")),
            "running" => format!("执行中 · /status {id}\n/cancel {id} {revision}"),
            "accepted" => format!("已验收 · {id}\n{result}"),
            _ => format!("Xihe · {id} · {state}"),
        };
        Ok(Self {
            id,
            revision,
            state,
            body,
            question,
        })
    }
    pub(super) fn key(&self, token: Uuid) -> String {
        format!("{token}:{}:{}", self.id, self.revision)
    }
}

impl Workspace {
    pub(super) fn allow_route(&self, target: RemoteGrant, enabled: bool, hook: bool) -> Result<()> {
        if !enabled {
            if let Some(peer) = target.route.strip_prefix("device:") {
                let mut hub = self.devices.lock().map_err(|_| "设备互联已停止")?;
                hub.stop_notices(peer)?;
                return self.revoke_route(&target.route);
            }
            let _state = self.lock()?;
            return self.revoke_route(&target.route);
        }
        if !cfg!(desktop) {
            return Err("请在电脑上开启远程任务".into());
        }
        let peer = target.route.strip_prefix("device:");
        let hub = if peer.is_some() {
            Some(self.devices.lock().map_err(|_| "设备互联已停止")?)
        } else {
            None
        };
        if let (Some(peer), Some(h)) = (peer, &hub)
            && !h.accepts(peer)?
        {
            return Err("请先允许该设备发送任务".into());
        }
        let s = self.lock()?;
        let a = s.bound(&target.agent, &target.model)?;
        let model = s.model(&target.model)?;
        if a.scene != Scene::Standard
            || model.base.contains(":18789")
            || model.name.starts_with("openclaw")
        {
            return Err("请使用标准协作场景和直接模型连接".into());
        }
        if !hook
            && peer.is_none()
            && !s.channels.get(&target.route).is_some_and(|c| {
                c.info.model == a.model
                    && c.info.agent == a.id
                    && matches!(
                        c.info.service.as_str(),
                        "weixin" | "feishu_app" | "telegram"
                    )
            })
        {
            return Err("渠道未连接".into());
        }
        self.query(|db| {
            db.execute(
                "INSERT INTO grants VALUES(?,?,?,?)",
                params![target.route, Uuid::new_v4().to_string(), a.id, a.model],
            )
        })?;
        self.changed();
        Ok(())
    }
    pub(super) fn revoke_route(&self, route: &str) -> Result<()> {
        self.query(|db| {
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "DELETE FROM outbox WHERE route=?1 AND status!='sent' AND (task IN(SELECT
                task FROM origins WHERE route=?1) OR task='')",
                [route],
            )?;
            tx.execute("DELETE FROM grants WHERE route=?", [route])?;
            tx.execute("DELETE FROM origins WHERE route=?", [route])?;
            tx.execute("DELETE FROM followups WHERE route=?", [route])?;
            tx.commit()
        })?;
        self.changed();
        Ok(())
    }
    fn remote_board(&self, s: &mut State, route: &str) -> Result<(desk::Desk, Uuid)> {
        let found: Option<(String, String, String)> = self.query(|db| {
            db.query_row(
                "SELECT token,agent,model FROM grants WHERE route=?",
                [route],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
        })?;
        let (token, agent, model) = found.ok_or("请先在电脑端授权远程任务")?;
        if !route.starts_with("hook:")
            && !route.starts_with("device:")
            && !s
                .channels
                .get(route)
                .is_some_and(|c| c.info.agent == agent && c.info.model == model)
        {
            return Err("渠道未连接".into());
        }
        if s.bound(&agent, &model)?.scene != Scene::Standard {
            return Err("远程任务已暂停".into());
        }
        Ok((
            s.task_board(&self.board_root()?, &model)?.clone(),
            Uuid::parse_str(&token).map_err(|_| "授权已失效")?,
        ))
    }
    pub(super) fn remote_command(&self, route: &str, event: &str, text: &str) -> Result<String> {
        let req = parse(text, event)?;
        let mut s = self.lock()?;
        let is_chat = s.channels.contains_key(route);
        let submitting = req.action == "submit";
        if is_chat {
            let authorized: bool = self.query(|db| {
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM context c JOIN grants g USING(route) WHERE
                route=?1 AND c.event=?2 AND c.authority=g.token AND (?3 OR EXISTS(SELECT 1
                FROM origins o WHERE o.task=?4 AND o.route=?1 AND o.topic=c.topic)))",
                    params![route, event, submitting, req.key],
                    |r| r.get(0),
                )
            })?;
            if !authorized {
                return Err("请先在电脑授权，并在原会话或话题操作".into());
            }
        }
        let (board, token) = self.remote_board(&mut s, route).map_err(|_| {
            if is_chat && submitting {
                "等待模型连接"
            } else {
                "远程任务未授权或模型暂不可用，请在电脑端检查"
            }
        })?;
        let row = board.remote(token, req).map_err(|e| {
            if is_chat && submitting && e.to_string() == "task limit reached" {
                "等待模型连接"
            } else {
                "任务不可用、审批已过期或版本已更新，请用 /status 查询或在电脑核对"
            }
        })?;
        let notice = Notice::new(row)?;
        if submitting && is_chat {
            self.query(|db| {
                db.execute(
                    "INSERT OR IGNORE INTO origins SELECT ?,route,event,topic FROM context WHERE
                route=? AND event=?",
                    params![notice.id, route, event],
                )
            })?;
        }
        Ok(notice.body)
    }
    pub(super) fn notices(
        &self,
        route: &str,
        mut enqueue: impl FnMut(&Notice, Uuid) -> Result<()>,
    ) -> Result<()> {
        let mut s = self.lock()?;
        let Ok((board, token)) = self.remote_board(&mut s, route) else {
            return Ok(());
        };
        for row in board.notices(token).map_err(|e| e.to_string())? {
            let n = Notice::new(row)?;
            enqueue(&n, token)?;
            board
                .queued(token, &n.id, n.revision)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(super) fn channel_notices(&self, c: &Channel) -> Result<()> {
        self.notices(&c.id, |n, token| {
            self.query(|db| {
                let tx = db.unchecked_transaction()?;
                let id = n.key(token);
                if n.state == "accepted" {
                    tx.execute(
                        "INSERT OR REPLACE INTO followups
                        SELECT route,topic,?,? FROM origins WHERE task=? AND route=?",
                        params![
                            n.question,
                            n.body.chars().take(1900).collect::<String>(),
                            n.id,
                            c.id
                        ],
                    )?;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO outbox(id,route,task,service,body,status,created)
                VALUES(?,?,?,?,?,'queued',?)",
                    params![id, c.id, n.id, c.info.service, n.body, jobs::now()],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO replies(id,reply) SELECT ?,event FROM origins WHERE
                task=? AND route=? AND topic!=''",
                    params![id, n.id, c.id],
                )?;
                tx.commit()
            })?;
            self.changed();
            Ok(())
        })
    }
}
