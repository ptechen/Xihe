use super::*;

impl Link {
    pub(super) fn desktop(self) -> bool {
        self.state
            .with_untracked(|s| matches!(s.platform.as_str(), "macos" | "windows" | "linux"))
    }

    pub(super) fn hosting(self) -> impl IntoView {
        let config = RwSignal::new(self.state.with_untracked(|s| s.hosting.clone()));
        self.desktop().then(|| view!{
            <form class="mesh-hosting" on:submit=move|e|{
                e.prevent_default();
                self.request(Action::Hosting{config:config.get_untracked()});
            }>
                <strong>{tr(MeshHosting)}</strong>
                <small>{tr(MeshHostingHelp)}</small>
                <label class="inline">
                    <input type="checkbox" prop:checked=move||config.with(|c|c.auto_map)
                        on:change=move|e|config.update(|c|c.auto_map=event_target_checked(&e))/>
                    {tr(MeshMapping)}
                </label>
                <div class="mesh-address">
                <label>{tr(MeshPublicIp)}
                    <input autocomplete="off" maxlength=15 inputmode="decimal" prop:value=move||config.with(|c|c.public_ip.clone())
                        on:input=move|e|config.update(|c|c.public_ip=event_target_value(&e).trim().to_string())/>
                </label>
                <Show when=move||self.state.with(|s|s.diagnostics.ipv4.is_some())>
                    <button type="button" class="mesh-use-ip" on:click=move|_|{
                        if let Some(ip)=self.state.with_untracked(|s|s.diagnostics.ipv4){
                            config.update(|c|c.public_ip=ip.to_string());
                        }
                    }>{tr(MeshUseDetected)}</button>
                </Show>
                </div>
                <small>{tr(MeshMapHelp)}</small>
                <label class="inline">
                    <input type="checkbox" prop:checked=move||config.with(|c|c.serve_relay)
                        on:change=move|e|config.update(|c|c.serve_relay=event_target_checked(&e))/>
                    {tr(MeshHostRelay)}
                </label>
                <small>{tr(MeshHostNotice)}</small>
                <button disabled=move||self.pending.get()>{tr(Save)}</button>
            </form>
        })
    }
}
