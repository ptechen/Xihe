//! Observe outside the workspace lock. Revalidate the persisted version before committing.
use super::*;
use futures::{StreamExt, stream};
use std::time::Duration;
impl Workspace {
    pub(super) fn start_watches(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(10));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let Some(ws) = weak.upgrade() else { break };
                if let Err(e) = ws.observe_due().await {
                    eprintln!("监控检查失败 {e}")
                }
            }
        });
    }

    pub(super) async fn observe_due(&self) -> Result<()> {
        let pending = {
            let s = self.lock()?;
            let now = jobs::now();
            s.saved
                .data
                .desks
                .iter()
                .flat_map(|d| &d.schedules)
                .filter(|t| t.enabled && t.next <= now && !s.running.contains_key(&t.last_room))
                .filter_map(|t| {
                    t.watch
                        .as_ref()
                        .filter(|w| !w.ready && !w.event())
                        .map(|w| (t.id.clone(), t.next, w.clone()))
                })
                .take(16)
                .collect::<Vec<_>>()
        };
        if pending.is_empty() {
            return Ok(());
        }
        let mut checks = stream::iter(pending)
            .map(|(id, next, w)| async move {
                let result = w.observe().await;
                (id, next, w, result)
            })
            .buffer_unordered(4);
        while let Some((id, next, w, result)) = checks.next().await {
            let mut s = self.lock()?;
            let mut data = s.saved.data.configuration();
            if let Some(t) = data
                .desks
                .iter_mut()
                .flat_map(|d| &mut d.schedules)
                .find(|t| t.enabled && t.id == id && t.next == next && t.watch.as_ref() == Some(&w))
            {
                t.observed(result, jobs::now());
                self.commit_configuration(&mut s, data)?
            }
        }
        Ok(())
    }

    pub(super) fn trigger(&self, route: &str, event: &str, name: &str) -> Result<String> {
        if !route.starts_with("hook:") || event.is_empty() || event.len() > 128 {
            return Err("事件无效".into());
        }
        let mut s = self.lock()?;
        let (agent, model): (String, String) =
            self.mail()?.granted_pair(xihe_sqlite::params![route])?;
        let mut data = s.saved.data.configuration();
        let source = format!("event:{name}");
        let task = data
            .desk_mut(&agent, &model)
            .schedules
            .iter_mut()
            .find(|t| t.enabled && t.watch.as_ref().is_some_and(|w| w.source == source))
            .ok_or("事件未订阅")?;
        if !task.notify(event)? {
            return Ok("重复事件已忽略".into());
        }
        self.commit_configuration(&mut s, data)?;
        Ok("事件已接收".into())
    }
}
