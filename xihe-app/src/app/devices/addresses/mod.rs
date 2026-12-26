//! Select a destination once. Retain the full transport addresses for diagnostics and copying.
mod picker;
use super::*;
use xihe_p2p::endpoints::Listener;

trait EndpointLabel {
    fn kind(&self) -> TextKey;
    fn label(&self) -> String;
    fn status(&self, listener: &Listener) -> TextKey;
}

impl EndpointLabel for Endpoint {
    fn kind(&self) -> TextKey {
        match self.scope {
            Scope::Local => MeshLocalNet,
            Scope::PublicV4 => MeshGlobalV4,
            Scope::PublicV6 => MeshGlobalV6,
            Scope::Loopback => MeshLoopback,
            Scope::Relay => MeshCircuit,
        }
    }

    fn label(&self) -> String {
        let mut label = format!("{} · {}", tr(self.kind()), self.socket);
        if matches!(self.scope, Scope::PublicV4 | Scope::PublicV6) {
            let status = if self.listeners.iter().all(|l| l.available) {
                MeshConfirmed
            } else if self.primary().is_some() {
                MeshPartial
            } else if self.listeners.iter().all(|l| l.failed) {
                MeshUnreachable
            } else {
                MeshUnverified
            };
            label.push_str(" · ");
            label.push_str(tr(status));
        }
        label
    }

    fn status(&self, listener: &Listener) -> TextKey {
        match self.scope {
            Scope::Loopback => MeshLoopback,
            Scope::Local => MeshListening,
            Scope::Relay => MeshRelayReady,
            _ if listener.available => MeshConfirmed,
            _ if listener.failed => MeshUnreachable,
            _ => MeshUnverified,
        }
    }
}

fn protocol(listener: &Listener) -> &'static str {
    if listener.quic { "QUIC (UDP)" } else { "TCP" }
}

