//! Named operations for dispatch.
repository! {
    DispatchStore;
    write clear_hooks(0) =>
        "DELETE FROM grants WHERE route LIKE 'hook:%'";
    one diagnose_dispatch(0) =>
        "SELECT (SELECT quick_check FROM pragma_quick_check LIMIT 1),(SELECT
         count(*) FROM inbound WHERE state IN ('new','interrupted')),(SELECT
         count(*) FROM outbox WHERE status IN ('failed','unknown'))";
    fetch fresh_token(2, String) =>
        "SELECT token FROM grants WHERE route=?1 AND NOT EXISTS(SELECT 1 FROM inbound WHERE route=?1 AND event=?2)";
    write advance_cursor(2) =>
        "UPDATE cursors SET since=max(since,?) WHERE route=?";
    write prefer_vault(3) =>
        "UPDATE vault SET preferred=(id=?1) WHERE agent=?2 AND model=?3";
    fetch granted_pair(1, (String,String)) =>
        "SELECT agent,model FROM grants WHERE route=?";
    scan device_routes(0, String) =>
        "SELECT route FROM grants WHERE route LIKE 'device:%'";
    fetch history_body(1, Vec<u8>) =>
        "SELECT data FROM history WHERE digest=?";
    list pinned_bindings(0) =>
        "SELECT route,agent,model FROM grants WHERE route LIKE 'device:%'";
    init init_dispatch("dispatch", "PRAGMA secure_delete=ON;", include_str!("../migrations/dispatch/001.sql"), include_str!("../migrations/dispatch/recover.sql"));
    list channel_grants(0) =>
        "SELECT route,agent,model,coalesce(kind,'default') FROM grants LEFT JOIN permissions USING(token)";
    list recent_deliveries(0) =>
        "SELECT id,route,task,service,status,created,attempts,coalesce(receipt,'')
         FROM outbox o LEFT JOIN replies USING(id)
         ORDER BY status IN ('failed','unknown') DESC,o.rowid DESC LIMIT 100";
    scan context_rooms(2, String) =>
        "SELECT i.room FROM inbound i JOIN context c USING(route,event) WHERE
         i.route=?1 AND i.state='done' AND i.room!='' AND c.topic=coalesce((SELECT
         topic FROM context WHERE route=?1 AND event=?2),'') ORDER BY i.rowid DESC
         LIMIT 12";
    one topic_answers(2) =>
        "SELECT question,answer FROM followups JOIN context USING(route,topic)
         WHERE route=? AND event=?";
    write start_cursor(2) =>
        "INSERT OR IGNORE INTO cursors VALUES(?,?)";
    fetch cursor(1, u64) =>
        "SELECT since FROM cursors WHERE route=?";
    fetch authorized(2, bool) =>
        "SELECT EXISTS(SELECT 1 FROM grants WHERE route=? AND token=?)";
    write receive_event(3) =>
        "INSERT OR IGNORE INTO inbound VALUES(?,?,?,'new','')";
    write save_context(3) =>
        "INSERT INTO context VALUES(?1,?2,?3,(SELECT token FROM grants WHERE
         route=?1))";
    write prepare_delivery(5) =>
        "INSERT INTO outbox(id,route,task,service,body,status,created)
         VALUES(?,?,?,?,'','preparing',?)";
    write queue_reply(3) =>
        "INSERT OR IGNORE INTO replies(id,reply) SELECT ?1,event FROM context WHERE
         route=?2 AND event=?3 AND topic!=''";
    write finish_event(3) =>
        "UPDATE inbound SET state='done',body='',room=? WHERE route=? AND event=?";
    write enqueue_delivery(6) =>
        "INSERT INTO outbox(id,route,task,service,body,status,created)
         VALUES(?,?,?,?,?,'queued',?) ON CONFLICT(id) DO UPDATE SET
         body=excluded.body,status='queued' WHERE outbox.status IN
         ('preparing','recover') AND outbox.route=excluded.route";
    fetch delivery_route(1, String) =>
        "SELECT route FROM outbox WHERE id=?";
    write retry_delivery(1) =>
        "UPDATE outbox SET status='queued' WHERE id=? AND status IN
         ('failed','unknown')";
    write remove_context(1) =>
        "DELETE FROM context WHERE route=?";
    write remove_events(1) =>
        "DELETE FROM inbound WHERE route=?";
    write delete_cursor(1) =>
        "DELETE FROM cursors WHERE route=?";
    write clear_outbox(1) =>
        "DELETE FROM outbox WHERE route=? AND status!='sent'";
    scan interrupted_events(1, (Option<String>,String)) =>
        "SELECT event,room FROM inbound WHERE route=?1 AND state='interrupted'
         UNION ALL SELECT NULL,task FROM outbox WHERE route=?1 AND status='recover'";
    fetch unread_events(1, (String,String)) =>
        "SELECT event,body FROM inbound WHERE route=?1 AND state='new' AND (body
         LIKE '/approve %' OR body LIKE '/deny %' OR body LIKE '/accept %' OR body
         LIKE '/reject %' OR NOT EXISTS (SELECT 1 FROM inbound WHERE route=?1 AND
         state='started')) ORDER BY body LIKE '/task %',rowid LIMIT 1";
    write claim_event(2) =>
        "UPDATE inbound SET state='started' WHERE route=?1 AND event=?2 AND NOT
         EXISTS(SELECT 1 FROM inbound WHERE route=?1 AND state='started')";
    write release_event(2) =>
        "UPDATE inbound SET state='new' WHERE route=? AND event=?";
    fetch waiting_deliveries(1, (String,String)) =>
        "SELECT id,body FROM outbox WHERE route=?1 AND status='queued' AND NOT
         EXISTS(SELECT 1 FROM outbox WHERE route=?1 AND status='sending') ORDER BY
         rowid LIMIT 1";
    write claim_delivery(1) =>
        "UPDATE outbox SET status='sending',attempts=attempts+1 WHERE id=?";
    fetch reply_text(1, String) =>
        "SELECT reply FROM replies WHERE id=?";
    write finish_delivery(2) =>
        "UPDATE outbox SET status=?1,
         body=CASE WHEN ?1='sent' THEN '' ELSE body END WHERE id=?2";
    write save_receipt(2) =>
        "INSERT INTO replies VALUES(?,'',?)
         ON CONFLICT(id) DO UPDATE SET receipt=excluded.receipt";
    fetch pending_events(0, u64) =>
        "SELECT count(*) FROM inbound WHERE state IN ('new','interrupted')";
    list vault_bindings(0) =>
        "SELECT id,agent,model FROM vault WHERE agent!=''";
    write cancel_preparation(1) =>
        "DELETE FROM outbox WHERE id=? AND status='preparing'";
    write attach_room(3) =>
        "UPDATE inbound SET room=? WHERE route=? AND event=? AND state='started'";
    write grant_channel(4) =>
        "INSERT INTO grants VALUES(?,?,?,?)";
    write grant_permission(3) =>
        "INSERT INTO permissions VALUES(?,?,?)";
    write revoke_deliveries(1) =>
        "DELETE FROM outbox WHERE route=?1 AND status!='sent' AND (task IN(SELECT
         task FROM origins WHERE route=?1) OR task='')";
    write revoke_permission(1) =>
        "DELETE FROM permissions WHERE token IN (SELECT token FROM grants WHERE route=?)";
    write revoke_channel(1) =>
        "DELETE FROM grants WHERE route=?";
    write revoke_origins(1) =>
        "DELETE FROM origins WHERE route=?";
    write revoke_followups(1) =>
        "DELETE FROM followups WHERE route=?";
    fetch channel_binding(1, (String,String,String)) =>
        "SELECT token,agent,model FROM grants WHERE route=?";
    fetch context_exists(4, bool) =>
        "SELECT EXISTS(SELECT 1 FROM context c JOIN grants g USING(route) WHERE
         route=?1 AND c.event=?2 AND c.authority=g.token AND (?3 OR EXISTS(SELECT 1
         FROM origins o WHERE o.task=?4 AND o.route=?1 AND o.topic=c.topic)))";
    scan original_task(2, String) =>
        "SELECT o.task FROM origins o JOIN context c USING(route,topic)
         WHERE c.route=? AND c.event=? ORDER BY o.rowid DESC LIMIT 10";
    fetch channel_profile(1, String) =>
        "SELECT coalesce((SELECT profile FROM permissions WHERE token=?),'default')";
    write record_origin(3) =>
        "INSERT OR IGNORE INTO origins SELECT ?,route,event,topic FROM context WHERE
         route=? AND event=?";
    write remember_followup(4) =>
        "INSERT OR REPLACE INTO followups
         SELECT route,topic,?,? FROM origins WHERE task=? AND route=?";
    write notify_channel(6) =>
        "INSERT OR IGNORE INTO outbox(id,route,task,service,body,status,created)
         VALUES(?,?,?,?,?,'queued',?)";
    write link_reply(3) =>
        "INSERT OR IGNORE INTO replies(id,reply) SELECT ?,event FROM origins WHERE
         task=? AND route=? AND topic!=''";
    scan vault_ids(0, String) =>
        "SELECT id FROM vault ORDER BY preferred DESC";
    fetch vault_slot(1, String) =>
        "SELECT slot FROM vault WHERE id=?";
    write forget_slot(1) =>
        "DELETE FROM vault WHERE id=?";
    write save_slot(5) =>
        "INSERT OR REPLACE INTO vault VALUES(?,?,?,?,?)";
}

