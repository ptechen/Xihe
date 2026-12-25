use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use device::{Invitation, Peer};
use qrcode::{QrCode, render::svg};

fn qr_image(address: String, platform: String, listeners: &[String]) -> Option<String> {
    // Share the other transport on this interface only. Do not disclose unrelated interfaces.
    let alternatives = listeners
        .iter()
        .filter(|a| {
            **a != address
                && !address.contains("p2p-circuit")
                && !a.contains("p2p-circuit")
                && a.split('/').nth(2) == address.split('/').nth(2)
                && a.contains("/tcp/") != address.contains("/tcp/")
        })
        .take(1)
        .cloned()
        .collect();
    let invite = Invitation {
        alternatives,
        protocol: Invitation::PROTOCOL.into(),
        address,
        platform,
    };
    let bytes = serde_json::to_vec(&invite).ok()?;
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

async fn scan(active: RwSignal<bool>) -> Result<Peer, TextKey> {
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
    call(Request::Devices {
        action: Action::Inspect { code: code.into() },
    })
    .await
    .map_err(|_| MeshInvalidCode)
}

impl Link {
    pub(super) fn pairing_code(self, address: Memo<String>) -> impl IntoView {
        let visible = RwSignal::new(false);
        let sources = Memo::new(move |_| {
            self.state
                .with(|s| (s.platform.clone(), s.addresses.clone()))
        });
        view! {
            <div class="mesh-qr">
                <button type="button" aria-expanded=move||visible.get().to_string()
                    disabled=move||address.with(String::is_empty)
                    on:click=move|_|visible.update(|show| *show = !*show)>
                    {icon("qr")}{move||tr(if visible.get(){MeshHideCode}else{MeshShowCode})}
                </button>
                <Show when=move||visible.get()>
                    {move||{
                        let addr=address.get();
                        if addr.is_empty() || addr.starts_with("/ip4/127.") {
                            return view!{<small>{tr(MeshLocalOnly)}</small>}.into_any();
                        }
                        let (platform,listeners)=sources.get();
                        let src=qr_image(addr,platform,&listeners).unwrap_or_default();
                        view!{<figure><img src=src alt=tr(MeshShowCode)/>
                            <figcaption>{tr(MeshCodeHint)}</figcaption>
                        </figure>}.into_any()
                    }}
                </Show>
            </div>
        }
    }

    pub(super) fn scanner(
        self,
        name: RwSignal<String>,
        address: RwSignal<String>,
        trusted: RwSignal<bool>,
        alternatives: RwSignal<String>,
    ) -> impl IntoView {
        let mobile = self
            .state
            .with_untracked(|s| matches!(s.platform.as_str(), "ios" | "android"));
        let active = RwSignal::new(false);
        let busy = RwSignal::new(false);
        let cancelled = RwSignal::new(false);
        let scanned = RwSignal::new(Option::<Peer>::None);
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
                    Ok(peer) => {
                        name.set(peer.name.clone());
                        address.set(peer.address.clone());
                        alternatives.set(peer.alternatives.join("\n"));
                        trusted.set(false);
                        scanned.set(Some(peer));
                    }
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
                {move||scanned.get().filter(|p|p.address==address.get()).map(|p|view!{
                    <div class="mesh-preview"><small>{tr(MeshVerify)}</small><code>{p.id}</code></div>
                })}
            })}
        }
    }
}
