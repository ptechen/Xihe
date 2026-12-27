use super::*;
use chrono::NaiveDate;
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Pinned,
    Today,
    Yesterday,
    Week,
    Earlier,
    Undated,
    Matches,
}

impl Group {
    fn at(today: NaiveDate, day: NaiveDate) -> Self {
        match (today - day).num_days() {
            ..=0 => Self::Today,
            1 => Self::Yesterday,
            2..=7 => Self::Week,
            _ => Self::Earlier,
        }
    }

    fn label(self) -> TextKey {
        match self {
            Self::Pinned => TextKey::PinnedChats,
            Self::Today => TextKey::Today,
            Self::Yesterday => TextKey::Yesterday,
            Self::Week => TextKey::PastWeek,
            Self::Earlier => TextKey::OlderChats,
            Self::Undated => TextKey::UndatedChats,
            Self::Matches => TextKey::ChatMatches,
        }
    }
}

fn local_day(date: &js_sys::Date) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(
        date.get_full_year() as i32,
        date.get_month() + 1,
        date.get_date(),
    )
}

#[derive(Clone, PartialEq)]
struct Item {
    id: String,
    agent: String,
    title: String,
    busy: bool,
    pinned: bool,
    updated: Option<u64>,
}

impl Item {
    fn date(&self, today: NaiveDate) -> (Group, String) {
        if self.busy {
            return (Group::Today, String::new());
        }
        let Some(seconds) = self.updated else {
            return (Group::Undated, String::new());
        };
        let date = js_sys::Date::new(&JsValue::from_f64(seconds as f64 * 1000.));
        let Some(day) = local_day(&date) else {
            return (Group::Undated, String::new());
        };
        let group = Group::at(today, day);
        let time = if matches!(group, Group::Today | Group::Yesterday) {
            format!("{:02}:{:02}", date.get_hours(), date.get_minutes())
        } else {
            format!("{:02}/{:02}", date.get_month() + 1, date.get_date())
        };
        (group, time)
    }
}

trait RecentChats {
    fn recent(&self, prefs: &Preferences, keyword: &str, archived: &[String]) -> Vec<Item>;
}

impl RecentChats for Snapshot {
    fn recent(&self, prefs: &Preferences, keyword: &str, archived: &[String]) -> Vec<Item> {
        let mut rooms: Vec<_> = self
            .data
            .rooms
            .iter()
            .filter_map(|r| {
                let title = prefs.names.get(&r.id).unwrap_or(&r.title);
                if !keyword.is_empty()
                    && !title.to_lowercase().contains(keyword)
                    && !archived.contains(&r.id)
                    && !r.turns.iter().any(|t| {
                        t.question.to_lowercase().contains(keyword)
                            || t.answer.to_lowercase().contains(keyword)
                    })
                {
                    return None;
                }
                Some(Item {
                    id: r.id.clone(),
                    agent: r.agent.clone(),
                    title: title.clone(),
                    busy: self.busy.contains(&r.id),
                    pinned: prefs.pinned.contains(&r.id),
                    updated: r
                        .last_sent_at()
                        .or_else(|| r.task.as_ref().map(|t| t.started)),
                })
            })
            .collect();
        // A stable sort preserves the original ordering of undated history.
        rooms.sort_by_key(|r| Reverse((r.pinned, r.busy, r.updated)));
        rooms
    }
}

#[derive(Clone, Copy)]
struct Chats {
    ui: Ui,
    prefs: RwSignal<Preferences>,
    collapsed: RwSignal<Vec<Group>>,
    target: RwSignal<Option<Item>>,
    position: RwSignal<i32>,
    renaming: RwSignal<bool>,
}

