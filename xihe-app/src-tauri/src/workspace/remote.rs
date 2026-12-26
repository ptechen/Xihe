//! Remote commands are handled outside the model. Every grant has a private task and learning scope.
use super::board::BoardPermissions;
use super::*;
use rusqlite::{OptionalExtension, params};
use xihe_ecs_agent::agent_host::desk::{self, RemoteTasks, TaskOutput};

const HELP: &str = "Xihe · 飞书可回复自己的 UTF-8 文本附件并发送 /file 任务描述（需作业授权，限 64 KiB） · /task 任务描述（换行附资料） · /jobs · /status ID · /result ID 页码 · /approve、/deny、/accept、/reject、/resume、/cancel ID 版本号";
pub(super) fn command(text: &str) -> bool {
    matches!(
        text.split_whitespace().next(),
        Some(
            "/task"
                | "/file"
                | "/status"
                | "/approve"
                | "/deny"
                | "/accept"
                | "/reject"
                | "/resume"
                | "/cancel"
                | "/jobs"
                | "/result"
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
    if !command(text) || matches!(cmd, "/help" | "/file") {
        return Err(HELP.into());
    }
    if cmd == "/jobs" {
        if parts.next().is_some() {
            return Err(HELP.into());
        }
        request.action = "jobs".into();
        return Ok(request);
    }
    if cmd == "/task" {
        // The portion after the first newline can be a verbatim Feishu file.
        let goal = text.trim_start()[cmd.len()..].trim_start();
        let (question, source) = goal.split_once('\n').unwrap_or((goal, ""));
        let question = question.trim();
        if question.is_empty() || question.len() > 8192 || source.len() > 65536 {
            return Err(HELP.into());
        }
        request.action = "submit".into();
        request.question = question.into();
        request.source = source.into();
    } else {
        request.action = cmd[1..].into();
        request.key = parts.next().ok_or(HELP)?.to_string();
        if cmd == "/result" {
            request.action = "status".into();
            request.count = Some(
                parts
                    .next()
                    .unwrap_or("1")
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (1..=1000).contains(n))
                    .ok_or(HELP)?,
            );
        }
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
        let network = value.network_summary();
        let BoardRow {
            id,
            revision,
            state,
            detail,
            question,
            ..
        } = value;
        let result = detail.task_output().unwrap_or("");
        let choices =
            |yes: &str, no: &str| format!("/{yes} {id} {revision}\n/{no} {id} {revision}");
        let body = match state.as_str() {
            "approval" => {
                let header = format!("待审批 · {} · 超时后请先恢复", detail["tool"]);
                let args = format!("参数 {}", detail["arguments"]);
                let commands = choices("approve", "deny");
                match network {
                    Some(target) => format!("{header}\n{target}\n{args}\n{commands}"),
                    None => format!("{header}\n{commands}\n{args}"),
                }
            }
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
                let hub = self.devices.lock().map_err(|_| "设备互联已停止")?;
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
        let kind = if target.profile.is_empty() {
            "default"
        } else {
            target.profile.as_str()
        };
        let profile = s
            .saved
            .data
            .approved_profile(&self.market, &a.id, &a.model, kind)?;
        let token = Uuid::new_v4().to_string();
        self.query(|db| {
            let tx = db.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO grants VALUES(?,?,?,?)",
                params![target.route, token, a.id, a.model],
            )?;
            tx.execute(
                "INSERT INTO permissions VALUES(?,?,?)",
                params![token, kind, profile],
            )?;
            tx.commit()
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
            tx.execute(
                "DELETE FROM permissions WHERE token IN (SELECT token FROM grants WHERE route=?)",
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
        if s.pinned(&agent, &model)?.scene != Scene::Standard {
            return Err("远程任务已暂停".into());
        }
        Ok((
            s.task_board(&self.board_root()?, &model, &self.market)?
                .clone(),
            Uuid::parse_str(&token).map_err(|_| "授权已失效")?,
        ))
    }
    pub(super) fn remote_command(&self, route: &str, event: &str, text: &str) -> Result<String> {
        let req = parse(text, event)?;
        let mut s = self.lock()?;
        let is_chat = s.channels.contains_key(route);
        let submitting = req.action == "submit";
        let listing = req.action == "jobs";
        let page = req.count;
        if is_chat {
            let authorized: bool = self.query(|db| {
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM context c JOIN grants g USING(route) WHERE
                route=?1 AND c.event=?2 AND c.authority=g.token AND (?3 OR EXISTS(SELECT 1
                FROM origins o WHERE o.task=?4 AND o.route=?1 AND o.topic=c.topic)))",
                    params![route, event, submitting || listing, req.key],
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
        if listing {
            let tasks = if is_chat {
                let ids = self.query(|db| {
                    db.prepare(
                        "SELECT o.task FROM origins o JOIN context c USING(route,topic)
                         WHERE c.route=? AND c.event=? ORDER BY o.rowid DESC LIMIT 10",
                    )?
                    .query_map(params![route, event], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
                })?;
                board.remote_states(token, &ids)
            } else {
                board.recent_remote(token)
            }
            .map_err(|e| e.to_string())?;
            let lines = tasks
                .into_iter()
                .take(10)
                .map(|(key, state, revision)| format!("{state} v{revision} /status {key}"))
                .collect::<Vec<_>>();
            return Ok(if lines.is_empty() {
                "暂无作业".into()
            } else {
                lines.join("\n")
            });
        }
        let profile: String = self.query(|db| {
            db.query_row(
                "SELECT coalesce((SELECT profile FROM permissions WHERE token=?),'default')",
                [token.to_string()],
                |r| r.get(0),
            )
        })?;
        let row = board.remote_profile(token, req, &profile).map_err(|e| {
            if e.to_string() == "unknown profile" {
                return "工具配置已改变，请在电脑重新授权";
            }
            if is_chat && submitting && e.to_string() == "task limit reached" {
                "等待模型连接"
            } else {
                "任务不可用、审批已过期或版本已更新，请用 /status 查询或在电脑核对"
            }
        })?;
        if let Some(page) = page {
            if !matches!(row["state"].as_str(), Some("review" | "accepted")) {
                return Err("结果尚未就绪".into());
            }
            let result = row["detail"].task_output().ok_or("没有结果")?;
            let total = result.chars().count().div_ceil(1400);
            if page as usize > total {
                return Err("页码超出范围".into());
            }
            let body = result
                .chars()
                .skip((page as usize - 1) * 1400)
                .take(1400)
                .collect::<String>();
            return Ok(format!("Xihe · {page}/{total}\n{body}"));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chat_lists_its_own_older_tasks_and_pages_the_notified_answer() {
        let (dir, _) = validation::fixture(vec![]).await;
        let ws = Workspace::open(dir.path().into()).unwrap();
        let model = Uuid::new_v4().to_string();
        let c = Channel::new(
            "main".into(),
            model.clone(),
            "feishu_app".into(),
            "cli_mock:mock-credentials".into(),
            "oc_a:ou_b".into(),
        )
        .unwrap();
        {
            let mut s = ws.lock().unwrap();
            s.saved.data.models[0].id = model.clone();
            s.saved.data.agents[0].model = model.clone();
            s.channels.insert(c.id.clone(), c.clone());
        }
        ws.allow_route(
            RemoteGrant {
                route: c.id.clone(),
                agent: "main".into(),
                model: model.clone(),
                profile: String::new(),
            },
            true,
            false,
        )
        .unwrap();
        let token: String = ws
            .query(|db| {
                db.query_row("SELECT token FROM grants WHERE route=?", [&c.id], |r| {
                    r.get(0)
                })
            })
            .unwrap();
        ws.board(&model, BoardAction::List).unwrap();
        ws.lock().unwrap().boards.clear();
        let db =
            rusqlite::Connection::open(ws.board_root().unwrap().join(format!("{model}.sqlite")))
                .unwrap();
        let key = format!("{:032x}", 0);
        let detail = json!({"artifact":" \n", "answer":"答".repeat(1400) + "结尾"});
        // The same topic may also contain a stale origin from a different grant.
        for index in 0..=51 {
            let id = format!("{index:032x}");
            let topic = if index == 0 || index == 51 {
                "first"
            } else {
                "second"
            };
            let grant = if index == 51 { "stale" } else { &token };
            db.execute(
                "INSERT INTO tasks VALUES(?,1,?,'question','accepted',?,3)",
                params![id, format!("remote/{grant}"), detail.to_string()],
            )
            .unwrap();
            ws.query(|db| {
                db.execute(
                    "INSERT INTO origins VALUES(?,?,'submit',?)",
                    params![id, c.id, topic],
                )
            })
            .unwrap();
        }
        drop(db);
        ws.receive(&c, "list", "/jobs", "first").unwrap();
        assert_eq!(
            ws.remote_command(&c.id, "list", "/jobs").unwrap(),
            format!("accepted v3 /status {key}")
        );
        let status = format!("/status {key}");
        ws.receive(&c, "status", &status, "first").unwrap();
        assert!(
            ws.remote_command(&c.id, "status", &status)
                .unwrap()
                .ends_with("结尾")
        );
        let page = format!("/result {key} 2");
        ws.receive(&c, "page", &page, "first").unwrap();
        assert_eq!(
            ws.remote_command(&c.id, "page", &page).unwrap(),
            "Xihe · 2/2\n结尾"
        );
        ws.receive(&c, "foreign", &page, "second").unwrap();
        assert!(ws.remote_command(&c.id, "foreign", &page).is_err());
    }

    #[test]
    fn task_keeps_attachment_whitespace_and_final_newlines() {
        let source = "  一行 \t\r\n\r\n  二行\t  \n";
        let request = parse(&format!("/task 核对 \r\n{source}"), "event").unwrap();
        assert_eq!(request.question, "核对");
        assert_eq!(request.source.as_bytes(), source.as_bytes());
        let limit = "x".repeat(65536);
        assert!(parse(&format!("/task 核对\n{limit}"), "event").is_ok());
        assert!(parse(&format!("/task 核对\n{limit}\n"), "event").is_err());
    }

    #[test]
    fn remote_approval_shows_the_target_and_actions_before_the_commands() {
        let row = BoardRow {
            id: "abc".into(),
            revision: 3,
            state: "approval".into(),
            detail: json!({
                "tool":"read_page","arguments":{"value":"hello"},
                "network":{"url":"https://example.org/form","actions":[
                    {"op":"fill","selector":"#name"},
                    {"op":"click","selector":"#submit"},
                    {"op":"read","selector":"#result"}
                ]}
            }),
            ..Default::default()
        };
        let body = Notice::new(json!(row)).unwrap().body;
        let (summary, _) = body.split_once("/approve abc 3").unwrap();
        assert!(summary.contains("https://example.org/form"));
        assert!(summary.contains("1. fill \"#name\"\n2. click \"#submit\"\n3. read \"#result\""));
        assert!(summary.contains("hello"));
    }
}
