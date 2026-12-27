//! Route selection, grants and durable event acceptance stay with the workspace.
use super::*;
use xihe_channels::{ChannelReceiver, InboxHost};

impl InboxHost for Workspace {
    fn cursor(&self, channel: &Channel) -> Result<u64> {
        self.since(channel)
    }
    fn status(&self, channel: &Channel, message: &str) {
        self.channel_status(channel, message);
    }
    fn enqueue(
        &self,
        channel: &Channel,
        event: &str,
        text: &str,
        topic: &str,
        grant: Option<&str>,
    ) -> Result<()> {
        self.receive_bound(channel, event, text, topic, grant)
    }
    fn file_grant(&self, channel: &Channel, event: &str) -> Result<Option<String>> {
        use xihe_sqlite::OptionalExtension;
        Ok(self
            .mail()?
            .fresh_token(xihe_sqlite::params![channel.id, event])
            .optional()?)
    }
    fn advance_cursor(&self, channel: &Channel, after: u64) -> Result<()> {
        self.mail()?
            .advance_cursor(xihe_sqlite::params![after, channel.id])?;
        Ok(())
    }
}

impl State {
    pub(super) fn destination(&self, a: &Agent, origin: &Origin) -> Result<Channel> {
        let target = match origin {
            Origin::Incoming(_, id, _) => Some(id.as_str()),
            Origin::Scheduled(model, id) => Some(
                self.saved
                    .data
                    .desk(&a.id, model)
                    .and_then(|d| d.schedules.iter().find(|t| t.id == *id))
                    .ok_or("计划已变更")?
                    .destination
                    .as_str(),
            ),
            _ => None,
        };
        self.channels
            .values()
            .find(|c| {
                c.info.agent == a.id
                    && c.info.model == a.model
                    && target.map_or(c.info.primary, |id| c.id == id)
                    && !c.is_disconnected()
            })
            .cloned()
            .ok_or_else(|| "请核对原渠道和接收方再恢复计划".into())
    }
}

impl Workspace {
    pub(super) fn primary(&self, id: &str) -> Result<()> {
        let mut s = self.lock()?;
        let key = s.channels.get(id).ok_or("连接已失效")?.key();
        self.mail()?
            .prefer_vault(xihe_sqlite::params![id, key.0, key.1])?;
        for c in s.channels.values_mut().filter(|c| c.key() == key) {
            c.info.primary = c.id == id
        }
        self.changed();
        Ok(())
    }
    pub(super) fn disconnect(&self, id: &str) -> Result<()> {
        let mut s = self.lock()?;
        self.disconnect_locked(&mut s, id)
    }
    pub(super) fn disconnect_locked(&self, s: &mut State, id: &str) -> Result<()> {
        self.forget(id)?;
        if let Some(c) = s.channels.remove(id) {
            c.disconnect();
        }
        self.clear_channel(id)
    }
    pub(super) fn channel(
        self: &Arc<Self>,
        agent: String,
        model: String,
        service: String,
        secret: String,
        chat: String,
    ) -> Result<()> {
        if service == "off" {
            let ids = self
                .lock()?
                .channels
                .values()
                .filter(|c| c.info.agent == agent && c.info.model == model)
                .map(|c| c.id.clone())
                .collect::<Vec<_>>();
            for id in ids {
                self.disconnect(&id)?
            }
            return Ok(());
        }
        self.lock()?.bound(&agent, &model)?;
        self.attach_channel(Channel::new(agent, model, service, secret, chat)?)
    }
    pub(super) fn attach_channel(self: &Arc<Self>, mut c: Channel) -> Result<()> {
        let mut s = self.lock()?;
        s.pinned(&c.info.agent, &c.info.model)?;
        let key = c.key();
        if s.channels
            .values()
            .any(|old| old.secret() == c.secret() && old.key() != key)
        {
            return Err("该机器人已绑定其他智能体".into());
        }
        if let Some(id) = s
            .channels
            .values()
            .find(|old| old.key() == key && old.info.service == c.info.service)
            .map(|old| old.id.clone())
        {
            self.disconnect_locked(&mut s, &id)?;
        }
        c.info.primary = !s
            .channels
            .values()
            .any(|old| old.key() == key && old.info.primary);
        s.channels.insert(c.id.clone(), c.clone());
        self.changed();
        if c.can_receive() {
            tokio::spawn(c.listen(Arc::downgrade(self)));
        }
        Ok(())
    }
    pub(super) fn channel_status(&self, c: &Channel, message: &str) {
        if let Ok(mut s) = self.lock()
            && let Some(entry) = s.channels.get_mut(&c.id)
            && entry.info.status != message
        {
            entry.info.status = message.into();
            self.changed();
        }
    }
}