impl crate::Store {
    /// Persist one delivery and its incoming-event acknowledgement atomically.
    pub fn accept_delivery(&self, d: &crate::library::Delivery<'_>) -> crate::Result<()> {
        let tx = self.immediate()?;
        if let Some(event) = d.event {
            tx.queue_reply(crate::params![d.id, d.route, event])?;
            tx.finish_event(crate::params![d.room, d.route, event])?;
        }
        tx.enqueue_delivery(crate::params![
            d.id, d.route, d.room, d.service, d.body, d.created
        ])?;
        tx.commit()
    }
}

use crate::{OptionalExtension, Result, Store, params};

impl Store {
    /// Grant a channel and the reviewed profile as one unit.
    pub fn authorize_route(
        &self,
        route: &str,
        token: &str,
        agent: &str,
        model: &str,
        kind: &str,
        profile: &str,
    ) -> Result<()> {
        let tx = self.immediate()?;
        tx.grant_channel(params![route, token, agent, model])?;
        tx.grant_permission(params![token, kind, profile])?;
        tx.commit()
    }

    /// Invalidate permissions, context and unsent grant-bound work together.
    pub fn revoke_route(&self, route: &str) -> Result<()> {
        let tx = self.immediate()?;
        tx.remove_route_grants(route)?;
        tx.commit()
    }

