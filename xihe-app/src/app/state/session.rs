use super::*;

#[derive(Clone, Copy)]
pub(in crate::app) struct Session {
    pub agent: RwSignal<String>,
    pub room: RwSignal<String>,
    pub live: RwSignal<Option<Turn>>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            agent: RwSignal::new("main".into()),
            room: Default::default(),
            live: Default::default(),
        }
    }
}

pub(in crate::app) trait SelectSession {
    fn current(self) -> Agent;
    fn model(self) -> Option<Model>;
    fn set_room(self, id: String, live: Option<Turn>);
    fn open(self, id: String, agent: String);
    fn choose(self, agent: String);
}

impl SelectSession for Ui {
    fn current(self) -> Agent {
        let id = self.session.agent.get();
        self.state.with(|s| {
            s.data
                .agents
                .iter()
                .find(|a| a.id == id)
                .cloned()
                .unwrap_or_default()
        })
    }
    fn model(self) -> Option<Model> {
        let id = self.current().model;
        self.state
            .with(|s| s.data.models.iter().find(|m| m.id == id).cloned())
    }
    fn set_room(self, id: String, live: Option<Turn>) {
        self.session.room.set(id);
        self.session.live.set(live);
        self.composer.history.set_value(Default::default());
    }
    fn open(self, id: String, agent: String) {
        self.searching.set(false);
        self.select(agent, id.clone());
        self.hydrate(id.clone());
        if self.state.with_untracked(|s| s.busy.contains(&id)) || self.interrupted().is_some() {
            self.watch(id);
        }
        self.goto(Route::Chat);
    }
    fn choose(self, agent: String) {
        self.menu.set(Menu::Closed);
        if self.session.agent.get_untracked() == agent {
            return;
        }
        if self.page.get_untracked() == Route::Chat {
            self.open(String::new(), agent)
        } else {
            self.select(agent, String::new())
        }
    }
}
