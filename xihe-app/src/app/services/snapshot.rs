use super::*;

// All workbench requests use focused views. Release the previous transcript
// when switching rooms without waiting for another workspace change.
fn keep_selected(s: &mut Snapshot, selected: &str) {
    for room in &mut s.data.rooms {
        if room.id != selected && !room.turns.is_empty() {
            room.last_sent_at = room.last_sent_at();
            room.last_mode = room.last_mode();
            room.turns = Vec::new();
            s.archived.push(room.id.clone());
        }
    }
}

pub(in crate::app) trait SyncWorkspace {
    async fn fetch<T: DeserializeOwned>(self, request: Request) -> Result<T, String>;
    fn hydrate(self, id: String);
    fn refresh(self, s: Snapshot);
    fn apply(self, r: Request);
}
impl SyncWorkspace for Ui {
    async fn fetch<T: DeserializeOwned>(self, request: Request) -> Result<T, String> {
        call(Request::View {
            room: self.session.room.get_untracked(),
            runtime: self.state.with_untracked(|s| s.runtime.clone()),
            request: Box::new(request),
        })
        .await
    }

    fn hydrate(self, id: String) {
        if self.state.with_untracked(|s| {
            !s.runtime.is_empty()
                && s.data
                    .rooms
                    .iter()
                    .any(|r| r.id != id && !r.turns.is_empty())
        }) {
            self.state.update(|s| keep_selected(s, &id));
        }
        if !self.state.with_untracked(|s| s.archived.contains(&id)) {
            return;
        }
        let version = self
            .state
            .with_untracked(|s| (s.runtime.clone(), s.revision));
        spawn_local(async move {
            let result = call::<Vec<Room>>(Request::RoomPage {
                ids: vec![id.clone()],
            })
            .await;
            if self.session.room.get_untracked() != id
                || self.state.with_untracked(|s| {
                    s.revision != version.1 || s.runtime != version.0 || !s.archived.contains(&id)
                })
            {
                return;
            }
            match result {
                Ok(rooms) => self.state.update(|s| {
                    if let Some(room) = rooms.into_iter().find(|r| r.id == id)
                        && let Some(r) = s.data.rooms.iter_mut().find(|r| r.id == id)
                    {
                        s.archived.retain(|key| *key != id);
                        *r = room;
                    }
                }),
                Err(e) => self.error.set(e),
            }
        });
    }
    fn refresh(self, s: Snapshot) {
        let (runtime, revision) = self
            .state
            .with_untracked(|s| (s.runtime.clone(), s.revision));
        if runtime == s.runtime && revision > s.revision
            || self
                .previous_runtimes
                .with_value(|old| old.contains(&s.runtime))
        {
            return;
        }
        if runtime != s.runtime && !runtime.is_empty() {
            self.previous_runtimes.update_value(|old| {
                old.insert(runtime);
            });
        }
        let key = self.scope();
        if !s.data.agents.iter().any(|a| a.id == key.agent) {
            let agent = s
                .data
                .agents
                .first()
                .map(|a| a.id.clone())
                .unwrap_or_default();
            self.select(agent, String::new());
        } else if !key.room.is_empty()
            && !s.data.rooms.iter().any(|r| r.id == key.room)
            && !self.subscriptions.observing(&key.room)
        {
            self.select(key.agent, String::new());
        }
        self.subscriptions.reconcile(self, &s.busy);
        self.prune_drafts(&s.data);
        self.files.prune(&s.data.agents);
        self.state.set(s);
        self.hydrate(self.session.room.get_untracked());
    }
    fn apply(self, r: Request) {
        if self.pending.get_untracked() {
            return;
        }
        self.pending.set(true);
        self.error.set(String::new());
        let dialog = self.dialog.get_untracked();
        let page = self.page.get_untracked();
        spawn_local(async move {
            let scheduling = matches!(
                &r,
                Request::Desk {
                    action: DeskAction::Schedule { .. },
                    ..
                }
            );
            let next = match &r {
                Request::Learning { agent, .. } if self.page.get_untracked() != Route::Learning => {
                    Edit::Learning(agent.clone())
                }
                Request::Evolution {
                    action: EvolutionAction::Capture { .. },
                    ..
                } => Edit::Closed,
                Request::Evolution { model, .. } => Edit::Evolution(model.clone()),
                _ => Edit::Closed,
            };
            match self.fetch::<Snapshot>(r).await {
                Ok(data) => {
                    if let Edit::Evolution(id) = &next
                        && data.evolution.get(id).is_some_and(|s| s.running)
                    {
                        self.poll_training(id.clone());
                    }
                    self.refresh(data);
                    if self.dialog.get_untracked() == dialog && self.page.get_untracked() == page {
                        self.edit(next);
                    }
                    if scheduling
                        && page == self.page.get_untracked()
                        && self.page.get_untracked().section() == Route::Overview
                    {
                        self.goto(Route::Plans);
                    }
                }
                Err(e) => self.error.set(e),
            }
            self.pending.set(false);
        });
    }
}

#[test]
fn late_snapshots_cannot_undo_newer_changes_or_a_service_restart() {
    Owner::new().with(|| {
        let ui = Ui::new();
        let snapshot = |runtime: &str, revision| Snapshot {
            runtime: runtime.into(),
            revision,
            ..Default::default()
        };
        ui.refresh(snapshot("first", 9));
        ui.refresh(snapshot("first", 8));
        assert_eq!(ui.state.with_untracked(|s| s.revision), 9);
        ui.refresh(snapshot("second", 1));
        ui.refresh(snapshot("first", 10));
        assert_eq!(ui.state.with_untracked(|s| s.runtime.clone()), "second");
    })
}