impl Chats {
    fn row(self, item: Item, time: String) -> impl IntoView {
        let ui = self.ui;
        let Item {
            id,
            agent,
            title,
            busy,
            ..
        } = item.clone();
        let draft_key = (agent.clone(), id.clone());
        let key = id.clone();
        let active = move || ui.session.room.with(|current| *current == key);
        let picked = item.id.clone();
        let expanded = move || {
            ui.menu.get() == Menu::ChatActions
                && self
                    .target
                    .with(|t| t.as_ref().is_some_and(|r| r.id == picked))
        };
        view! {
            <div class="room">
                <button class="room-link" class:draft=move||ui.composer.saved_for(&draft_key.0,&draft_key.1) title=title.clone() aria-label=title.clone()
                    aria-current=move||active().then_some("true")
                    on:click=move|_|ui.open(id.clone(),agent.clone())>
                    {busy.then(||icon("clock"))}
                    <span class="cut">{title.clone()}</span>
                    {(!time.is_empty()).then(||view!{<small aria-hidden="true">{time}</small>})}
                </button>
                <button class="room-actions menu-trigger" aria-label=tr(TextKey::ChatActions)
                    aria-expanded=move||expanded().to_string()
                    on:click=move|e|{
                        if ui.menu.get_untracked()==Menu::ChatActions && self.target.with_untracked(|r|r.as_ref()==Some(&item)) {
                            ui.menu.set(Menu::Closed);
                            return
                        }
                        if let Some(node)=e.current_target().and_then(|n|n.dyn_into::<web_sys::Element>().ok()){
                            self.position.set(node.get_bounding_client_rect().bottom() as i32);
                        }
                        self.renaming.set(false);
                        self.target.set(Some(item.clone()));
                        ui.menu.set(Menu::ChatActions);
                    }>{icon("dots")}</button>
            </div>
        }
    }

    fn group(self, group: Group, items: Vec<(Item, String)>) -> impl IntoView {
        let open = move || !self.collapsed.with(|groups| groups.contains(&group));
        let label = tr(group.label());
        view! {
            <div class="room-group">
                <div class="date-label">
                    {if group==Group::Matches {
                        label.into_any()
                    }else{
                        view!{
                            <button aria-expanded=move||open().to_string() on:click=move|_|{
                                self.collapsed.update(|groups|{
                                    if groups.contains(&group){groups.retain(|g|*g!=group)}
                                    else{groups.push(group)}
                                })
                            }>{label}{icon("down")}</button>
                        }.into_any()
                    }}
                </div>
                <div hidden=move||!open()>
                    {items.into_iter().map(|(r,t)|self.row(r,t)).collect_view()}
                </div>
            </div>
        }
    }

    fn actions(self, item: Item) -> impl IntoView {
        let ui = self.ui;
        let pin = item.id.clone();
        let pinned = item.pinned;
        let name = item.title.clone();
        let id = item.id.clone();
        let field = NodeRef::<leptos::html::Input>::new();
        let rename = move |e: leptos::ev::SubmitEvent| {
            e.prevent_default();
            let Some(input) = field.get_untracked() else {
                return;
            };
            let title = input.value().trim().to_owned();
            if title.is_empty() {
                return;
            }
            self.prefs.change(|p| {
                p.names.insert(id.clone(), title);
            });
            ui.menu.set(Menu::Closed);
        };
        view! {
            <div class="side-popup popup room-menu" style:--top=move||format!("{}px",self.position.get())>
                <form hidden=move||!self.renaming.get() on:submit=rename>
                    <input node_ref=field aria-label=tr(TextKey::ChatName) maxlength=80 required prop:value=name/>
                    <button type="submit">{icon("check")}{tr(TextKey::Save)}</button>
                </form>
                <div hidden=move||self.renaming.get()>
                    <button on:click=move|_|{
                        self.prefs.change(|p|{if !p.pinned.remove(&pin){p.pinned.insert(pin.clone());}});
                        self.collapsed.update(|v|v.retain(|g|*g!=Group::Pinned));
                        ui.menu.set(Menu::Closed);
                        if !pinned && let Some(el)=document().get_element_by_id("chat-list"){el.set_scroll_top(0)}
                    }>{icon("pin")}{tr(if pinned{TextKey::UnpinChat}else{TextKey::PinChat})}</button>
                    <button on:click=move|_|{
                        self.renaming.set(true);
                        request_animation_frame(move||if let Some(input)=field.try_get_untracked().flatten(){let _=input.focus();input.select()});
                    }>{icon("pen")}{tr(TextKey::RenameChat)}</button>
                    <button class="remove" on:click=move|_|ui.edit(Edit::Delete("room".into(),item.id.clone(),item.title.clone()))>
                        {icon("delete")}{tr(TextKey::DeleteChat)}
                    </button>
                </div>
            </div>
        }
    }
}

