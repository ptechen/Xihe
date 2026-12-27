use super::*;

impl Hub {
    pub(in crate::workspace) fn stop_notices(&self, id: &str) -> Result<()> {
        self.stop_notices_matching(|peer| peer == id)
    }
    pub(super) fn stop_notices_matching(&self, revoked: impl Fn(&str) -> bool) -> Result<()> {
        if !self.node.is_open() {
            return Ok(());
        }
        let db = self.node.db()?;
        let mut changed = false;
        for mut item in db.list()?.into_iter().filter(|v| {
            !v.incoming && v.pending && v.content.kind == Kind::Notice && revoked(&v.peer)
        }) {
            item.pending = false;
            item.phase = Phase::Interrupted;
            db.save(&item)?;
            changed = true;
        }
        if changed {
            self.node.changed()?;
        }
        Ok(())
    }
    pub(in crate::workspace) fn accepts(&self, id: &str) -> Result<bool> {
        Ok(self.active()
            && self
                .node
                .db()?
                .peers()?
                .iter()
                .any(|p| p.tasks && p.id == id))
    }
}
impl Workspace {
    pub(super) fn exchange_jobs(&self, h: &mut Hub) -> Result<()> {
        let available = h.node.db()?.peers()?;
        for mut item in
            h.node.db()?.list()?.into_iter().filter(|i| {
                i.incoming && i.content.kind == Kind::Board && i.phase == Phase::Waiting
            })
        {
            let text = &item.content.text;
            let command = if text.starts_with('/') {
                text.clone()
            } else {
                format!("/task {text}")
            };
            let result = if available.iter().any(|p| p.tasks && p.id == item.peer) {
                self.remote_command(&format!("device:{}", item.peer), &item.id, &command)
            } else {
                Err("远程任务未授权".into())
            };
            item.phase = Phase::Completed;
            item.answer = result.unwrap_or_else(|e| e);
            item.answer
                .truncate(item.answer.floor_char_boundary(ledger::MAX_TEXT));
            item.pending = true;
            h.node.db()?.save(&item)?;
            h.node.changed()?;
        }
        for peer in available.into_iter().filter(|p| p.tasks) {
            self.notices(&format!("device:{}", peer.id), |notice, token| {
                let key = notice.key(token);
                let db = h.node.db_mut()?;
                let mut body = notice.body.clone();
                if body.len() > ledger::MAX_TEXT {
                    body.truncate(body.floor_char_boundary(ledger::MAX_TEXT - 64));
                    body.push_str("\n…完整结果见电脑");
                }
                let id = Uuid::new_v4().to_string();
                let queued = db.queue_notice(
                    &key,
                    &Item {
                        id,
                        peer: peer.id.clone(),
                        incoming: false,
                        created: jobs::now(),
                        due: jobs::now(),
                        content: Content {
                            kind: Kind::Notice,
                            title: format!("{} {} {}", notice.state, notice.id, notice.revision),
                            text: body,
                            ..Default::default()
                        },
                        batch: String::new(),
                        agent: String::new(),
                        model: String::new(),
                        pending: true,
                        phase: Phase::Shared,
                        answer: String::new(),
                    },
                )?;
                if queued {
                    h.node.changed()?
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}
