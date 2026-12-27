//! Acquire a fresh local stream on user action, never from a model-provided URL.
use super::*;

fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024. || unit == "TiB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}

pub(super) fn card(ui: Ui, item: &Artifact) -> impl IntoView + use<> {
    let id = item.id.clone();
    let item_id = item.id.clone();
    let label = format!("{} · {}", item.mime, size(item.size));
    let kind = item.mime.split('/').next().unwrap_or("").to_string();
    let name = item.name.clone();
    let url = RwSignal::new(None::<String>);
    let pending = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let open = move |_| {
        let id = id.clone();
        let room = ui.session.room.get_untracked();
        pending.set(true);
        error.set(String::new());
        spawn_local(async move {
            match call::<String>(Request::OpenArtifact { room, id }).await {
                Ok(base) => {
                    url.try_set(Some(base));
                }
                Err(e) => {
                    error.try_set(i18n::message(&e));
                }
            }
            pending.try_set(false);
        });
    };
    view! {
        <section class="artifact">
            <header>
                <div><strong>{item.name.clone()}</strong><small>{label}</small></div>
                <button type="button" disabled=move||pending.get() on:click=open>
                    {move||tr(if pending.get(){TextKey::ArtifactOpening}else{TextKey::OpenArtifact})}
                </button>
                {move||url.get().map(|base|view!{
                    <a href=format!("{base}/download") download=name.clone() rel="noreferrer">{tr(TextKey::DownloadArtifact)}</a>
                })}
            </header>
            <small role="status">{move||error.get()}</small>
            {move||url.get().map(|base|{
                let src = format!("{base}/preview");
                match kind.as_str() {
                    "image" => view!{<img class="mcp-media" src=src alt=tr(TextKey::ToolImage)/>}.into_any(),
                    "audio" => view!{<audio controls preload="metadata" class="mcp-media" src=src></audio>}.into_any(),
                    "video" => view!{<video controls playsinline preload="metadata" class="mcp-media" src=src></video>}.into_any(),
                    _ => ().into_any(),
                }
            })}
            <Show when=move||url.with(Option::is_some)><code>{item_id.clone()}</code></Show>
        </section>
    }
}
