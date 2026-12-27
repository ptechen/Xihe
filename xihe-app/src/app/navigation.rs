use super::{Menu, SelectSession, TextKey, Ui, tr};
use leptos::prelude::*;
use wasm_bindgen::JsCast;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Route {
    Chat,
    Video,
    Overview,
    Board,
    Plans,
    Runs,
    Devices,
    Agents,
    Profile,
    Workspace,
    Skills,
    Tools,
    Channels,
    Memory,
    SharedMemory,
    Journal,
    Learning,
    Review,
    Evaluation,
    Market,
    Models,
}

use Route::*;

impl Route {
    pub const SIDEBAR: [(Self, TextKey, &'static str); 8] = [
        (Chat, TextKey::Chat, "chat"),
        (Video, TextKey::Video, "film"),
        (Overview, TextKey::TaskCenter, "bolt"),
        (Devices, TextKey::DeviceHub, "devices"),
        (Agents, TextKey::Agents, "bot"),
        (Memory, TextKey::MemoryAndLearning, "brain"),
        (Market, TextKey::Marketplace, "store"),
        (Models, TextKey::Models, "layers"),
    ];

    pub fn section(self) -> Self {
        match self {
            Overview | Board | Plans | Runs => Overview,
            Agents | Profile | Workspace | Skills | Tools | Channels => Agents,
            Memory | SharedMemory | Journal | Learning | Review | Evaluation => Memory,
            Chat | Video | Devices | Market | Models => self,
        }
    }

    pub fn is_editor(self) -> bool {
        matches!(self, Workspace | SharedMemory | Journal)
    }

    pub fn illustration(self) -> Option<impl IntoView> {
        let name = match self.section() {
            Overview => "tasks",
            Memory => "memory",
            Agents if self == Agents => "agents",
            Models => "models",
            _ => return None,
        };
        Some(view! {
            <div class="service-art" aria-hidden="true">
                <img class="ember" src=format!("public/illustrations/{name}-ember.svg") alt=""/>
                <img class="silver" src=format!("public/illustrations/{name}-silver.svg") alt=""/>
            </div>
        })
    }

    fn tabs(self) -> &'static [(Self, TextKey)] {
        match self.section() {
            Overview => &[
                (Overview, TextKey::TaskOverview),
                (Board, TextKey::TaskBoard),
                (Plans, TextKey::TaskSchedules),
                (Runs, TextKey::RunHistory),
            ],
            Agents => &[
                (Profile, TextKey::Profile),
                (Workspace, TextKey::Workspace),
                (Skills, TextKey::SkillsAndPlugins),
                (Tools, TextKey::ToolsAndPermissions),
                (Channels, TextKey::Channels),
            ],
            Memory => &[
                (Memory, TextKey::Memory),
                (Journal, TextKey::Journal),
                (Learning, TextKey::LearningHistory),
                (Review, TextKey::PendingReview),
                (Evaluation, TextKey::Evaluation),
            ],
            _ => &[],
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Overview => "store",
            Board => "rules",
            Plans => "date",
            Runs => "history",
            Agents => "bot",
            Profile => "person",
            Workspace => "folder",
            Skills => "pack",
            Tools => "tune",
            Channels => "plug",
            Memory => "brain",
            Journal => "book",
            Learning => "bulb",
            Review => "check",
            Evaluation => "trend",
            _ => "doc",
        }
    }

    pub(super) fn section_buttons(self, ui: Ui, vertical: bool) -> impl IntoView {
        let selected = if self == SharedMemory { Memory } else { self };
        let agents = (vertical && self.section() == Agents).then_some((Agents, TextKey::AllAgents));
        agents.into_iter().chain(self.tabs().iter().copied()).map(|(page, title)|view!{
            <button class:selected=selected==page aria-current=(selected==page).then_some("page")
                on:click=move|_|ui.goto(page)>
                {vertical.then(|| super::icon(page.glyph()))}{tr(title)}
                {(page==Review).then(||view!{ {move||{
                    let agent = ui.current();
                    let n=ui.state.with(|s|s.data.desk(&agent.id,&agent.model)
                        .map_or(0,|d|d.entries.iter().filter(|e|!e.pending.is_empty()).count()));
                    (n>0).then(||view!{<small aria-label=tr(TextKey::PendingReviews)>{n}</small>})
                }} })}
            </button>
        }).collect_view()
    }

    pub fn navigation(self, ui: Ui) -> impl IntoView {
        request_animation_frame(|| {
            if let Ok(Some(tab)) = document().query_selector(".section-tabs .selected")
                && let Some(row) = tab.parent_element()
                && let Some(tab) = tab.dyn_ref::<web_sys::HtmlElement>()
                && tab.offset_left() + tab.offset_width() > row.client_width()
            {
                row.set_scroll_left(
                    tab.offset_left() - (row.client_width() - tab.offset_width()) / 2,
                );
            }
        });
        view! {
            <div class="section-tabs" role="group" aria-label=tr(TextKey::PageNavigation)>
                {self.section_buttons(ui, false)}
            </div>
        }
    }
}

pub(super) trait Navigate {
    fn goto(self, page: Route);
    fn detail(self, agent: String, page: Route);
}

impl Navigate for Ui {
    fn goto(self, page: Route) {
        self.menu.set(Menu::Closed);
        if page != Route::Channels {
            self.hook_info.set(String::new());
        }
        self.files.focus.set(false);
        self.files.prepare(page);
        self.page.set(page);
        self.mobile.set(false);
        self.error.set(String::new());
    }

    fn detail(self, agent: String, page: Route) {
        self.choose(agent);
        self.goto(page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sections_own_their_tabs_and_editors() {
        for (section, _, _) in Route::SIDEBAR {
            assert_eq!(section.section(), section);
            for (tab, _) in section.tabs() {
                assert_eq!(tab.section(), section);
            }
        }
        assert_eq!(Devices.section(), Devices);
        assert!(Devices.tabs().is_empty());
        assert_eq!(SharedMemory.section(), Memory);
        assert_eq!(Workspace.section(), Agents);
        assert_eq!(Journal.section(), Memory);
    }
}
