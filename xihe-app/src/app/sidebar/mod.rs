//! Global shortcuts and the independently collapsible section pane.
mod history;
mod preferences;

use super::*;
use preferences::{Preferences, SidebarPreferences};

#[component]
pub(super) fn Sidebar(ui: Ui) -> impl IntoView {
    let prefs = RwSignal::new(Preferences::load());
    let drag_width = RwSignal::new(None);
    let width = move || drag_width.get().unwrap_or_else(|| prefs.with(|p| p.width));
    let chat = move || ui.page.get() == Route::Chat;
    let search_label = move || {
        tr(if ui.searching.get() {
            TextKey::CloseSearch
        } else {
            TextKey::SearchChats
        })
    };
    let settings = move || ui.menu.get() == Menu::Sidebar;
    let environment = move || ui.menu.get() == Menu::Environment;
    let open = move |page| {
        ui.compact.set(false);
        ui.goto(page);
    };
    let section = move || {
        let page = ui.page.get().section();
        Route::SIDEBAR
            .iter()
            .find(|(p, _, _)| *p == page)
            .map(|(_, label, _)| tr(*label))
    };
    view! {
        <aside style:--pane-width=move||format!("{}px",width())>
            <div class="rail">
                <div class="sign"><img src="public/mark.svg" alt="Xihe"/></div>
                <nav aria-label=tr(TextKey::MainNavigation)>
                    {Route::SIDEBAR.into_iter().map(|(page,label,glyph)| {
                        let active=move||ui.page.get().section()==page;
                        view!{
                            <button class:picked=active aria-label=tr(label) title=tr(label)
                                aria-current=move||active().then_some("page")
                                on:click=move|_|open(page)>{icon(glyph)}</button>
                        }
                    }).collect_view()}
                </nav>
                <button class="rail-settings menu-trigger" aria-label=tr(TextKey::SidebarSettings)
                    title=tr(TextKey::SidebarSettings) aria-expanded=move||settings().to_string()
                    on:click=move|_|ui.toggle(Menu::Sidebar)>{icon("tune")}</button>
            </div>
            <div class="side-pane">
                <div class="brand">
                    <div class="word" aria-hidden="true" hidden=move||!chat() inner_html=include_str!("../word.svg")></div>
                    <strong class="cut" hidden=chat>{section}</strong>
                    <button class="side-action" hidden=move||!chat() aria-label=search_label
                        title=search_label on:click=move|_|ui.searching.update(|active| *active = !*active)>
                        {move||icon(if ui.searching.get(){"close"}else{"search"})}
                    </button>
                    <button class="side-action" hidden=chat aria-label=tr(TextKey::NewChat) title=tr(TextKey::NewChat)
                        on:click=move|_|ui.open(String::new(),ui.session.agent.get_untracked())>{icon("plus")}</button>
                    <button class="fold" aria-label=tr(TextKey::CollapseSidebar) title=tr(TextKey::CollapseSidebar)
                        on:click=move|_|{ui.compact.set(true);ui.mobile.set(false)}>{icon("panel")}</button>
                </div>
                <div class="chat-pane" hidden=move||!chat()>
                    <history::ChatList ui prefs/>
                </div>
                <div class="side-links" hidden=chat role="group" aria-label=tr(TextKey::PageNavigation)>
                    {move||ui.page.get().section_buttons(ui,true)}
                    <div node_ref=ui.section_links></div>
                </div>
                <div class="workspace">
                    <button class="menu-trigger" aria-expanded=move||environment().to_string()
                        on:click=move|_|ui.toggle(Menu::Environment)>
                        {icon("computer")}{tr(TextKey::LocalWorkspace)}{icon("down")}
                    </button>
                    <div class="side-popup popup" hidden=move||!environment()>
                        <button on:click=move|_|open(Route::Models)>{icon("layers")}{tr(TextKey::ConfigureModels)}</button>
                        <updater::CheckButton ui/>
                    </div>
                </div>
                <preferences::Divider prefs drag_width/>
            </div>
            <Show when=settings>
                <div class="side-popup nav-preferences popup">
                    <button aria-pressed=move||prefs.with(|p|p.show_time.to_string())
                        on:click=move|_|prefs.change(|p|p.show_time = !p.show_time)>
                        {icon("clock")}{tr(TextKey::ShowChatTime)}
                        {move||prefs.with(|p|p.show_time).then(||icon("check"))}
                    </button>
                    <button on:click=move|_|prefs.reset_width()>{icon("panel")}{tr(TextKey::ResetSidebarWidth)}</button>
                    <button on:click=move|_|window().toggle_theme()>{icon("sun")}{tr(TextKey::SwitchTheme)}</button>
                </div>
            </Show>
        </aside>
    }
}

/// Share the page's live controls with the sidebar, including their local state.
#[component]
pub(super) fn SectionLinks(ui: Ui, children: ChildrenFn) -> impl IntoView {
    move || {
        let mount = ui.section_links.get()?;
        let children = children.clone();
        Some(view! {
            <leptos::portal::Portal mount=mount>{children()}</leptos::portal::Portal>
        })
    }
}
