use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(inline_js = r#"
export function dictate() {
    const Speech=window.SpeechRecognition||window.webkitSpeechRecognition;
    return new Promise((resolve,reject)=>{
        if(!Speech) return reject();
        const voice=new Speech();
        voice.lang=navigator.language;
        voice.onresult=e=>resolve(e.results[0][0].transcript);
        voice.onerror=voice.onend=()=>reject();
        voice.start();
    });
}
export function speakText(text) {
    if(!window.speechSynthesis) return;
    if(speechSynthesis.speaking) return speechSynthesis.cancel();
    const u=new SpeechSynthesisUtterance(text);
    u.voice=speechSynthesis.getVoices().find(v=>v.localService && v.lang.startsWith(navigator.language.slice(0,2))) || null;
    if(u.voice) speechSynthesis.speak(u);
}
export function canSpeak() {
    return !!window.speechSynthesis && speechSynthesis.getVoices().some(v=>v.localService && v.lang.startsWith(navigator.language.slice(0,2)));
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    async fn dictate() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name=speakText)]
    fn speak_text(text: &str);
    #[wasm_bindgen(js_name=canSpeak)]
    fn can_speak() -> bool;
}

pub(super) fn speak(text: String) -> impl IntoView {
    can_speak().then(||view!{<button class="speech" on:click=move|_|speak_text(&text)>{tr(TextKey::ReadAnswer)}</button>})
}

pub(super) fn preview(ui: Ui) -> impl IntoView {
    view! {<Show when=move||!ui.image.get().is_empty()><div class="attachment">
        <img width="64" src=move||ui.image.get() alt=tr(TextKey::ToolImage)/>
        <small>{tr(TextKey::ImageScope)}</small>
        <button on:click=move|_|ui.image.set(String::new())>"×"</button></div>
    </Show>}
}

pub(super) fn controls(ui: Ui) -> impl IntoView {
    let listening = RwSignal::new(false);
    let scope = move || {
        (
            ui.room.get_untracked(),
            ui.agent.get_untracked(),
            ui.current().model,
        )
    };
    let attach = move |e| {
        let input = event_target::<web_sys::HtmlInputElement>(&e);
        let Some(file) = input.files().and_then(|files| files.get(0)) else {
            return;
        };
        input.set_value("");
        let mime = file.type_();
        let image = matches!(mime.as_str(), "image/png" | "image/jpeg");
        let name = file.name();
        let text = name.rsplit_once('.').is_some_and(|(_, suffix)| {
            matches!(
                suffix.to_ascii_lowercase().as_str(),
                "txt" | "md" | "csv" | "json" | "log" | "tsv"
            )
        });
        if file.size() == 0.
            || (!image && !text)
            || file.size() > if image { 384. * 1024. } else { 48. * 1024. }
        {
            ui.error.set(tr(TextKey::AttachmentLimit).into());
            return;
        }
        let here = scope();
        spawn_local(async move {
            let buffer = JsFuture::from(file.array_buffer()).await;
            if scope() != here {
                return;
            }
            if let Ok(buffer) = buffer {
                let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
                if image {
                    ui.image
                        .set(format!("data:{mime};base64,{}", STANDARD.encode(bytes)));
                    return;
                }
                if let Ok(value) = String::from_utf8(bytes)
                    && !value.contains('\0')
                {
                    ui.draft
                        .update(|v| v.push_str(&format!("\n【{name}】\n{value}\n【/】\n")));
                    return;
                }
            }
            ui.error.set(tr(TextKey::AttachmentLimit).into());
        });
    };
    view! {
        <label class="attach" title=tr(TextKey::AttachmentLimit)>"＋"<input type="file" aria-label=tr(TextKey::AttachFile) accept=".md,.csv,.tsv,.json,.txt,.log,image/png,image/jpeg" on:change=attach/></label>
        <button class="dictate" disabled=move||listening.get() on:click=move|_|{
            if !window().confirm_with_message(tr(TextKey::DictateInfo)).unwrap_or(false){return}
            listening.set(true);let here=scope();
            spawn_local(async move{
                let result=dictate().await.ok().and_then(|v|v.as_string());
                listening.try_set(false);
                if scope()!=here{return}
                if let Some(words)=result{ui.draft.update(|v|v.push_str(&words))}else{ui.error.set(tr(TextKey::VoiceUnavailable).into())}
            })
        }>{move||if listening.get(){"…"}else{tr(TextKey::Dictation)}}</button>
    }
}
