//! Drafts live in this window. The empty room is the agent's new conversation.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::app) struct Scope {
    pub agent: String,
    pub room: String,
}

#[derive(Default)]
struct Draft {
    text: String,
    image: String,
    mode: Option<PermissionMode>,
    caret: Option<(u32, u32)>,
    version: u64,
}

#[derive(Clone, Copy, Default)]
pub(in crate::app) struct Composer {
    pub text: RwSignal<String>,
    pub image: RwSignal<String>,
    pub mode: RwSignal<Option<PermissionMode>>,
    pub history: StoredValue<input_history::History>,
    saved: RwSignal<BTreeMap<Scope, Draft>>,
    sending: RwSignal<BTreeSet<Scope>>,
    caret: StoredValue<Option<(u32, u32)>>,
    version: StoredValue<u64>,
    next_version: StoredValue<u64>,
}

pub(in crate::app) trait Compose {
    fn scope(self) -> Scope;
    fn select(self, agent: String, room: String);
    fn edited(self);
    fn remember_selection(self, input: &web_sys::HtmlTextAreaElement);
    fn restore_selection(self, input: NodeRef<leptos::html::Textarea>);
    fn sending(self) -> bool;
    fn begin_send(self, key: Scope) -> u64;
    fn accepted(self, key: &Scope, version: u64, id: String, turn: Turn);
    fn end_send(self, key: &Scope);
    fn has_unsaved(self) -> bool;
    fn prune_drafts(self, data: &Library);
}

impl Compose for Ui {
    fn scope(self) -> Scope {
        Scope {
            agent: self.session.agent.get_untracked(),
            room: self.session.room.get_untracked(),
        }
    }
    fn select(self, agent: String, room: String) {
        let old = self.scope();
        let key = Scope { agent, room };
        if old == key {
            return;
        }
        let mut draft = Draft::default();
        self.composer.saved.update(|saved| {
            if !self.composer.text.with_untracked(String::is_empty)
                || !self.composer.image.with_untracked(String::is_empty)
            {
                saved.insert(
                    old,
                    Draft {
                        text: self.composer.text.get_untracked(),
                        image: self.composer.image.get_untracked(),
                        mode: self.composer.mode.get_untracked(),
                        caret: self.composer.caret.get_value(),
                        version: self.composer.version.get_value(),
                    },
                );
            }
            draft = saved.remove(&key).unwrap_or_default();
        });
        self.session.agent.set(key.agent);
        self.set_room(key.room, None);
        self.composer.mode.set(draft.mode);
        self.composer.text.set(draft.text);
        self.composer.image.set(draft.image);
        self.composer.caret.set_value(draft.caret);
        self.composer.version.set_value(draft.version);
    }
    fn edited(self) {
        self.composer.next_version.update_value(|v| *v += 1);
        self.composer
            .version
            .set_value(self.composer.next_version.get_value());
        self.composer.caret.set_value(None);
    }
    fn remember_selection(self, input: &web_sys::HtmlTextAreaElement) {
        if self
            .composer
            .text
            .with_untracked(|draft| *draft == input.value())
        {
            self.composer.caret.set_value(
                input
                    .selection_start()
                    .ok()
                    .flatten()
                    .zip(input.selection_end().ok().flatten()),
            );
        }
    }
    fn restore_selection(self, input: NodeRef<leptos::html::Textarea>) {
        if let Some((start, end)) = self.composer.caret.get_value() {
            request_animation_frame(move || {
                if let Some(el) = input.try_get_untracked().flatten()
                    && self.composer.caret.get_value() == Some((start, end))
                {
                    let _ = el.set_selection_range(start, end);
                }
            });
        }
    }
    fn sending(self) -> bool {
        self.composer.sending.with(|keys| {
            keys.contains(&Scope {
                agent: self.session.agent.get(),
                room: self.session.room.get(),
            })
        })
    }
    fn begin_send(self, key: Scope) -> u64 {
        self.composer.sending.update(|keys| {
            keys.insert(key);
        });
        self.composer.version.get_value()
    }
    fn accepted(self, key: &Scope, version: u64, id: String, turn: Turn) {
        if self.scope() != *key {
            self.composer.saved.update(|saved| {
                if saved.get(key).is_some_and(|d| d.version == version) {
                    saved.remove(key);
                }
            });
            return;
        }
        if self.composer.version.get_value() == version {
            self.composer.text.set(String::new());
            self.composer.image.set(String::new());
            self.edited();
        }
        self.set_room(id, Some(turn));
    }
    fn end_send(self, key: &Scope) {
        self.composer.sending.update(|keys| {
            keys.remove(key);
        });
    }
    fn has_unsaved(self) -> bool {
        self.files.has_drafts()
            || self.video_guard.dirty.get()
            || !self.composer.text.with(String::is_empty)
            || !self.composer.image.with(String::is_empty)
            || !self.composer.saved.with(BTreeMap::is_empty)
    }
    fn prune_drafts(self, data: &Library) {
        if !self.composer.saved.with_untracked(BTreeMap::is_empty) {
            self.composer.saved.update(|saved| {
                saved.retain(|key, _| {
                    data.agents.iter().any(|a| a.id == key.agent)
                        && (key.room.is_empty()
                            || self.subscriptions.observing(&key.room)
                            || data.rooms.iter().any(|r| r.id == key.room))
                })
            });
        }
    }
}