#[component]
pub(super) fn ChatList(ui: Ui, prefs: RwSignal<Preferences>) -> impl IntoView {
    let chats = Chats {
        ui,
        prefs,
        collapsed: RwSignal::new(vec![]),
        target: RwSignal::new(None),
        position: RwSignal::new(0),
        renaming: RwSignal::new(false),
    };
    let filter = RwSignal::new(String::new());
    let matches = RwSignal::new(Vec::<String>::new());
    let field = NodeRef::<leptos::html::Input>::new();
    let limit = RwSignal::new(50usize);
    let today = RwSignal::new(local_day(&js_sys::Date::new_0()).unwrap_or_default());
    if let Ok(timer) = set_interval_with_handle(
        move || {
            if let Some(day) = local_day(&js_sys::Date::new_0())
                && today.get_untracked() != day
            {
                today.set(day)
            }
        },
        std::time::Duration::from_secs(60),
    ) {
        on_cleanup(move || timer.clear());
    }
    Effect::new(move || {
        if ui.searching.get() {
            request_animation_frame(move || {
                if let Some(input) = field.try_get_untracked().flatten() {
                    let _ = input.focus();
                }
            });
        } else {
            filter.set(String::new())
        }
    });
    let keyword = Memo::new(move |_| filter.with(|v| v.trim().to_lowercase()));
    // A loaded snapshot includes header-only rooms as well as full transcripts.
    Effect::new(move || {
        ui.state.with(|s| {
            if !s.data.agents.is_empty() {
                prefs.update_untracked(|p| p.prune(&s.data.rooms));
            }
        })
    });
    let has_archive = Memo::new(move |_| ui.state.with(|s| !s.archived.is_empty()));
    Effect::new(move || {
        let query = keyword.get();
        limit.set(50);
        matches.set(vec![]);
        if !query.is_empty() && has_archive.get() {
            leptos::task::spawn_local_scoped_with_cancellation(async move {
                TimeoutFuture::new(200).await;
                if keyword.get_untracked() != query {
                    return;
                }
                if let Ok(ids) = call::<Vec<String>>(Request::SearchRooms {
                    query: query.clone(),
                })
                .await
                    && keyword.get_untracked() == query
                {
                    matches.set(ids)
                }
            });
        }
    });
    let recent = Memo::new(move |_| {
        ui.state
            .with(|s| prefs.with(|p| matches.with(|ids| s.recent(p, &keyword.get(), ids))))
    });
    let show_time = Memo::new(move |_| prefs.with(|p| p.show_time));
    view! {
        <div class="chat-toolbar">
            <button hidden=move||ui.searching.get() class="create" aria-label=tr(TextKey::NewChat)
                on:click=move|_|ui.open(String::new(),ui.session.agent.get_untracked())>
                {icon("plus")}{tr(TextKey::NewChat)}<kbd>"⌘ N"</kbd>
            </button>
            <input class="filter" type="search" hidden=move||!ui.searching.get() node_ref=field
                aria-label=tr(TextKey::SearchChats) placeholder=tr(TextKey::SearchChats)
                prop:value=move||filter.get() on:input=move|e|filter.set(event_target_value(&e))/>
        </div>
        <div class="recent" id="chat-list" aria-label=tr(TextKey::RecentChats) role="region"
            class:timestamps=move||show_time.get() on:scroll=move|_|{
                if ui.menu.get_untracked()==Menu::ChatActions{ui.menu.set(Menu::Closed)}
            }>
            {move||{
                let search=!keyword.get().is_empty();
                let count=limit.get();
                let day=today.get();
                let mut groups:Vec<(Group,Vec<(Item,String)>)>=vec![];
                let more=recent.with(|items|{
                    for item in items.iter().take(count){
                        let (period,time)=item.date(day);
                        let group=if search{Group::Matches}else if item.pinned{Group::Pinned}else{period};
                        if groups.last().is_none_or(|(g,_)|*g!=group){groups.push((group,vec![]))}
                        groups.last_mut().unwrap().1.push((item.clone(),time));
                    }
                    items.len()>count
                });
                if groups.is_empty(){return view!{<p>{tr(if search{TextKey::NoChatsFound}else{TextKey::NoChats})}</p>}.into_any()}
                view!{
                    {groups.into_iter().map(|(g,items)|chats.group(g,items)).collect_view()}
                    {more.then(||view!{<button class="older-rooms" on:click=move|_|limit.update(|n|*n+=50)>{tr(TextKey::OlderRooms)}</button>})}
                }.into_any()
            }}
        </div>
        {move||(ui.menu.get()==Menu::ChatActions).then(||chats.target.get().map(|item|chats.actions(item)))}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_days_cross_month_and_year_boundaries() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        for (days, expected) in [
            (0, Group::Today),
            (1, Group::Yesterday),
            (2, Group::Week),
            (7, Group::Week),
            (8, Group::Earlier),
        ] {
            assert_eq!(Group::at(today, today - chrono::Days::new(days)), expected);
        }
    }

    #[test]
    fn loading_the_transcript_preserves_the_archived_rooms_position() {
        let mut snapshot = Snapshot::default();
        let prefs = Preferences::default();
        snapshot.data.rooms = vec![
            Room {
                id: "recent".into(),
                turns: vec![Turn {
                    sent_at: Some(10),
                    ..Default::default()
                }],
                ..Default::default()
            },
            Room {
                id: "archived".into(),
                last_sent_at: Some(20),
                ..Default::default()
            },
        ];
        let summaries = snapshot.recent(&prefs, "", &[]);
        assert_eq!(summaries[0].id, "archived");
        let room = &mut snapshot.data.rooms[1];
        room.turns.push(Turn {
            sent_at: room.last_sent_at.take(),
            ..Default::default()
        });
        assert!(snapshot.recent(&prefs, "", &[]) == summaries);
    }

    #[test]
    fn pins_activity_and_dates_preserve_legacy_order_and_search() {
        let mut snapshot = Snapshot::default();
        let mut prefs = Preferences::default();
        let legacy: Turn = serde_json::from_str(r#"{"question":"First message"}"#).unwrap();
        assert_eq!(legacy.sent_at, None);
        let room = |id: &str| Room {
            id: id.into(),
            title: id.into(),
            ..Room::default()
        };
        snapshot.data.rooms = vec![
            Room {
                turns: vec![legacy],
                ..room("old")
            },
            room("archived"),
            Room {
                task: Some(TaskRun {
                    started: 10,
                    scheduled: false,
                    model: String::new(),
                }),
                ..room("task")
            },
            Room {
                turns: vec![Turn {
                    sent_at: Some(20),
                    ..Turn::default()
                }],
                ..room("new")
            },
            room("running"),
            room("pin"),
        ];
        snapshot.busy.push("running".into());
        prefs.pinned.insert("pin".into());
        prefs.names.insert("pin".into(), "Message notes".into());
        let titles = |query, ids: &[String]| {
            snapshot
                .recent(&prefs, query, ids)
                .into_iter()
                .map(|r| r.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles("", &[]),
            ["Message notes", "running", "new", "task", "old", "archived"]
        );
        assert_eq!(
            titles("message", &["archived".into()]),
            ["Message notes", "old", "archived"]
        );
    }
}
