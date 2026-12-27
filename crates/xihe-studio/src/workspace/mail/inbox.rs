//! Recover committed replies before claiming the next event on this route.
use super::*;

impl Workspace {
    pub(in crate::workspace) fn since(&self, c: &Channel) -> Result<u64> {
        Ok(self.mail()?.channel_cursor(&c.id, jobs::now())?)
    }
    #[cfg(test)]
    pub(in crate::workspace) fn receive(
        &self,
        c: &Channel,
        event: &str,
        text: &str,
        topic: &str,
    ) -> Result<()> {
        self.receive_bound(c, event, text, topic, None)
    }
    pub(in crate::workspace) fn receive_bound(
        &self,
        c: &Channel,
        event: &str,
        text: &str,
        topic: &str,
        grant: Option<&str>,
    ) -> Result<()> {
        let db = self.mail()?;
        if c.is_disconnected() {
            return Err("连接已断开".into());
        }
        let added = db.accept_event(&c.id, event, text, topic, grant, "/file")?;
        if added {
            self.changed()
        }
        Ok(())
    }
    fn recover_replies(&self, c: &Channel) -> Result<()> {
        // The first saved answer is immutable for delivery. Never include a desktop follow-up.
        let pending: Vec<(Option<String>, String)> = self
            .mail()?
            .interrupted_events(xihe_sqlite::params![&c.id])?
            .collect::<xihe_sqlite::Result<_>>()?;
        for (event, room) in pending {
            let answer = self
                .first_turn(&room)?
                .filter(|turn| turn.error.is_empty())
                .map(|turn| turn.answer.clone())
                .unwrap_or_else(|| "上次运行中断，未自动重试。请核对后重新提交。".into());
            self.queue_answer(c, &room, event.as_deref(), &answer)?;
        }
        Ok(())
    }
    pub(super) fn process_inbox(self: &Arc<Self>, c: &Channel) -> Result<()> {
        // A transient dispatch failure leaves the event in 'started'. Retry
        // the durable handoff before looking for the next event on this route.
        self.forward_deliveries(&c.id)?;
        self.recover_replies(c)?;
        let next: Option<(String, String)> = self
            .mail()?
            .unread_events(xihe_sqlite::params![&c.id])
            .optional()?;
        let Some((event, text)) = next else {
            return Ok(());
        };
        if remote::command(&text) {
            match self.remote_command(&c.id, &event, &text) {
                Ok(reply) => return self.queue_answer(c, "", Some(&event), &reply),
                Err(e) if e == "等待模型连接" => return Err(e),
                Err(e) => return self.queue_answer(c, "", Some(&event), &e),
            }
        }
        let claimed = self.mail()?.claim_event(params![c.id, event])?;
        if claimed == 0 {
            return Ok(());
        }
        if self
            .start(
                c.info.agent.clone(),
                String::new(),
                Plan {
                    text,
                    deliver: true,
                    ..Default::default()
                },
                Origin::Incoming(c.info.model.clone(), c.id.clone(), event.clone()),
            )
            .is_err()
        {
            self.mail()?.release_event(params![c.id, event])?;
            return Err("入站任务等待模型连接".into());
        }
        Ok(())
    }
}
