//! A live listbox keeps newly detected addresses visible while the menu is open.
use super::*;

#[derive(Clone, Copy)]
struct Picker {
    link: Link,
    choice: RwSignal<String>,
    selected: Memo<Option<Endpoint>>,
    highlighted: RwSignal<String>,
}

trait AddressSelection {
    fn open(self) -> bool;
    fn choose(self, key: &str);
    fn navigate(self, event: web_sys::KeyboardEvent, active: Memo<Option<usize>>);
}

impl AddressSelection for Picker {
    fn open(self) -> bool {
        self.link.ui.menu.get() == Menu::DeviceAddresses
    }

    fn choose(self, key: &str) {
        let available = self.link.endpoints.with_untracked(|rows| {
            rows.iter()
                .any(|row| row.primary().is_some() && row.key() == key)
        });
        if !available {
            return;
        }
        self.link.ui.menu.set(Menu::Closed);
        if self
            .selected
            .with_untracked(|s| s.as_ref().is_some_and(|row| row.key() == key))
        {
            return;
        }
        if self
            .link
            .state
            .with_untracked(|s| s.pairing.status == device::PairStatus::Showing)
        {
            self.link.request(Action::CancelPairing);
        }
        self.choice.set(key.to_owned());
    }

    fn navigate(self, event: web_sys::KeyboardEvent, active: Memo<Option<usize>>) {
        let key = event.key();
        match key.as_str() {
            "Tab" if self.open() => self.link.ui.menu.set(Menu::Closed),
            "Enter" | " " if self.open() => {
                event.prevent_default();
                if let Some(i) = active.get_untracked() {
                    self.choose(&self.link.endpoints.with_untracked(|rows| rows[i].key()));
                }
            }
            "ArrowDown" | "ArrowUp" | "Home" | "End" => {
                event.prevent_default();
                if !self.open() {
                    self.highlighted.set(String::new());
                    self.link.ui.menu.set(Menu::DeviceAddresses);
                    if key.starts_with("Arrow") {
                        return;
                    }
                }
                let current = active.get_untracked();
                self.link.endpoints.with_untracked(|rows| {
                    let mut available = rows
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| row.primary().is_some());
                    let next = match key.as_str() {
                        "Home" => available.next(),
                        "End" => available.next_back(),
                        "ArrowUp" => available.rfind(|(i, _)| Some(*i) < current),
                        _ => available.find(|(i, _)| Some(*i) > current),
                    };
                    if let Some((_, row)) = next {
                        self.highlighted.set(row.key());
                    }
                });
            }
            _ => {}
        }
    }
}

impl Link {
    pub(super) fn address_picker(
        self,
        choice: RwSignal<String>,
        selected: Memo<Option<Endpoint>>,
    ) -> impl IntoView {
        let picker = Picker {
            link: self,
            choice,
            selected,
            highlighted: RwSignal::new(String::new()),
        };
        let trigger = NodeRef::<leptos::html::Button>::new();
        let active = Memo::new(move |_| {
            if !picker.open() {
                return Option::None;
            }
            let key = picker.highlighted.get();
            self.endpoints.with(|rows| {
                rows.iter()
                    .position(|row| row.primary().is_some() && row.key() == key)
                    .or_else(|| {
                        selected.with(|s| rows.iter().position(|row| Some(row) == s.as_ref()))
                    })
            })
        });
        // Near the bottom of a small screen the list can grow as probes finish.
        Effect::new(move |_| {
            if picker.open() {
                self.endpoints.track();
                let index = active.get();
                request_animation_frame(move || {
                    reveal("mesh-address-list");
                    if let Some(i) = index {
                        reveal(&format!("mesh-choice-{i}"));
                    }
                });
            }
        });
        view! {
            <div class="mesh-picker">
                <label id="mesh-address-label" for="mesh-address-trigger">{tr(MeshAddress)}</label>
                <button node_ref=trigger id="mesh-address-trigger" type="button" class="menu-trigger"
                    role="combobox" aria-haspopup="listbox" aria-controls="mesh-address-list"
                    aria-labelledby="mesh-address-label" aria-expanded=move||picker.open().to_string()
                    aria-activedescendant=move||active.get().map(|i|format!("mesh-choice-{i}"))
                    disabled=move||self.endpoints.with(|rows|rows.iter().all(|r|r.scope==Scope::Loopback))
                    on:keydown=move|event|picker.navigate(event,active)
                    on:click=move|_|{
                        if let Some(button)=trigger.get_untracked(){let _=button.focus();}
                        picker.highlighted.set(String::new());
                        self.ui.toggle(Menu::DeviceAddresses)
                    }>
                    <span>{move||selected.with(|row|row.as_ref().map(EndpointLabel::label)
                        .unwrap_or_else(||tr(MeshNoAddress).into()))}</span>
                    {icon("down")}
                </button>
                <div id="mesh-address-list" role="listbox" class="popup" aria-labelledby="mesh-address-label"
                    hidden=move||!picker.open() on:mousedown=move|e|e.prevent_default()>
                    {move||self.endpoints.get().into_iter().enumerate().filter(|(_,row)|row.scope!=Scope::Loopback)
                        .map(|(i,row)|{
                            let key=row.key();
                            let disabled=row.primary().is_none();
                            let chosen=selected.with(|s|s.as_ref()==Some(&row));
                            view!{
                                <div id=format!("mesh-choice-{i}") role="option" aria-selected=chosen.to_string()
                                    aria-disabled=disabled.to_string() class:highlighted=move||active.get()==Some(i)
                                    on:click=move|_|picker.choose(&key)>
                                    <span>{row.label()}</span>
                                    {chosen.then(||icon("check"))}
                                </div>
                            }
                        }).collect_view()}
                </div>
            </div>
        }
    }
}
