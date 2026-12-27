//! Decode the chat command grammar and present a board row without granting access.
use super::*;

const HELP: &str = "Xihe · 飞书可回复自己的 UTF-8 文本附件并发送 /file 任务描述（需作业授权，限 64 KiB） · /task 任务描述（换行附资料） · /jobs · /status ID · /result ID 页码 · /approve、/deny、/accept、/reject、/resume、/cancel ID 版本号";
pub(in crate::workspace) fn command(text: &str) -> bool {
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
pub(super) fn parse(text: &str, event: &str) -> Result<desk::Request> {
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

pub(in crate::workspace) struct Notice {
    pub id: String,
    pub revision: u64,
    pub state: String,
    pub body: String,
    pub(super) question: String,
}
impl TryFrom<Value> for Notice {
    type Error = String;
    fn try_from(row: Value) -> Result<Self> {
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
}
impl Notice {
    pub(in crate::workspace) fn key(&self, token: Uuid) -> String {
        format!("{token}:{}:{}", self.id, self.revision)
    }
}
