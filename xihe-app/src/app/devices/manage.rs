//! Editing and legacy QR scans share a form. Desktop invites bypass it.
use super::*;
use device::Peer;

#[derive(Clone, Copy)]
pub(super) struct PairForm {
    pub(super) open: RwSignal<bool>,
    editing: RwSignal<bool>,
    name: RwSignal<String>,
    address: RwSignal<String>,
    trusted: RwSignal<bool>,
    alternatives: RwSignal<String>,
    scanned: RwSignal<Option<Peer>>,
}

impl PairForm {
    pub(super) fn new() -> Self {
        Self {
            open: RwSignal::new(false),
            editing: RwSignal::new(false),
            name: RwSignal::new(String::new()),
            address: RwSignal::new(String::new()),
            trusted: RwSignal::new(false),
            alternatives: RwSignal::new(String::new()),
            scanned: RwSignal::new(Option::None),
        }
    }

    pub(super) fn clear(self) {
        self.open.set(false);
        self.editing.set(false);
        self.scanned.set(Option::None);
        self.name.set(String::new());
        self.address.set(String::new());
        self.trusted.set(false);
        self.alternatives.set(String::new());
    }

    pub(super) fn fill(self, peer: Peer, editing: bool) {
        self.name.set(peer.name.clone());
        self.address.set(peer.address.clone());
        self.trusted.set(editing && peer.tasks);
        self.alternatives.set(peer.alternatives.join("\n"));
        self.scanned.set((!editing).then_some(peer));
        self.editing.set(editing);
        self.open.set(true);
        request_animation_frame(|| reveal("mesh-manual"));
    }
}

impl Link {
    pub(super) fn peers(self, form: PairForm) -> impl IntoView {
        let peers = Memo::new(move |_| self.state.with(|s| s.peers.clone()));
        view! {
            {move||peers.get().into_iter().map(|peer|{
                let id=peer.id.clone();
                let edit=peer.clone();
                let target=id.clone();
                let status=RwSignal::new(String::new());
                let testing=RwSignal::new(false);
                let route=format!("device:{}",peer.id);
                let grant=peer.tasks.then(||self.ui.grant_button(route));
                view!{
                    <details class="mesh-peer">
                        <summary>{icon("devices")}<strong>{peer.name}</strong>
                            <span class:connected=peer.online>{tr(if peer.online{MeshOnline}else{MeshOffline})}</span>
                            {icon("down")}
                        </summary>
                        <div class="mesh-peer-info">
                            <div>
                                {peer.path.map(|path|view!{<small class="device-path">{path.label()}</small>})}
                                <small>{tr(if peer.tasks{MeshTasks}else{MeshShare})}</small>
                                <code>{peer.id}</code>
                            </div>
                            {grant}
                            <button type="button" disabled=move||testing.get() on:click=move|_|{
                                let peer=target.clone(); testing.set(true);status.set(String::new());
                                spawn_local(async move{
                                    let result=call::<()>(Request::TestPush{peer}).await;
                                    status.try_set(result.map(|_|tr(PushSent).to_owned()).unwrap_or_else(|e|i18n::message(&e)));
                                    testing.try_set(false);
                                })
                            }>{tr(TestPush)}</button>
                            <small>{move||status.get()}</small>
                            <button type="button" on:click=move|_|form.fill(edit.clone(),true)>{tr(MeshEditPeer)}</button>
                            <button type="button" class="remove-peer" on:click=move|_|{
                                if window().confirm_with_message(tr(MeshConfirm)).unwrap_or(false){
                                    self.request(Action::Revoke{peer:id.clone()})
                                }
                            }>{tr(MeshRemove)}</button>
                        </div>
                    </details>
                }
            }).collect_view()}
        }
    }

    pub(super) fn manual(self, form: PairForm) -> impl IntoView {
        let PairForm {
            name,
            address,
            trusted,
            alternatives,
            ..
        } = form;
        view! {
            <h3>{move||tr(if form.editing.get(){MeshEditPeer}else{MeshManual})}</h3>
            {move||form.scanned.get().filter(|p|p.address==address.get()).map(|p|view!{
                <div class="mesh-preview"><small>{tr(MeshVerify)}</small><code>{p.id}</code></div>
            })}
            <form class="mesh-pair"
                on:submit=move|e|{
                e.prevent_default();
                let extra=alternatives.get_untracked().lines().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect();
                self.update(Action::Pair{alternatives:extra,name:name.get_untracked(),address:address.get_untracked(),tasks:trusted.get_untracked()},
                    move||form.clear())
            }>
                <label>{tr(MeshName)}<input required maxlength=48 prop:value=move||name.get() on:input=move|e|name.set(event_target_value(&e))/></label>
                <label>{tr(MeshOther)}<input required autocomplete="off" placeholder="/ip4/…/tcp/…/p2p/…" prop:value=move||address.get() on:input=move|e|{address.set(event_target_value(&e));trusted.set(false);}/></label>
                <label class="inline"><input type="checkbox" prop:checked=move||trusted.get() on:change=move|e|trusted.set(event_target_checked(&e))/>{tr(MeshTrust)}</label>
                <details class="mesh-routes">
                    <summary>{tr(MeshPaths)}</summary>
                    <textarea aria-label=tr(MeshPaths) rows=3 prop:value=move||alternatives.get()
                        placeholder="/ip4/…/udp/…/quic-v1/p2p/…" on:input=move|e|alternatives.set(event_target_value(&e))></textarea>
                    <small>{tr(MeshPathsHelp)}</small>
                </details>
                <button class="on" disabled=move||self.pending.get()>{move||tr(if form.editing.get(){Save}else{MeshAdd})}</button>
            </form>
        }
    }
}