impl Composer {
    pub(in crate::app) fn in_flight(self) -> bool {
        !self.sending.with(BTreeSet::is_empty)
    }
    pub(in crate::app) fn saved_for(self, agent: &str, room: &str) -> bool {
        self.saved
            .with(|saved| saved.keys().any(|k| k.agent == agent && k.room == room))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draft_is_scoped_to_agent_and_room_including_empty_rooms() {
        Owner::new().with(|| {
            untrack(|| {
                let ui = Ui::new();
                ui.composer.text.set("甲".into());
                ui.composer.image.set("image".into());
                ui.composer.mode.set(Some(PermissionMode::Plan));
                ui.composer.caret.set_value(Some((0, 1)));
                ui.select("main".into(), String::new());
                assert_eq!(ui.composer.text.get(), "甲");
                ui.select("b".into(), String::new());
                assert!(ui.composer.text.get().is_empty() && ui.composer.image.get().is_empty());
                assert!(ui.has_unsaved());
                ui.select("main".into(), "old".into());
                assert!(ui.composer.text.get().is_empty());
                ui.select("main".into(), String::new());
                assert_eq!(ui.composer.text.get(), "甲");
                assert_eq!(ui.composer.image.get(), "image");
                assert_eq!(ui.composer.mode.get(), Some(PermissionMode::Plan));
                assert_eq!(ui.composer.caret.get_value(), Some((0, 1)));
            })
        });
    }
    #[test]
    fn delayed_acceptance_only_consumes_its_own_draft() {
        Owner::new().with(|| {
            untrack(|| {
                let ui = Ui::new();
                ui.composer.text.set("first".into());
                let key = ui.scope();
                let version = ui.begin_send(key.clone());
                ui.select("main".into(), "b".into());
                ui.edited();
                ui.composer.text.set("second".into());
                assert!(!ui.sending());
                ui.accepted(&key, version, "a".into(), Turn::default());
                ui.end_send(&key);
                assert_eq!(ui.session.room.get(), "b");
                assert_eq!(ui.composer.text.get(), "second");
                ui.select(key.agent, key.room);
                assert!(ui.composer.text.get().is_empty());
                let key = ui.scope();
                let version = ui.begin_send(key.clone());
                ui.edited();
                ui.composer.text.set("new".into());
                ui.accepted(&key, version, "c".into(), Turn::default());
                assert_eq!(ui.composer.text.get(), "new");
            })
        });
    }
    #[test]
    fn restart_guard_includes_image_only_and_hidden_drafts() {
        Owner::new().with(|| {
            untrack(|| {
                let ui = Ui::new();
                assert!(!ui.has_unsaved());
                ui.composer.image.set("image".into());
                assert!(ui.has_unsaved());
                ui.select("main".into(), "b".into());
                assert!(ui.has_unsaved());
                ui.prune_drafts(&Library::default());
                assert!(!ui.has_unsaved());
                ui.video_guard.dirty.set(true);
                assert!(ui.has_unsaved());
            })
        });
    }
}
