use super::*;

pub(crate) trait ModeDisplay: Sized {
    const OPTIONS: [Self; 4];
    fn label(self) -> &'static str;
    fn symbol(self) -> &'static str;
    fn hint(self) -> &'static str;
}

impl ModeDisplay for PermissionMode {
    const OPTIONS: [Self; 4] = [Self::Manual, Self::AcceptEdits, Self::Plan, Self::Auto];

    fn label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::AcceptEdits => "Accept edits",
            Self::Plan => "Plan",
            Self::Auto => "Auto",
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::Manual => "tune",
            Self::AcceptEdits => "pen",
            Self::Plan => "rules",
            Self::Auto => "bolt",
        }
    }

    fn hint(self) -> &'static str {
        tr(match self {
            Self::Manual => TextKey::ManualHint,
            Self::AcceptEdits => TextKey::AcceptEditsHint,
            Self::Plan => TextKey::PlanHint,
            Self::Auto => TextKey::AutoHint,
        })
    }
}

impl Ui {
    // Keep a draft choice local to this room. Reopening a conversation restores
    // the last sent mode, including when older turns load asynchronously.
    pub(super) fn permission_mode(self) -> PermissionMode {
        if let Some(mode) = self
            .session
            .live
            .with(|t| t.as_ref().map(|t| t.mode))
            .or_else(|| self.composer.mode.get())
        {
            return mode;
        }
        let room = self.session.room.get();
        self.state.with(|s| {
            s.data
                .rooms
                .iter()
                .find(|r| r.id == room)
                .and_then(Room::last_mode)
                .unwrap_or_default()
        })
    }

    pub(super) fn cycle_mode(self) {
        let current = untrack(|| self.permission_mode());
        let modes = PermissionMode::OPTIONS;
        let index = modes.iter().position(|m| *m == current).unwrap_or_default();
        self.composer
            .mode
            .set(Some(modes[(index + 1) % modes.len()]));
        self.menu.set(Menu::Closed);
    }
}

#[component]
pub(super) fn ModePicker(ui: Ui, text: NodeRef<leptos::html::Textarea>) -> impl IntoView {
    let selected = Memo::new(move |_| ui.permission_mode());
    let locked = move || ui.pending.get() || ui.sending() || ui.busy();
    view! {
        <button class="mode-trigger menu-trigger" disabled=locked
            title=move||format!("{} · Shift+Tab\n{}", tr(TextKey::PermissionMode), selected.get().hint())
            aria-expanded=move||(ui.menu.get()==Menu::Modes).to_string()
            class:active=move||selected.get()!=PermissionMode::Manual
            on:click=move|_|ui.toggle(Menu::Modes)>
            {move||icon(selected.get().symbol())}<span>{move||selected.get().label()}</span>{icon("down")}
        </button>
        <Show when=move||ui.menu.get()==Menu::Modes>
            <div class="popup popover shown" data-cat="modes">
                <p><span>{tr(TextKey::PermissionMode)}</span><kbd>"Shift + Tab"</kbd></p>
                {PermissionMode::OPTIONS.into_iter().map(|mode|view!{
                    <button disabled=locked aria-pressed=move||(selected.get()==mode).to_string()
                        on:click=move|_|{
                            ui.composer.mode.set(Some(mode));
                            ui.menu.set(Menu::Closed);
                            if let Some(input) = text.get_untracked() {
                                let _ = input.focus();
                            }
                        }>
                        {icon(mode.symbol())}
                        <div><span>{mode.label()}</span><small>{mode.hint()}</small></div>
                        {(selected.get_untracked()==mode).then(||icon("check"))}
                    </button>
                }).collect_view()}
            </div>
        </Show>
    }
}

#[test]
fn archived_mode_is_ready_for_submission_before_the_transcript_arrives() {
    Owner::new().with(|| {
        let ui = Ui::new();
        ui.set_room("archived".into(), None);
        ui.state.update(|s| {
            s.archived.push("archived".into());
            s.data.rooms.push(Room {
                id: "archived".into(),
                last_mode: Some(PermissionMode::Plan),
                ..Default::default()
            });
        });
        let selected = || untrack(|| ui.permission_mode());
        assert_eq!(selected(), PermissionMode::Plan);
        ui.composer.mode.set(Some(PermissionMode::AcceptEdits));
        ui.state.update(|s| {
            s.archived.clear();
            let room = &mut s.data.rooms[0];
            room.turns.push(Turn {
                mode: room.last_mode.take().unwrap(),
                ..Default::default()
            });
        });
        assert_eq!(selected(), PermissionMode::AcceptEdits);
        ui.composer.mode.set(None);
        assert_eq!(selected(), PermissionMode::Plan);
        ui.set_room(String::new(), None);
        assert_eq!(selected(), PermissionMode::Manual);
    });
}
