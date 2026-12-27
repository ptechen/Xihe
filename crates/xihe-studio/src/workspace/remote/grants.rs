//! Bind authorization to the current route, agent, model and task board.
use super::*;
use crate::workspace::board::BoardPermissions;
impl Workspace {
    pub(in crate::workspace) fn allow_route(
        &self,
        target: RemoteGrant,
        enabled: bool,
        hook: bool,
    ) -> Result<()> {
        if !enabled {
            if let Some(peer) = target.route.strip_prefix("device:") {
                let hub = self.devices.lock().map_err(|_| "设备互联已停止")?;
                hub.stop_notices(peer)?;
                return self.revoke_route(&target.route);
            }
            let _state = self.lock()?;
            return self.revoke_route(&target.route);
        }
        if !cfg!(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        )) {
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
        self.mail()?
            .authorize_route(&target.route, &token, &a.id, &a.model, kind, &profile)?;
        self.changed();
        Ok(())
    }
    pub(in crate::workspace) fn revoke_route(&self, route: &str) -> Result<()> {
        self.mail()?.revoke_route(route)?;
        self.changed();
        Ok(())
    }
    pub(super) fn remote_board(&self, s: &mut State, route: &str) -> Result<(desk::Desk, Uuid)> {
        let found: Option<(String, String, String)> = self
            .mail()?
            .channel_binding(xihe_sqlite::params![route])
            .optional()?;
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
}
