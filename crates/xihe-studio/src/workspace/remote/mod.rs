//! Remote commands are handled outside the model. Every grant has a private task and learning scope.

mod grants;
mod protocol;
#[cfg(test)]
mod tests;

use super::*;
pub(super) use protocol::command;
use protocol::{Notice, parse};
use xihe_ecs_agent::agent_host::desk::{self, RemoteTasks, TaskOutput};
use xihe_sqlite::{OptionalExtension, params};

impl Workspace {
    pub(super) fn remote_command(&self, route: &str, event: &str, text: &str) -> Result<String> {
        let req = parse(text, event)?;
        let mut s = self.lock()?;
        let is_chat = s.channels.contains_key(route);
        let submitting = req.action == "submit";
        let listing = req.action == "jobs";
        let page = req.count;
        if is_chat {
            let authorized: bool = self.mail()?.context_exists(params![
                route,
                event,
                submitting || listing,
                req.key
            ])?;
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
                let ids = self
                    .mail()?
                    .original_task(params![route, event])?
                    .collect::<xihe_sqlite::Result<Vec<_>>>()?;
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
        let profile: String = self
            .mail()?
            .channel_profile(xihe_sqlite::params![token.to_string()])?;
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
        let notice = Notice::try_from(row)?;
        if submitting && is_chat {
            self.mail()?
                .record_origin(params![notice.id, route, event])?;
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
            let n = Notice::try_from(row)?;
            enqueue(&n, token)?;
            board
                .queued(token, &n.id, n.revision)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(super) fn channel_notices(&self, c: &Channel) -> Result<()> {
        self.notices(&c.id, |n, token| {
            let answer =
                (n.state == "accepted").then(|| n.body.chars().take(1900).collect::<String>());
            self.mail()?.queue_notice(
                &n.key(token),
                &c.id,
                &n.id,
                &c.info.service,
                &n.body,
                jobs::now(),
                answer.as_deref().map(|v| (n.question.as_str(), v)),
            )?;
            self.changed();
            Ok(())
        })
    }
}
