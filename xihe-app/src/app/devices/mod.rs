//! Device controls remain usable without a model on this device.
mod addresses;
mod compose;
mod diagnostics;
mod hosting;
mod inbox;
mod manage;
mod pairing;
use super::*;
use crate::shared::Request;
use TextKey::*;
use device::{Action, Content, Devices, Item, Kind, PairStatus, Phase};
use manage::PairForm;
pub(super) use pairing::render_qr;
use wasm_bindgen_futures::JsFuture;
use xihe_p2p::{address::Scope, endpoints::Endpoint};

#[derive(Clone, Copy)]
struct Link {
    ui: Ui,
    state: RwSignal<Devices>,
    endpoints: Memo<Vec<Endpoint>>,
    pending: RwSignal<bool>,
}

trait PathLabel {
    fn label(self) -> String;
}
trait KindLabel {
    fn label(&self) -> &'static str;
}

impl PathLabel for device::PathKind {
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
    fn agent_label(self) -> String {
        format!(
            "{} / {}",
            self.ui.current().display_name(),
            self.ui
                .model()
                .map(|m| m.name)
                .unwrap_or_else(|| tr(NoModelSelected).into())
        )
    }

    fn enabled_label(self) -> impl IntoView {
        // The host retains the result for retries. Only announce a new pairing once.
        let status = Memo::new(move |_| self.state.with(|s| s.pairing.status));
        let paired = RwSignal::new(false);
        Effect::new(move |previous: Option<PairStatus>| {
            let next = status.get();
            let approved = next == PairStatus::Approved
                && matches!(
                    previous,
                    Some(PairStatus::Waiting | PairStatus::Connecting | PairStatus::Confirm)
                );
            paired.set(approved);
            if approved {
                leptos::task::spawn_local_scoped_with_cancellation(async move {
                    TimeoutFuture::new(3500).await;
                    paired.try_set(false);
                });
            }
            next
        });
        view! {
            <span class="mesh-enabled" role="status">
                {move||tr(if paired.get() && self.state.with(|s|!s.peers.is_empty()){MeshPaired}else{MeshEnabled})}
            </span>
        }
    }

    fn connected(self) -> impl IntoView {
        let local = self.local_address();
        let form = PairForm::new();
        let empty = Memo::new(move |_| self.state.with(|s| s.peers.is_empty()));
        let busy = Memo::new(move |_| {
            self.state.with(|s| {
                matches!(
                    s.pairing.status,
                    PairStatus::Confirm | PairStatus::Connecting | PairStatus::Waiting
                )
            })
        });
        let showing =
            Memo::new(move |_| self.state.with(|s| s.pairing.status == PairStatus::Showing));
        let desktop = self.desktop();
        view! {
            <div class="mesh-connect" class:mesh-first=move||empty.get()>
                <Show when=move||empty.get() && !busy.get() && !showing.get() && !form.open.get()>
                    {illustration()}
                    <h3>{tr(MeshPairTitle)}</h3>
                    <p>{tr(if desktop{MeshInfo}else{MeshScanInfo})}</p>
                </Show>
                <div class="mesh-actions" hidden=move||busy.get()>
                    <Show when=move||!empty.get()><h3>{tr(MeshPeers)}</h3></Show>
                    {desktop.then(||self.pairing_code(local.primary,local.selected))}
                    {self.scanner(form)}
                    <button type="button" class="mesh-manual-toggle" hidden=move||showing.get() aria-controls="mesh-manual"
                        aria-expanded=move||form.open.get().to_string()
                        on:click=move|_|{
                            if form.open.get_untracked(){form.clear()}else{form.open.set(true)}
                        }>{move||tr(if form.open.get(){MeshCancel}else{MeshManual})}</button>
                </div>
                <Show when=move||desktop && !busy.get() && local.primary.with(String::is_empty)>
                    <small>{tr(MeshNoAddress)}</small>
                </Show>
                {self.pairing_status()}
                <div id="mesh-manual" hidden=move||!form.open.get() || busy.get()>
                    {self.manual(form)}
                    {(!desktop).then(||self.pairing_code(local.primary,local.selected))}
                </div>
                {self.peers(form)}
            </div>
            <Show when=move||!empty.get()>
                {self.approvals()}
                {self.composer()}
                {self.inbox()}
            </Show>
            {self.settings(local)}
        }
    }
}

