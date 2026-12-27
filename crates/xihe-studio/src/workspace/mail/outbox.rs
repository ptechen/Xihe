//! A claimed message is never retried automatically after an ambiguous send.
use super::*;

pub(super) trait DeliverPending {
    fn drain(self: &Arc<Self>, channel: Channel) -> Result<()>;
}

impl DeliverPending for Workspace {
    fn drain(self: &Arc<Self>, channel: Channel) -> Result<()> {
        let next: Option<(String, String)> = self.mail()?.take_delivery(&channel.id)?;
        if let Some((id, body)) = next {
            let host = Arc::clone(self);
            tokio::spawn(async move { host.deliver_claimed(channel, id, body).await });
        }
        Ok(())
    }
}

impl Workspace {
    // No database guard or workspace lock may span the network call.
    async fn deliver_claimed(&self, c: Channel, id: String, body: String) {
        let reply = self
            .mail()
            .and_then(|db| db.reply_text(xihe_sqlite::params![&id]).optional());
        let (status, receipt) = match reply {
            Ok(reply) => c.deliver(&body, &id, reply.as_deref()).await,
            Err(_) => ("failed", String::new()),
        };
        let stored = self
            .mail()
            .and_then(|db| db.complete_delivery(&id, status, &receipt));
        if let Err(e) = stored {
            eprintln!("{e}")
        }
        self.changed();
        self.channel_status(
            &c,
            if status == "sent" {
                "最近一次已送达"
            } else {
                "未确认送达，请检查渠道"
            },
        );
    }
    pub(in crate::workspace) fn prepare_delivery(&self, c: &Channel, room: &str) -> Result<()> {
        self.mail()?
            .prepare_delivery(params![room, c.id, room, c.info.service, jobs::now()])?;
        Ok(())
    }
    pub(in crate::workspace) fn queue_answer(
        &self,
        c: &Channel,
        room: &str,
        event: Option<&str>,
        text: &str,
    ) -> Result<()> {
        let db = self.mail()?;
        if c.is_disconnected() {
            return Err("原渠道已断开".into());
        }
        let id = event
            .map(|e| format!("{}:{e}", c.id))
            .unwrap_or_else(|| room.into());
        db.accept_delivery(&xihe_sqlite::library::Delivery {
            id: &id,
            route: &c.id,
            room,
            service: &c.info.service,
            event,
            body: text,
            created: jobs::now(),
        })?;
        self.changed();
        Ok(())
    }
    pub(in crate::workspace) fn forward_deliveries(&self, route: &str) -> Result<()> {
        let library = self.library()?;
        if library.transfer_route_deliveries(&*self.mail()?, route)? > 0 {
            self.changed();
        }
        Ok(())
    }
    pub(in crate::workspace) fn retry_delivery(&self, id: &str) -> Result<()> {
        let s = self.lock()?;
        let route: String = self.mail()?.delivery_route(xihe_sqlite::params![id])?;
        if !s.channels.contains_key(&route) {
            return Err("请先恢复原渠道".into());
        }
        let n = self.mail()?.retry_delivery(xihe_sqlite::params![id])?;
        if n != 1 {
            return Err("投递状态已改变".into());
        }
        self.changed();
        Ok(())
    }
}
