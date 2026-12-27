//! Render a tail of the transcript while keeping absolute turn indexes for actions.
use super::*;

const PAGE: usize = 40;

#[derive(Clone, Copy)]
struct Viewport {
    node: NodeRef<leptos::html::Div>,
    limit: RwSignal<usize>,
    count: Memo<usize>,
    following: RwSignal<bool>,
    loading: StoredValue<bool>,
}

impl Viewport {
    fn show_earlier(self) {
        if self.loading.get_value() || self.limit.get_untracked() >= self.count.get_untracked() {
            return;
        }
        let Some(node) = self.node.get_untracked() else {
            return;
        };
        let old_height = node.scroll_height();
        let old_top = node.scroll_top();
        self.loading.set_value(true);
        self.following.set(false);
        self.limit.update(|limit| *limit += PAGE);
        request_animation_frame(move || {
            if let Some(node) = self.node.try_get_untracked().flatten() {
                node.set_scroll_top(old_top + node.scroll_height() - old_height);
                self.loading.set_value(false);
            }
        });
    }
    fn scroll(self) {
        if self.loading.get_value() {
            return;
        }
        let Some(node) = self.node.get_untracked() else {
            return;
        };
        let top = node.scroll_top();
        let bottom = node.scroll_height() - node.client_height() - top <= 48;
        if bottom != self.following.get_untracked() {
            self.following.set(bottom)
        }
        if !bottom && top <= 32 {
            self.show_earlier()
        }
    }
    fn follow(self) {
        request_animation_frame(move || {
            if self.following.try_get_untracked() == Some(true)
                && let Some(el) = self.node.get_untracked()
            {
                el.set_scroll_top(el.scroll_height());
            }
        });
    }
}

#[component]
pub(super) fn Transcript(ui: Ui) -> impl IntoView {
    let viewport = Viewport {
        node: NodeRef::new(),
        limit: RwSignal::new(PAGE),
        count: Memo::new(move |_| {
            let id = ui.session.room.get();
            ui.state.with(|s| {
                s.data
                    .rooms
                    .iter()
                    .find(|r| r.id == id)
                    .map_or(0, |r| r.turns.len())
            })
        }),
        following: RwSignal::new(true),
        loading: StoredValue::new(false),
    };
    Effect::new(move |_| {
        ui.session.room.track();
        viewport.limit.set(PAGE);
        viewport.following.set(true);
    });
    Effect::new(move |_| {
        viewport.count.track();
        ui.session.live.track();
        if viewport.following.get() {
            viewport.follow()
        }
    });
    let indices = move || {
        let id = ui.session.room.get();
        let end = viewport.count.get();
        (end.saturating_sub(viewport.limit.get())..end).map(move |i| (id.clone(), i))
    };
    view! {
        <div id="messages" node_ref=viewport.node on:scroll=move|_|viewport.scroll()>
            <div class="measure">
                <Show when=move||{viewport.count.get()>viewport.limit.get()}>
                    <button class="older-messages" on:click=move|_|viewport.show_earlier()>{tr(TextKey::OlderMessages)}</button>
                </Show>
                <For each=indices key=|key|key.clone() children=move |(room,index)|{
                    move || {
                        let turn=ui.state.with(|s| s.data.rooms.iter().find(|r|r.id==room)
                            .and_then(|r|r.turns.get(index)).cloned());
                        turn.map(|turn|entry(turn,Some(index),ui))
                    }
                }/>
                {move||ui.session.live.get().map(|turn|entry(turn,None,ui))}
            </div>
        </div>
        <Show when=move||!viewport.following.get()>
            <button class="latest-message" on:click=move|_|viewport.following.set(true)>
                {icon("down")}{tr(TextKey::LatestMessage)}
            </button>
        </Show>
    }
}
