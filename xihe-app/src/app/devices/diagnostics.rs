//! Keep observations separate from selectable, authenticated routes.
use super::*;
use xihe_p2p::address::{Diagnostics, Gateway, Nat};

fn mapping(gateway: Gateway, enabled: bool) -> &'static str {
    tr(match gateway {
        _ if !enabled => MeshMapDisabled,
        Gateway::Unknown => MeshMapSearching,
        Gateway::Missing => MeshMappingFailed,
        Gateway::Private => MeshMapPrivate,
        Gateway::Expired => MeshMapExpired,
        Gateway::Mapped => MeshMapActive,
    })
}

fn observed(ip: Option<impl ToString>, d: &Diagnostics) -> String {
    ip.map(|i| i.to_string()).unwrap_or_else(|| {
        tr(if d.checking {
            MeshChecking
        } else if d.checked {
            MeshNotDetected
        } else {
            MeshUnchecked
        })
        .to_owned()
    })
}

impl Link {
    pub(super) fn diagnostics(self) -> impl IntoView {
        self.desktop().then(|| {
            let status = Memo::new(move |_|self.state.with(|s|s.diagnostics.clone()));
            let checking = move ||status.with(|d|d.checking);
            view! {
                <div class="mesh-diagnostics">
                    <div class="mesh-choices">
                        <strong>{tr(MeshDiagnostics)}</strong>
                        <label class="inline">
                            <input type="checkbox" disabled=move||self.pending.get()
                                prop:checked=move||status.with(|d|d.automatic)
                                on:change=move|e|{
                                    let input=event_target::<web_sys::HtmlInputElement>(&e);
                                    let enabled=input.checked();
                                    input.set_checked(!enabled);
                                    self.request(Action::Diagnose{automatic:Some(enabled)})
                                }/>
                            {tr(MeshAutomatic)}
                        </label>
                        <button type="button" disabled=move||self.pending.get()||checking()
                            on:click=move|_|self.request(Action::Diagnose{automatic:Option::None})>
                            {move||tr(if checking(){MeshChecking}else{MeshDetect})}
                        </button>
                    </div>
                    <dl aria-live="polite">
                        <div><dt>{tr(MeshGlobalV4)}</dt><dd>{move||status.with(|d|observed(d.ipv4,d))}</dd></div>
                        <div><dt>{tr(MeshGlobalV6)}</dt><dd>{move||status.with(|d|observed(d.ipv6,d))}</dd></div>
                        <div><dt>"UDP / NAT"</dt><dd>{move||status.with(|d|tr(match d.nat {
                            Nat::Unknown if !d.checked => MeshUnchecked,
                            Nat::Unknown => MeshNatUnknown,
                            Nat::Direct => MeshNatDirect,
                            Nat::Translated => MeshNatTranslated,
                            Nat::Stable => MeshNatStable,
                            Nat::Varies => MeshNatVaries,
                        }))}</dd></div>
                        <div><dt>"UPnP"</dt><dd>{move||self.state.with(|s|mapping(s.diagnostics.gateway,s.hosting.auto_map))}</dd></div>
                    </dl>
                    <details><summary>{tr(MeshIpHelp)}</summary><small>{tr(MeshProbeInfo)}</small></details>
                </div>
            }
        })
    }
}
