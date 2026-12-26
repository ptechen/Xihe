use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use device::{Invitation, PairStatus, Peer};
use qrcode::{QrCode, render::svg};

fn qr_image(address: String, platform: String, endpoint: &Endpoint) -> Option<String> {
    // Share the other transport on this interface only. Do not disclose unrelated interfaces.
    let alternatives = endpoint
        .listeners
        .iter()
        .filter(|l| l.available && l.address != address && endpoint.scope != Scope::Relay)
        .map(|l| l.address.clone())
        .collect();
    let invite = Invitation {
        token: String::new(),
        alternatives,
        protocol: Invitation::PROTOCOL.into(),
        address,
        platform,
    };
    let bytes = serde_json::to_vec(&invite).ok()?;
    render_qr(bytes)
}

pub(in crate::app) fn render_qr(bytes: impl AsRef<[u8]>) -> Option<String> {
    let image = QrCode::new(bytes)
        .ok()?
        .render::<svg::Color>()
        .min_dimensions(512, 512)
        .build();
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(image)
    ))
}

async fn scanner_command(command: &str, data: serde_json::Value) -> Result<serde_json::Value, ()> {
    let args = data
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|_| ())?;
    let value = invoke(&format!("plugin:barcode-scanner|{command}"), args)
        .await
        .map_err(|_| ())?;
    serde_wasm_bindgen::from_value(value).map_err(|_| ())
}

fn cancel_scan() {
    spawn_local(async {
        let _ = scanner_command("cancel", serde_json::json!({})).await;
    });
}

enum Scanned {
    Legacy(Peer),
    Desktop(String),
}

async fn scan(active: RwSignal<bool>) -> Result<Scanned, TextKey> {
    let permission = scanner_command("request_permissions", serde_json::json!({}))
        .await
        .map_err(|_| MeshPermission)?;
    if permission["camera"] != "granted" || active.try_set(true).is_some() {
        return Err(MeshPermission);
    }
    let result = scanner_command(
        "scan",
        serde_json::json!({
            "cameraDirection":"back","formats":["QR_CODE"],"windowed":true
        }),
    )
    .await;
    if active.try_get_untracked() != Some(true) {
        return Err(MeshPermission);
    }
    let result = result.map_err(|_| MeshPermission)?;
    let code = result["content"]
        .as_str()
        .filter(|s| s.len() <= 1024)
        .ok_or(MeshInvalidCode)?;
    if serde_json::from_str::<Invitation>(code).is_ok_and(|i| i.protocol == Invitation::BOOTSTRAP) {
        // The native host validates the entire invitation before dialing.
        return Ok(Scanned::Desktop(code.into()));
    }
    call(Request::Devices {
        action: Action::Inspect { code: code.into() },
    })
    .await
    .map(Scanned::Legacy)
    .map_err(|_| MeshInvalidCode)
}

impl Link {
    pub(super) fn pairing_code(
        self,
        address: Memo<String>,
        selected: Memo<Option<Endpoint>>,
    ) -> impl IntoView {
        let desktop = self.desktop();
        let showing =
            Memo::new(move |_| self.state.with(|s| s.pairing.status == PairStatus::Showing));
        let manual = RwSignal::new(false);
        let visible = move || if desktop { showing.get() } else { manual.get() };
        let platform = Memo::new(move |_| self.state.with(|s| s.platform.clone()));
        view! {
            <div class="mesh-qr">
                <button type="button" aria-expanded=move||visible().to_string()
                    disabled=move||self.pending.get()||(!visible() && address.with(|a| a.is_empty() || Scope::of(a)==Scope::Loopback))||
                        self.state.with(|s|s.pairing.status==PairStatus::Confirm)
                    on:click=move|_|{
                        if desktop {
                            self.request(if showing.get_untracked(){Action::CancelPairing}
                            else{Action::Invite{address:address.get_untracked()}});
                        } else {manual.update(|show| *show = !*show)}
                    }>
                    {icon("qr")}{move||tr(if visible(){MeshHideCode}else{MeshShowCode})}
                </button>
                <Show when=move||visible()>
                    {move||{
                        let addr=address.get();
                        if addr.is_empty() {
                            return view!{<small>{tr(MeshNoAddress)}</small>}.into_any();
                        }

                        let src=if desktop {
                            self.state.with(|s|render_qr(&s.pairing.code))
                        } else {
                            selected.with(|row| row.as_ref().and_then(|r|qr_image(addr,platform.get(),r)))
                        }.unwrap_or_default();
                        view!{<figure><img src=src alt=tr(MeshShowCode)/>
                            <figcaption>{tr(if desktop{MeshCodeDesktop}else{MeshCodeHint})}</figcaption>
                        </figure>}.into_any()
                    }}
                </Show>
            </div>
        }
    }