fn illustration() -> impl IntoView {
    view! {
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
    }
}

#[component]
pub(super) fn DevicesPage(ui: Ui) -> impl IntoView {
    let state = RwSignal::new(Devices::default());
    let link = Link {
        ui,
        state,
        endpoints: Memo::new(move |_| state.with(Devices::endpoints)),
        pending: RwSignal::new(false),
    };
    let enabled = Memo::new(move |_| link.state.with(|s| s.enabled));
    link.request(Action::List);
    // Start the first foreground check as soon as the page has an active node.
    // A new enable/disable transition cancels the previous sleeping poll.
    Effect::new(move |_| {
        let mut first = enabled.get();
        leptos::task::spawn_local_scoped_with_cancellation(async move {
            while link.pending.try_get_untracked().is_some() {
                let delay = link.state.with_untracked(|s| {
                    if s.diagnostics.checking || (s.enabled && s.addresses.is_empty()) {
                        300
                    } else if matches!(
                        s.pairing.status,
                        PairStatus::Showing
                            | PairStatus::Confirm
                            | PairStatus::Connecting
                            | PairStatus::Waiting
                    ) {
                        600
                    } else {
                        2200
                    }
                });
                if !first {
                    TimeoutFuture::new(delay).await;
                }
                first = false;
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
    });
    let jump = move |selector: &str| {
        ui.mobile.set(false);
        if let Ok(Some(node)) = document().query_selector(selector) {
            if node.tag_name() == "DETAILS" {
                let _ = node.set_attribute("open", "");
            }
            node.scroll_into_view();
        }
    };
    view! {
      <sidebar::SectionLinks ui>
        <button on:click=move|_|jump(".devices-page .desk-top")>{icon("devices")}{tr(MeshTitle)}</button>
        <Show when=move||enabled.get()>
            <Show when=move||link.state.with(|s|!s.peers.is_empty())>
                <button on:click=move|_|jump(".mesh-peer")>{icon("computer")}{tr(MeshPeers)}</button>
                <button on:click=move|_|jump(".mesh-send")>{icon("up")}{tr(MeshSend)}</button>
            </Show>
            <button on:click=move|_|jump(".mesh-options")>{icon("tune")}{tr(MeshMore)}</button>
        </Show>
      </sidebar::SectionLinks>
      <section class="scroll center devices-page">
      <div class="content">
        <div class="desk-top">
          <h2>{tr(DeviceHub)}</h2>
          <Show when=move||enabled.get()>
            {link.enabled_label()}
          </Show>
          <button class="refresh" aria-label=tr(Refresh) title=tr(Refresh) disabled=move||link.pending.get()
              on:click=move|_|link.request(Action::List)>{icon("refresh")}</button>
        </div>
        <div class="mesh">
          <div class="mesh-error" role="alert">{move||link.state.with(|s|i18n::message(&s.issue))}</div>
          <Show when=move||!enabled.get()>
            <div class="desk-line mesh-start">
              {illustration()}
              <div><h3>{tr(MeshTitle)}</h3><p>{tr(MeshIntro)}</p></div>
              <button class="on" disabled=move||link.pending.get()
                  on:click=move|_|link.request(Action::Enable{enabled:true})>{tr(MeshEnable)}</button>
              <small>{tr(MeshPrivate)}</small>
            </div>
          </Show>
          <Show when=move||enabled.get()>{link.connected()}</Show>
        </div>
      </div>
      </section>
    }
}
