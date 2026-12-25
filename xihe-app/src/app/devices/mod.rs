//! Device controls remain usable without a model on this device.
mod compose;
mod inbox;
mod pairing;
use super::*;
use crate::shared::Request;
use TextKey::*;
use device::{Action, Content, Devices, Item, Kind, Phase};
use wasm_bindgen_futures::JsFuture;

#[derive(Clone, Copy)]
struct Link {
    ui: Ui,
    state: RwSignal<Devices>,
    pending: RwSignal<bool>,
}

impl device::PathKind {
    fn label(self) -> String {
        match self {
            Self::LanQuic => format!("{} · QUIC", tr(MeshLan)),
            Self::LanTcp => format!("{} · TCP", tr(MeshLan)),
            Self::Quic => "QUIC".into(),
            Self::Tcp => "TCP".into(),
            Self::Relay => tr(MeshCircuit).into(),
        }
    }
}

impl Link {
    fn request(self, action: Action) {
        self.update(action, || {});
    }
    fn update(self, action: Action, done: impl FnOnce() + 'static) {
        if self.pending.try_get_untracked() != Some(false) {
            return;
        }
        self.pending.set(true);
        let reading = matches!(action, Action::List);
        spawn_local(async move {
            let response = call::<Devices>(Request::Devices { action }).await;
            if self.pending.try_set(false).is_some() {
                return;
            }
            match response {
                Ok(next) => {
                    if self.state.with_untracked(|s| s != &next) {
                        self.state.set(next);
                    }
                    if !reading {
                        self.ui.error.set(String::new());
                    }
                    done()
                }
                Err(e) => self.ui.error.set(e),
            }
        });
    }
    fn peers(self) -> impl IntoView {
        let name = RwSignal::new(String::new());
        let address = RwSignal::new(String::new());
        let trusted = RwSignal::new(false);
        let alternatives = RwSignal::new(String::new());
        let relay = RwSignal::new(String::new());
        let peers = Memo::new(move |_| self.state.with(|s| s.peers.clone()));
        view! {
            <h3>{move||tr(if peers.with(Vec::is_empty){MeshPairTitle}else{MeshPeers})}</h3>
            {move||peers.get().into_iter().map(|peer|{
                let peer_id=peer.id.clone();
                view!{
                    <div class="mesh-peer"><div>
                      <strong>{peer.name.clone()}</strong>
                      <span class:connected=peer.online>{if peer.online{tr(MeshOnline)}else{tr(MeshOffline)}}</span>
                      {peer.path.map(|path|view!{<small class="device-path">{path.label()}</small>})}
                      <small>{if peer.tasks{tr(MeshTasks)}else{tr(MeshShare)}}</small>
                      <code>{peer.id}</code>
                    </div>
                    <button type="button" on:click=move|_|{
                        name.set(peer.name.clone());address.set(peer.address.clone());
                        trusted.set(peer.tasks);alternatives.set(peer.alternatives.join("\n"));
                        if let Ok(Some(form))=document().query_selector(".mesh-pair") {form.scroll_into_view();}
                    }>{tr(MeshEditPeer)}</button>
                    <button class="remove-peer" on:click=move|_|{
                        if window().confirm_with_message(tr(MeshConfirm)).unwrap_or(false){
                            self.request(Action::Revoke{peer:peer_id.clone()})
                        }
                    }>{tr(MeshRemove)}</button></div>
                }
            }).collect_view()}
            {self.scanner(name,address,trusted,alternatives)}
            <form class="mesh-pair" on:submit=move|e|{
                e.prevent_default();
                let extra=alternatives.get_untracked().lines().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect();
                self.update(Action::Pair{alternatives:extra,name:name.get_untracked(),address:address.get_untracked(),tasks:trusted.get_untracked()},
                    move||{name.set(String::new());address.set(String::new());alternatives.set(String::new());trusted.set(false);})
            }>
                <label>{tr(MeshName)}<input required maxlength=48 prop:value=move||name.get() on:input=move|e|name.set(event_target_value(&e))/></label>
                <label>{tr(MeshOther)}<input required autocomplete="off" placeholder="/ip4/…/tcp/…/p2p/…" prop:value=move||address.get() on:input=move|e|{address.set(event_target_value(&e));trusted.set(false);}/></label>
                <label class="inline"><input type="checkbox" prop:checked=move||trusted.get() on:change=move|e|trusted.set(event_target_checked(&e))/>{tr(MeshTrust)}</label>
                <button class="on" disabled=move||self.pending.get()>{tr(MeshAdd)}</button>
                <details class="mesh-routes" prop:open=move||!alternatives.with(String::is_empty)>
                    <summary>{tr(MeshPaths)}</summary>
                    <textarea aria-label=tr(MeshPaths) rows=3 prop:value=move||alternatives.get()
                        placeholder="/ip4/…/udp/…/quic-v1/p2p/…" on:input=move|e|alternatives.set(event_target_value(&e))></textarea>
                    <small>{tr(MeshPathsHelp)}</small>
                </details>
            </form>
            <details class="mesh-options">
                <summary>{tr(MeshMore)}</summary>
                <label class="inline"><input type="checkbox" prop:checked=move||self.state.with(|s|s.notifications)
                    on:change=move|e|{let input=event_target::<web_sys::HtmlInputElement>(&e);
                        let enabled=input.checked();input.set_checked(!enabled);
                        self.request(Action::Notifications{enabled})
                    }/>{tr(MeshNotice)}</label>
                <small>{tr(MeshNotifyHint)}</small>
                <form on:submit=move|e|{e.prevent_default();self.request(Action::Relay{address:relay.get_untracked().trim().into()})}>
                    <code>{move||self.state.with(|s|s.relay.clone())}</code>
                    <label>{tr(MeshRelay)}<input placeholder="/ip4/…/tcp/…/p2p/…" on:input=move|e|relay.set(event_target_value(&e))/></label>
                    <small>{tr(MeshRelayHint)}</small><button disabled=move||self.pending.get()>{tr(Save)}</button>
                </form>
            </details>
        }
    }

