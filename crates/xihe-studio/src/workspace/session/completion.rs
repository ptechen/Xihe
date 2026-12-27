//! Settle the learning record, room and delivery intent under the same workspace lock.
use super::*;
use crate::runtime::Job;

pub(super) struct ActiveTurn {
    pub host: Arc<Workspace>,
    pub id: String,
    pub agent: String,
    pub origin: Origin,
    pub bootstrap: Option<documents::FirstTurn>,
    pub delivery: Option<Channel>,
    pub job: Job,
}

impl ActiveTurn {
    pub(super) async fn run(self) {
        let Self {
            host,
            id,
            agent,
            origin,
            bootstrap,
            delivery,
            mut job,
        } = self;
        let sent_at = jobs::now();
        let mut turn = job.run().await;
        turn.sent_at = Some(sent_at);
        let mut send = None;
        let mut persisted = false;
        if let Ok(mut s) = host.lock() {
            let mut delivery = delivery;
            if turn.review_last
                && let Some(c) = &delivery
            {
                // Only a PASS completes the last branch. Reserve under the same
                // lock as disconnect so a cancelled channel cannot be recreated.
                if c.is_disconnected()
                    || turn
                        .consulted
                        .last()
                        .is_none_or(|b| b.status != BranchStatus::Completed)
                {
                    delivery = None;
                } else if let Err(error) = host.prepare_delivery(c, &id) {
                    turn.error = error;
                    delivery = None;
                }
            }
            if let Origin::Scheduled(ref model, ref token) = origin
                && let Some(t) = s
                    .saved
                    .data
                    .desk_mut(&agent, model)
                    .schedules
                    .iter_mut()
                    .find(|t| t.id == *token && t.last_room == id)
            {
                t.status = if turn.error.is_empty() {
                    "已完成"
                } else {
                    "执行失败"
                }
                .into();
            }
            if let Some(c) = delivery {
                let text = if turn.error.is_empty() {
                    turn.answer.clone()
                } else {
                    "Xihe · 任务执行失败，请在任务中心查看。".into()
                };
                send = Some((c, text));
            }
            let mut previous = None;
            // A replay or a pre-dispatch disconnect must never validate a partial tool sequence.
            let disconnected = turn.trace.iter().any(|e| {
                matches!(
                    e,
                    RunEvent::Tool {
                        state: ToolState::Disconnected,
                        ..
                    }
                )
            });
            if !disconnected
                && turn.resumed_from.is_none()
                && let Some(task) = job.learning.take()
                && let Some(profile) = s.saved.learning.get_mut(&agent)
            {
                previous = Some(profile.clone());
                profile.finish(task, &mut turn);
            }
            // A pause or reset invalidates pending learning records too.
            if turn.experience.is_none() {
                turn.skill_uses.clear();
                turn.trace
                    .retain(|e| !matches!(e, RunEvent::Guidance { .. }));
            }
            let success = turn.error.is_empty();
            if bootstrap.is_some() {
                s.bootstrapping.remove(&agent);
            }
            if let Some(r) = s.saved.data.rooms.iter_mut().find(|r| r.id == id) {
                r.turns.push(turn);
            }
            let event = if let Origin::Incoming(_, _, event) = &origin {
                Some(event.as_str())
            } else {
                None
            };
            let delivery_id = send
                .as_ref()
                .map(|(c, _)| event.map_or_else(|| id.clone(), |e| format!("{}:{e}", c.id)));
            let intent = send
                .as_ref()
                .zip(delivery_id.as_deref())
                .filter(|((c, _), _)| !c.is_disconnected())
                .map(|((c, text), key)| xihe_sqlite::library::Delivery {
                    id: key,
                    route: &c.id,
                    room: &id,
                    service: &c.info.service,
                    event,
                    body: text,
                    created: jobs::now(),
                });
            if let Err(e) = host.persist(&s.saved, None, None, intent.as_ref()) {
                if let Some((_, text)) = &mut send {
                    *text = "回复未能保存，请在电脑检查磁盘。".into()
                }
                if let Some(profile) = previous {
                    s.saved.learning.insert(agent, profile);
                }
                if let Some(t) = s
                    .saved
                    .data
                    .rooms
                    .iter_mut()
                    .find(|r| r.id == id)
                    .and_then(|r| r.turns.last_mut())
                {
                    t.experience = None;
                    t.error = format!("本次回复未写入磁盘，{e}");
                }
            } else {
                persisted = true;
                if success && let Some(first) = bootstrap {
                    first.finish();
                }
            }
            s.running.remove(&id);
            host.changed();
        }
        if let Some((channel, text)) = send {
            let event = if let Origin::Incoming(_, _, event) = &origin {
                Some(event.as_str())
            } else {
                None
            };
            let queued = if persisted {
                host.forward_deliveries(&channel.id)
            } else {
                host.queue_answer(&channel, &id, event, &text)
            };
            if let Err(e) = queued {
                host.channel_status(&channel, &e);
            }
        }
    }
}
