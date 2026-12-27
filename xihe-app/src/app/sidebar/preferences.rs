use super::*;
use std::collections::{BTreeMap, BTreeSet};

const KEY: &str = "xihe.sidebar";
const MIN: i32 = 181;
const DEFAULT: i32 = 216;
const MAX: i32 = 300;

#[derive(serde::Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub width: i32,
    pub show_time: bool,
    pub pinned: BTreeSet<String>,
    pub names: BTreeMap<String, String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            width: DEFAULT,
            show_time: true,
            pinned: BTreeSet::new(),
            names: BTreeMap::new(),
        }
    }
}

impl Preferences {
    pub fn load() -> Self {
        let mut prefs: Self = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|store| store.get_item(KEY).ok().flatten())
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        prefs.width = prefs.width.clamp(MIN, MAX);
        prefs
    }

    fn save(&self) {
        if let Ok(Some(store)) = window().local_storage()
            && let Ok(json) = serde_json::to_string(self)
        {
            let _ = store.set_item(KEY, &json);
        }
    }

    pub fn prune(&mut self, rooms: &[Room]) {
        if self.pinned.is_empty() && self.names.is_empty() {
            return;
        }
        let ids: BTreeSet<_> = rooms.iter().map(|r| &r.id).collect();
        let before = self.pinned.len() + self.names.len();
        self.pinned.retain(|id| ids.contains(id));
        self.names.retain(|id, _| ids.contains(id));
        if before != self.pinned.len() + self.names.len() {
            self.save();
        }
    }
}

pub(super) trait SidebarPreferences {
    fn change(self, update: impl FnOnce(&mut Preferences));
    fn reset_width(self);
}

impl SidebarPreferences for RwSignal<Preferences> {
    fn change(self, update: impl FnOnce(&mut Preferences)) {
        self.update(|p| {
            update(p);
            p.save();
        });
    }

    fn reset_width(self) {
        self.change(|p| p.width = DEFAULT);
    }
}

#[component]
pub(super) fn Divider(
    prefs: RwSignal<Preferences>,
    drag_width: RwSignal<Option<i32>>,
) -> impl IntoView {
    let drag = StoredValue::new(None::<(i32, i32, i32)>);
    let width = move || drag_width.get().unwrap_or_else(|| prefs.with(|p| p.width));
    view! {
        <div class="side-divider" role="separator" aria-orientation="vertical" tabindex="0"
            aria-label=tr(TextKey::SidebarWidth) aria-valuemin=MIN aria-valuemax=MAX aria-valuenow=width
            on:pointerdown=move|e| {
                if e.button()!=0 || !e.is_primary() {return}
                if let Some(node)=e.current_target().and_then(|n|n.dyn_into::<web_sys::Element>().ok())
                    && node.set_pointer_capture(e.pointer_id()).is_ok() {
                    drag.set_value(Some((e.pointer_id(),e.client_x(),prefs.with_untracked(|p|p.width))));
                }
            }
            on:pointermove=move|e| {
                if let Some((id,x,start))=drag.get_value() && id==e.pointer_id() {
                    drag_width.set(Some((start+e.client_x()-x).clamp(MIN,MAX)));
                }
            }
            on:lostpointercapture=move|_| {
                drag.set_value(None);
                if let Some(value) = drag_width.get_untracked() {
                    prefs.change(|p|p.width=value);
                    drag_width.set(None);
                }
            }
            on:dblclick=move|_|prefs.reset_width()
            on:keydown=move|e| {
                let w=prefs.with_untracked(|p|p.width);
                let next=match e.key().as_str(){
                    "ArrowLeft"=>w-8,"ArrowRight"=>w+8,"Home"=>MIN,"End"=>MAX,"Enter"=>DEFAULT,_=>return
                };
                e.prevent_default();
                prefs.change(|p|p.width=next.clamp(MIN,MAX));
            }
        ></div>
    }
}
