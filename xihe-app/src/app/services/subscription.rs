//! One observer per running room. Only reads can be retried automatically.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Default)]
pub(in crate::app) struct Subscriptions {
    frames: StoredValue<BTreeMap<String, Turn>>,
    active: RwSignal<BTreeSet<String>>,
    failed: RwSignal<BTreeMap<String, String>>,
}

pub(in crate::app) trait Observe {
    fn busy(self) -> bool;
    fn watch(self, id: String);
    fn track_run(self, id: String);
    fn interrupted(self) -> Option<String>;
}

impl Observe for Ui {
    fn busy(self) -> bool {
        let id = self.session.room.get();
        self.subscriptions.active.with(|set| set.contains(&id))
            || self.state.with(|s| s.busy.contains(&id))
    }
    fn watch(self, id: String) {
        self.subscriptions.start(self, id, false)
    }
    fn track_run(self, id: String) {
        self.subscriptions.start(self, id, true)
    }
    fn interrupted(self) -> Option<String> {
        let id = self.session.room.get();
        self.subscriptions
            .failed
            .with(|failed| failed.get(&id).cloned())
    }
}

#[derive(Serialize)]
struct Stream {
    room: String,
    #[serde(with = "serde_wasm_bindgen::preserve")]
    updates: Channel,
}

impl Subscriptions {
    pub(in crate::app) fn observing(self, id: &str) -> bool {
        self.active.with_untracked(|active| active.contains(id))
    }
    pub(in crate::app) fn reconcile(self, ui: Ui, busy: &[String]) {
        if self.failed.with_untracked(BTreeMap::is_empty) {
            return;
        }
        let selected = ui.session.room.get_untracked();
        self.failed.update(|failed| {
            if failed.contains_key(&selected) && !busy.contains(&selected) {
                ui.session.live.set(None);
            }
            failed.retain(|id, _| busy.contains(id));
        });
    }

    fn publish(self, ui: Ui, id: &str, frame: Progress) {
        self.frames.update_value(|frames| {
            match frame {
                Progress::Full { turn, .. } => {
                    if frames.get(id) == Some(turn.as_ref()) {
                        return;
                    }
                    frames.insert(id.to_owned(), *turn);
                }
                Progress::Append { text, .. } => {
                    if let Some(turn) = frames.get_mut(id) {
                        turn.answer.push_str(&text)
                    }
                }
                _ => return,
            }
            if ui.session.room.with_untracked(|room| room == id) {
                ui.session.live.set(frames.get(id).cloned());
            }
        })
    }
    async fn subscribe(self, ui: Ui, room: String) -> Result<(), ()> {
        let id = room.clone();
        let receiving = std::rc::Rc::new(std::cell::Cell::new(true));
        let active = receiving.clone();
        let callback = Closure::<dyn Fn(JsValue)>::new(move |value| {
            if active.get()
                && let Ok(frame) = serde_wasm_bindgen::from_value(value)
            {
                self.publish(ui, &id, frame)
            }
        })
        .into_js_value();
        let stream = Stream {
            room,
            updates: Channel::new(callback.unchecked_ref()),
        };
        let args = serde_wasm_bindgen::to_value(&stream).map_err(|_| ())?;
        let result = invoke("subscribe_room", args).await;
        receiving.set(false);
        result.map(|_| ()).map_err(|_| ())
    }

    fn register(self, id: &str) -> bool {
        self.active
            .try_update(|active| active.insert(id.to_owned()))
            .unwrap_or_default()
    }
    fn start(self, ui: Ui, id: String, initial: bool) {
        if !self.register(&id) {
            if ui.session.room.get_untracked() == id
                && let Some(turn) = self.frames.with_value(|f| f.get(&id).cloned())
            {
                ui.session.live.set(Some(turn));
            }
            return;
        }
        self.failed.update(|failed| {
            failed.remove(&id);
        });
        spawn_local(async move {
            let mut streaming = true;
            let mut reload = initial;
            let mut failures = 0;
            loop {
                let delay = if failures > 0 {
                    400 << (failures - 1)
                } else if reload || streaming {
                    0
                } else {
                    850
                };
                if delay > 0 {
                    TimeoutFuture::new(delay).await;
                }
                let result = if reload {
                    ui.fetch::<Snapshot>(Request::Load).await.map(|snapshot| {
                        ui.refresh(snapshot);
                        if !ui.state.with_untracked(|s| s.busy.contains(&id)) {
                            if ui.session.room.get_untracked() == id {
                                ui.session.live.set(None);
                            }
                            return true;
                        }
                        reload = false;
                        false
                    })
                } else if streaming {
                    // Old hosts or an interrupted channel fall back to low-rate status reads.
                    if self.subscribe(ui, id.clone()).await.is_ok() {
                        reload = true;
                    } else {
                        streaming = false;
                    }
                    Ok(false)
                } else {
                    call::<Option<Turn>>(Request::Status { room: id.clone() })
                        .await
                        .map(|turn| {
                            if let Some(turn) = turn {
                                self.publish(
                                    ui,
                                    &id,
                                    Progress::Full {
                                        cursor: String::new(),
                                        turn: Box::new(turn),
                                    },
                                );
                            } else {
                                reload = true;
                            }
                            false
                        })
                };
                match result {
                    Ok(true) => break,
                    Ok(false) => failures = 0,
                    Err(e) => {
                        failures += 1;
                        if failures > 3 {
                            self.failed.update(|failed| {
                                failed.insert(id.clone(), e);
                            });
                            break;
                        }
                    }
                }
            }
            self.frames.update_value(|frames| {
                frames.remove(&id);
            });
            self.active.update(|set| {
                set.remove(&id);
            });
        })
    }
    pub(in crate::app) fn running(self) -> bool {
        !self.active.with(BTreeSet::is_empty) || !self.failed.with(BTreeMap::is_empty)
    }
}

#[test]
fn observers_are_unique_per_room() {
    Owner::new().with(|| {
        let subs = Subscriptions::default();
        assert!(subs.register("a"));
        assert!(!subs.register("a"));
        assert!(subs.register("b"));
    })
}