fn open_settings() {
    if let Ok(Some(options)) = document().query_selector(".mesh-options") {
        let _ = options.set_attribute("open", "");
        if let Ok(Some(network)) = options.query_selector(".mesh-network") {
            let _ = network.set_attribute("open", "");
        }
        if let Ok(Some(form)) = options.query_selector(".mesh-hosting") {
            form.scroll_into_view();
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct LocalAddress {
    choice: RwSignal<String>,
    pub(super) selected: Memo<Option<Endpoint>>,
    pub(super) primary: Memo<String>,
}

impl Link {
    fn copy_button(self, value: Signal<String>) -> impl IntoView {
        let copied = RwSignal::new(String::new());
        let done = move || copied.with(|v| !v.is_empty() && v == &value.get());
        let label = move || tr(if done() { MeshCopied } else { MeshCopy });
        view! {
            <button type="button" class="mesh-copy" aria-label=label title=label disabled=move||value.with(String::is_empty) on:click=move|_|{
                let text=value.get_untracked();
                spawn_local(async move {
                    if JsFuture::from(window().navigator().clipboard().write_text(&text)).await.is_ok(){
                        copied.try_set(text);
                        TimeoutFuture::new(1800).await;
                        copied.try_set(String::new());
                    }else{self.ui.error.set(tr(MeshAddress).into());}
                });
            }><span>{label}</span>{move||icon(if done(){"check"}else{"copy"})}</button>
        }
    }

    fn transports(self, endpoint: Endpoint) -> impl IntoView {
        let mut rows = Vec::new();
        for listener in &endpoint.listeners {
            let primary = endpoint.primary() == Some(listener.address.as_str());
            let status = endpoint.status(listener);
            let value = Signal::stored(listener.address.clone());
            let copy = listener.available || endpoint.scope == Scope::Loopback;
            rows.push(view! {
                <div class="mesh-transport">
                    <div>
                        <strong>{protocol(listener)}</strong>
                        <span class:connected=listener.verified>{tr(status)}</span>
                        {listener.mapped.then_some(" · UPnP")}
                        <code class:device-id=primary>{listener.address.clone()}</code>
                    </div>
                    {copy.then(||self.copy_button(value))}
                </div>
            });
        }
        rows.collect_view()
    }

    pub(super) fn loopback_settings(self) -> impl IntoView {
        let local = Memo::new(move |_| {
            self.endpoints.with(|rows| {
                rows.iter()
                    .filter(|row| row.scope == Scope::Loopback)
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });
        view! {
            <Show when=move||!local.with(Vec::is_empty)>
                <details class="mesh-advanced">
                    <summary>{tr(MeshAdvanced)}</summary>
                    <small>{tr(MeshLocalOnly)}</small>
                    {move||local.get().into_iter().map(|row|view!{
                        <h4>{row.socket.to_string()}</h4>
                        {self.transports(row)}
                    }).collect_view()}
                </details>
            </Show>
        }
    }

    fn connection_details(self, selected: Memo<Option<Endpoint>>) -> impl IntoView {
        let active = Memo::new(move |_| {
            self.state.with(|s| {
                s.peers
                    .iter()
                    .filter(|p| p.online)
                    .filter_map(|p| p.path.map(|path| (p.name.clone(), path.label())))
                    .collect::<Vec<_>>()
            })
        });
        view! {
            <details class="mesh-connection">
                <summary>{tr(MeshConnectionDetails)}</summary>
                <Show when=move||!active.with(Vec::is_empty)>
                    <h4>{tr(MeshCurrentPath)}</h4>
                    {move||active.get().into_iter().map(|(name,path)|view!{
                        <div class="mesh-active-path"><span>{name}</span><span class="connected">{path}</span></div>
                    }).collect_view()}
                </Show>
                {move||selected.get().map(|row|{
                    let dual=row.listeners.iter().filter(|l|l.available).count()>1;
                    view!{
                        <h4>{row.label()}</h4>
                        {dual.then(||view!{<small>{tr(MeshSmartDial)}</small>})}
                        {self.transports(row)}
                    }
                })}
                {self.public_ports(selected)}
                {self.reachability(selected)}
            </details>
        }
    }

    fn public_ports(self, selected: Memo<Option<Endpoint>>) -> impl IntoView {
        let public = Memo::new(move |_| {
            self.endpoints.with(|rows| {
                rows.iter()
                    .filter(|r| matches!(r.scope, Scope::PublicV4 | Scope::PublicV6))
                    .filter(|r| selected.with(|current| current.as_ref() != Some(*r)))
                    .cloned()
                    .collect::<Vec<_>>()
            })
        });
        let desktop = self.desktop();
        view! {
            <div class="mesh-public" aria-live="polite">
                {move||public.get().into_iter().map(|row|{
                    let results=row.listeners.iter().map(|listener|{
                        let status=row.status(listener);
                        view!{<span class:connected=listener.verified>{protocol(listener)}" · "{tr(status)}</span>}
                    }).collect_view();
                    view! {
                        <div class="mesh-choices mesh-ports">
                            <span>{tr(row.kind())}" "{row.socket.to_string()}</span>
                            {results}
                            {desktop.then(||view!{<button type="button" on:click=move|_|open_settings()>{tr(MeshMore)}</button>})}
                        </div>
                    }
                }).collect_view()}
            </div>
        }
    }

    fn reachability(self, selected: Memo<Option<Endpoint>>) -> impl IntoView {
        let desktop = self.desktop();
        view! {
            <small class="mesh-reachability">{move||{
                match selected.with(|row|row.as_ref().map(|r|r.scope)){
                    Some(Scope::Relay)=>return tr(MeshRelayReady),
                    Some(Scope::PublicV4|Scope::PublicV6)=>return tr(MeshVerified),
                    _ if !desktop=>return "",
                    _=>{}
                }
                self.endpoints.with(|rows|{
                    if rows.iter().any(|row|row.primary().is_some() && row.scope!=Scope::Local) {return "";}
                    if rows.iter().any(|row|row.listeners.iter().any(|l|l.failed)) {return tr(MeshFailedHint);}
                    if rows.iter().any(|row|matches!(row.scope,Scope::PublicV4|Scope::PublicV6)) {return tr(MeshCallbackHint);}
                    tr(MeshRemoteHint)
                })
            }}</small>
        }
    }

    pub(super) fn local_address(self) -> LocalAddress {
        let choice = RwSignal::new(String::new());
        let selected = Memo::new(move |_| {
            self.endpoints.with(|rows| {
                let key = choice.get();
                let mut available = rows.iter().filter(|r| r.primary().is_some());
                available
                    .clone()
                    .find(|r| r.key() == key)
                    .or_else(|| available.next())
                    .cloned()
            })
        });
        let primary = Memo::new(move |_| {
            selected.with(|row| {
                row.as_ref()
                    .and_then(Endpoint::primary)
                    .unwrap_or_default()
                    .to_owned()
            })
        });
        LocalAddress {
            choice,
            selected,
            primary,
        }
    }

    pub(super) fn settings(self, local: LocalAddress) -> impl IntoView {
        let LocalAddress {
            choice,
            selected,
            primary,
        } = local;
        let relay = RwSignal::new(String::new());
        view! {
            <details class="mesh-options mesh-panel">
                <summary>{icon("tune")}{tr(MeshMore)}{icon("down")}</summary>
                <div class="mesh-address mesh-local-address">
                    {self.address_picker(choice, selected)}
                    {self.copy_button(primary.into())}
                </div>
                {self.connection_details(selected)}
                <details class="mesh-network">
                    <summary>{tr(MeshNetwork)}</summary>
                    {self.diagnostics()}
                    <button type="button" on:click=move|_|{
                        let destination=self.endpoints.with_untracked(|rows|rows.iter().find(|r|matches!(r.scope,Scope::PublicV4|Scope::PublicV6|Scope::Relay)&&r.primary().is_some()).map(Endpoint::key));
                        if let Some(key)=destination{choice.set(key);self.ui.error.set(String::new())}
                        else{self.ui.error.set(tr(NoCrossNet).into())}
                    }>{tr(CrossNet)}</button>
                {self.hosting()}
                <form on:submit=move|e|{e.prevent_default();self.request(Action::Relay{address:relay.get_untracked().trim().into()})}>
                    <code>{move||self.state.with(|s|s.relay.clone())}</code>
                    <small>{move||self.state.with(|s| if s.relay.is_empty(){""}
                        else if s.addresses.iter().any(|a|a.contains("p2p-circuit")){tr(MeshRelayReady)}
                        else {tr(MeshRelayPending)})}</small>
                    <label>{tr(MeshRelay)}<input placeholder="/ip4/…/tcp/…/p2p/…" on:input=move|e|relay.set(event_target_value(&e))/></label>
                    <small>{tr(MeshRelayHint)}</small><button disabled=move||self.pending.get()>{tr(Save)}</button>
                </form>
                </details>
                {self.loopback_settings()}
                <div class="mesh-notice">
                <label class="inline"><input type="checkbox" prop:checked=move||self.state.with(|s|s.notifications)
                    on:change=move|e|{let input=event_target::<web_sys::HtmlInputElement>(&e);
                        let enabled=input.checked();input.set_checked(!enabled);
                        self.request(Action::Notifications{enabled})
                    }/>{tr(MeshNotice)}</label>
                <small>{tr(MeshNotifyHint)}</small>
                </div>
                <button type="button" class="mesh-stop" disabled=move||self.pending.get() on:click=move|_|{
                    if window().confirm_with_message(tr(MeshStopHint)).unwrap_or(false) {
                        self.request(Action::Enable{enabled:false})
                    }
                }>{tr(MeshDisable)}</button>
            </details>
        }
    }
}