    fn addresses(self) -> impl IntoView {
        let addresses = Memo::new(move |_| self.state.with(|s| s.addresses.clone()));
        let choice = RwSignal::new(String::new());
        let copied = RwSignal::new(false);
        let current = move || {
            let list = addresses.get();
            let chosen = choice.get();
            if list.contains(&chosen) {
                chosen
            } else {
                list.first().cloned().unwrap_or_default()
            }
        };
        view! {
            <div class="mesh-address">
                <label>{tr(MeshAddress)}
                    <select prop:value=current on:change=move|e|{choice.set(event_target_value(&e));copied.set(false)}>
                    {move||addresses.get().into_iter().map(|a|{
                        let visible=a.split("/p2p/").next().unwrap_or_default().to_owned();
                        let extra=if a.contains("p2p-circuit"){" · Relay"}else{""};
                        view!{<option value=a>{visible}{extra}</option>}
                    }).collect_view()}
                    </select>
                </label>
                <button disabled=move||current().is_empty() on:click=move|_|{
                    let value=current();
                    spawn_local(async move {
                        if JsFuture::from(window().navigator().clipboard().write_text(&value)).await.is_ok(){
                            copied.try_set(true);
                            TimeoutFuture::new(1800).await;copied.try_set(false);
                        }else{self.ui.error.set(tr(MeshAddress).into());}
                    });
                }>{move||tr(if copied.get(){MeshCopied}else{MeshCopy})}</button>
            </div>
            <code class="device-id">{current}</code>
            {self.pairing_code(Memo::new(move |_| current()))}
        }
    }
}

#[component]
pub(super) fn DevicesPage(ui: Ui) -> impl IntoView {
    let link = Link {
        ui,
        state: RwSignal::new(Devices::default()),
        pending: RwSignal::new(false),
    };
    let enabled = Memo::new(move |_| link.state.with(|s| s.enabled));
    link.request(Action::List);
    spawn_local(async move {
        while link.pending.try_get_untracked().is_some() {
            TimeoutFuture::new(2200).await;
            if ui.page.try_get_untracked() != Some(Route::Devices) {
                return;
            }
            if link.pending.try_get_untracked() != Some(false) {
                continue;
            }
            let version = link.state.with_untracked(|s| s.version.clone());
            let request = Request::Devices {
                action: Action::Changes {
                    version: version.clone(),
                },
            };
            let response = call::<Option<Devices>>(request).await;
            if link.pending.try_get_untracked() == Some(false)
                && link.state.with_untracked(|s| s.version == version)
            {
                match response {
                    Ok(Some(next)) => link.state.set(next),
                    Err(e) => link.ui.error.set(e),
                    _ => {}
                }
            }
        }
    });
    view! {
      <section class="scroll center devices-page">
      <div class="content">
        <div class="desk-top">
          <div><h2>{tr(DeviceHub)}</h2>
            <p>{move||if enabled.get(){
               format!("{}  /  {}",ui.current().display_name(),
                   ui.model().map(|m|m.name).unwrap_or_else(||tr(NoModelSelected).into()))
            }else{tr(MeshIntro).to_owned()}}</p>
          </div>
          <button class="refresh" aria-label=tr(Refresh) disabled=move||link.pending.get()
              on:click=move|_|link.request(Action::List)>{icon("refresh")}<span>{tr(Refresh)}</span></button>
        </div>
      <div class="mesh">
        <div class="desk-line" class:mesh-start=move||!enabled.get()>
          <Show when=move||!enabled.get()>
            <svg class="device-intro" viewBox="0 0 344 146" fill="none" stroke="currentColor"
                stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <ellipse cx="170" cy="72" rx="163" ry="60" stroke-dasharray="1 7" opacity=".35"/>
              <g fill="var(--bar)">
                <rect x="35" y="35" width="126" height="80" rx="7"/>
                <path d="M24 111h148l-5 6q-3 3-9 3H37q-6 0-9-3z"/>
                <rect x="250" y="23" width="55" height="98" rx="10"/>
              </g>
              <path d="M89 114h18m164-84h13m-12 84h11"/>
              <g stroke="var(--lit)">
                <path d="M180 65h53l-7-7m6 24h-52l7 7"/>
                <path d="M267 71l7 7 14-16" stroke-width="3"/>
              </g>
              <image href="public/mark.svg" x="78" y="53" width="40" height="40"/>
            </svg>
          </Show>
          <div><h3>{move||enabled.get().then(||icon("devices"))}{tr(MeshTitle)}</h3><p>{tr(MeshInfo)}</p></div>
          <button class:on=move||!enabled.get() disabled=move||link.pending.get() on:click=move|_|{
              let on=enabled.get_untracked();
              if !on || window().confirm_with_message(tr(MeshStopHint)).unwrap_or(false){
                  link.request(Action::Enable{enabled:!on})
              }
          }>{move||tr(if enabled.get(){MeshDisable}else{MeshEnable})}</button>
          <Show when=move||!enabled.get()><small>{tr(MeshPrivate)}</small></Show>
        </div>
        <div class="mesh-error">{move||link.state.with(|s|i18n::message(&s.issue))}</div>
        <Show when=move||enabled.get()>
          <section>{link.addresses()}{link.peers()}</section>
          <Show when=move||link.state.with(|s|!s.peers.is_empty())>
            {link.composer()}{link.inbox()}
          </Show>
        </Show>
      </div>
      </div>
      </section>
    }
}