    pub(super) fn pairing_status(self) -> impl IntoView {
        let pairing = Memo::new(move |_| self.state.with(|s| s.pairing.clone()));
        view! {
            {move ||{
                let state=pairing.get();
                let text=match state.status {
                    PairStatus::Idle | PairStatus::Showing | PairStatus::Approved => return ().into_any(),
                    PairStatus::Connecting => MeshContacting,
                    PairStatus::Waiting => MeshAwaiting,
                    PairStatus::Confirm => MeshIncoming,
                    PairStatus::Expired => MeshPairExpired,
                    PairStatus::Rejected => MeshPairDeclined,
                };
                let confirming=state.status==PairStatus::Confirm;
                let joining=matches!(state.status,PairStatus::Connecting | PairStatus::Waiting);
                if !confirming && !joining {
                    return view!{<p class="mesh-response" role="status">{tr(text)}</p>}.into_any();
                }
                let peer=state.remote;
                let other=peer.clone();
                let local=self.state.with_untracked(|s|s.identity.clone());
                view!{
                    <div class="mesh-handshake" role="status">
                        <strong>{tr(text)}</strong>
                        {confirming.then(||view!{
                            <span>{state.name.clone()}</span>
                            <small>{tr(MeshVerifyPhone)}</small>
                            <code>{peer.clone()}</code>
                            <div>
                                <button class="on" disabled=move||self.pending.get() on:click=move|_|self.request(Action::AnswerPairing{peer:peer.clone(),accept:true})>{tr(MeshAdd)}</button>
                                <button disabled=move||self.pending.get() on:click=move|_|self.request(Action::AnswerPairing{peer:other.clone(),accept:false})>{tr(MeshRejectPair)}</button>
                            </div>
                        })}
                        {joining.then(||view!{
                            <span>{state.name}</span>
                            <code>{local}</code>
                            <button disabled=move||self.pending.get() on:click=move|_|self.request(Action::CancelPairing)>{tr(MeshCancelPair)}</button>
                        })}
                    </div>
                }.into_any()
            }}
        }
    }

    pub(super) fn scanner(self, form: PairForm) -> impl IntoView {
        let mobile = self
            .state
            .with_untracked(|s| matches!(s.platform.as_str(), "ios" | "android"));
        let active = RwSignal::new(false);
        let busy = RwSignal::new(false);
        let cancelled = RwSignal::new(false);
        on_cleanup(move || {
            if active.try_get_untracked() == Some(true) {
                cancel_scan()
            }
        });
        let begin = move |_| {
            if busy.get_untracked() {
                return;
            }
            busy.set(true);
            cancelled.set(false);
            self.ui.error.set(String::new());
            spawn_local(async move {
                let result = scan(active).await;
                if busy.try_set(false).is_some() {
                    return;
                }
                if cancelled.get_untracked() {
                    return;
                }
                active.set(false);
                match result {
                    Ok(Scanned::Desktop(code)) => {
                        form.clear();
                        self.request(Action::Join { code });
                    }
                    Ok(Scanned::Legacy(peer)) => form.fill(peer, false),
                    Err(key) => self.ui.error.set(tr(key).into()),
                }
            });
        };
        view! {
            {mobile.then(||view!{
                <button type="button" class="mesh-scan on" disabled=move||busy.get()||self.pending.get()
                    on:click=begin>{icon("scan")}{tr(MeshScan)}</button>
                <Show when=move||active.get()>
                    <div role="dialog" aria-modal="true" aria-label=tr(MeshScan) class="mesh-scanner">
                        <strong>{tr(MeshScanHint)}</strong><div class="finder"></div>
                        <button type="button" on:click=move|_|{
                            cancelled.set(true);active.set(false);cancel_scan()
                        }>{tr(MeshCancelScan)}</button>
                    </div>
                </Show>
            })}
        }
    }
}
