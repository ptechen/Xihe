use super::*;
fn approval_menu(
    ui: Ui,
    waiting: RwSignal<bool>,
    allow: impl Fn(bool) + Copy + 'static,
) -> impl IntoView {
    let trigger = NodeRef::<leptos::html::Button>::new();
    let once = NodeRef::<leptos::html::Button>::new();
    let same = NodeRef::<leptos::html::Button>::new();
    let opened = move || ui.menu.get() == Menu::Approval;
    let close = move || {
        if ui.menu.try_get_untracked() == Some(Menu::Approval) {
            ui.menu.set(Menu::Closed);
        }
    };
    // A timed-out or cancelled request must not leave the next prompt open.
    on_cleanup(close);
    let focus = |button: NodeRef<leptos::html::Button>| {
        if let Some(el) = button.get_untracked() {
            let _ = el.focus();
        }
    };
    let open = move |last: bool| {
        ui.menu.set(Menu::Approval);
        request_animation_frame(move || {
            if ui.menu.try_get_untracked() == Some(Menu::Approval) {
                reveal("approval-options");
                focus(if last { same } else { once });
            }
        });
    };
    let navigate = move |event: web_sys::KeyboardEvent, next: Option<_>| {
        match event.key().as_str() {
            "ArrowDown" | "ArrowUp" => match next {
                Some(button) => focus(button),
                None => open(event.key() == "ArrowUp"),
            },
            "Home" if opened() => focus(once),
            "End" if opened() => focus(same),
            "Escape" | "Tab" if opened() => {
                close();
                focus(trigger);
                if event.key() == "Tab" {
                    return;
                }
            }
            _ => return,
        }
        event.prevent_default();
    };
    view! {
        <button class="menu-trigger allow" node_ref=trigger disabled=move||waiting.get()
            aria-haspopup="menu" aria-controls="approval-options" aria-expanded=move||opened().to_string()
            on:keydown=move|e|navigate(e,None)
            on:click=move|_|if opened(){close()}else{open(false)}>
            {tr(TextKey::Allow)}{icon("down")}
        </button>
        <div class="popup approval-options" id="approval-options" role="menu"
            aria-label=tr(TextKey::Allow) hidden=move||!opened()>
            <button role="menuitem" tabindex="-1" node_ref=once on:keydown=move|e|navigate(e,Some(same))
                on:click=move|_|{close();allow(false)}>{icon("check")}{tr(TextKey::AllowOnce)}</button>
            <button role="menuitem" tabindex="-1" node_ref=same on:keydown=move|e|navigate(e,Some(once))
                on:click=move|_|{close();allow(true)}>{icon("refresh")}{tr(TextKey::AllowSame)}</button>
        </div>
    }
}

pub(super) fn approval(ui: Ui, request: ToolApproval) -> impl IntoView {
    let waiting = RwSignal::new(false);
    let hint = match request.remember_scope {
        None => TextKey::ApprovalTimeoutHint,
        Some(ApprovalScope::AgentCreation) => TextKey::RememberAgentCreationHint,
        Some(ApprovalScope::FileRoot) => TextKey::RememberRootHint,
        Some(ApprovalScope::FilePath) => TextKey::RememberPathHint,
        Some(ApprovalScope::Tool) => TextKey::RememberApprovalHint,
        Some(ApprovalScope::Script) => TextKey::RememberScriptHint,
    };
    let id = StoredValue::new(request.id);
    let room = StoredValue::new(ui.session.room.get_untracked());
    let decide = move |allow, remember| {
        if waiting.get_untracked() {
            return;
        }
        waiting.set(true);
        let request = Request::DecideMcp {
            room: room.get_value(),
            id: id.get_value(),
            allow,
            remember,
        };
        spawn_local(async move {
            if let Err(e) = call::<()>(request).await {
                ui.error.set(e);
                waiting.try_set(false);
            }
        });
    };
    let allow = if request.remember_scope.is_some() {
        approval_menu(ui, waiting, move |remember| decide(true, remember)).into_any()
    } else {
        view! {
            <button class="allow" disabled=move||waiting.get() on:click=move|_|decide(true, false)>{tr(TextKey::AllowOnce)}</button>
        }.into_any()
    };
    view! {
        <section class="notice mcp-approval"><b>{tr(FormatKey::AllowTool(&request.name))}</b>
            <pre>{request.arguments}</pre>
            <small>{tr(hint)}</small>
            <div class="mcp-actions">
                <button disabled=move||waiting.get() on:click=move|_|decide(false, false)>{tr(TextKey::Deny)}</button>
                {allow}
            </div>
        </section>
    }
}