    fn remove_route_grants(&self, route: &str) -> Result<()> {
        self.revoke_deliveries(params![route])?;
        self.revoke_permission(params![route])?;
        self.revoke_channel(params![route])?;
        self.revoke_origins(params![route])?;
        self.revoke_followups(params![route])?;
        Ok(())
    }

    /// Save a deduplicated event with the context of the currently active grant.
    pub fn accept_event(
        &self,
        route: &str,
        event: &str,
        body: &str,
        topic: &str,
        grant: Option<&str>,
        fallback: &str,
    ) -> Result<bool> {
        let tx = self.immediate()?;
        let text = if let Some(expected) = grant
            && !tx.authorized(params![route, expected])?
        {
            fallback
        } else {
            body
        };
        let inserted = tx.receive_event(params![route, event, text])? == 1;
        if inserted {
            tx.save_context(params![route, event, topic])?;
        }
        tx.commit()?;
        Ok(inserted)
    }

    /// Revoke grants and delete all transient records for a disconnected channel.
    pub fn clear_channel(&self, route: &str) -> Result<()> {
        let tx = self.immediate()?;
        tx.remove_route_grants(route)?;
        tx.remove_context(params![route])?;
        tx.remove_events(params![route])?;
        tx.delete_cursor(params![route])?;
        tx.clear_outbox(params![route])?;
        tx.commit()
    }

    /// Claim the next message and mark it in flight before returning its body.
    pub fn take_delivery(&self, route: &str) -> Result<Option<(String, String)>> {
        let tx = self.immediate()?;
        let row: Option<(String, String)> = tx.waiting_deliveries(params![route]).optional()?;
        if let Some((id, _)) = &row
            && tx.claim_delivery(params![id])? != 1
        {
            return Err(crate::Error::Conflict);
        }
        tx.commit()?;
        Ok(row)
    }

    /// Finish the attempt and record its receipt atomically.
    pub fn complete_delivery(&self, id: &str, status: &str, receipt: &str) -> Result<()> {
        let tx = self.immediate()?;
        tx.finish_delivery(params![status, id])?;
        tx.save_receipt(params![id, receipt])?;
        tx.commit()
    }

    /// Enqueue a board notice with its optional follow-up and reply mapping.
    pub fn queue_notice(
        &self,
        id: &str,
        route: &str,
        task: &str,
        service: &str,
        body: &str,
        created: u64,
        followup: Option<(&str, &str)>,
    ) -> Result<()> {
        let tx = self.immediate()?;
        if let Some((question, answer)) = followup {
            tx.remember_followup(params![question, answer, task, route])?;
        }
        tx.notify_channel(params![id, route, task, service, body, created])?;
        tx.link_reply(params![id, task, route])?;
        tx.commit()
    }

    /// Initialize a channel cursor on first use.
    pub fn channel_cursor(&self, route: &str, now: u64) -> Result<u64> {
        self.start_cursor(params![route, now])?;
        self.cursor(params![route])
    }
}
