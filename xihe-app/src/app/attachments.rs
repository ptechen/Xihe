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
    view! {<Show when=move||!ui.composer.image.get().is_empty()><div class="attachment">
        <img width="64" src=move||ui.composer.image.get() alt=tr(TextKey::ToolImage)/>
        <small>{tr(TextKey::ImageScope)}</small>
        <button on:click=move|_|{ui.edited();ui.composer.image.set(String::new())}>"×"</button></div>
    </Show>}
}

pub(super) fn attach_file(ui: Ui) -> impl IntoView {
    let attach = move |e| select_files(ui, ui.composer.text, e, true);
    view! {
        <label class="attach" title=tr(TextKey::AttachmentLimit)>
            {icon("plus")}
            <input type="file" aria-label=tr(TextKey::AttachFile) multiple accept=".pdf,.docx,.xlsx,.pptx,.md,.csv,.tsv,.json,.txt,.log,image/png,image/jpeg" on:change=attach/>
        </label>
    }
}

pub(super) fn dictation(ui: Ui) -> impl IntoView {
    let listening = RwSignal::new(false);
    let scope = move || {
        (
            ui.session.room.get_untracked(),
            ui.session.agent.get_untracked(),
            ui.current().model,
        )
    };
    view! {
        <button class="dictate" title=tr(TextKey::Dictation) aria-label=tr(TextKey::Dictation) disabled=move||listening.get() on:click=move|_|{
            if !window().confirm_with_message(tr(TextKey::DictateInfo)).unwrap_or(false){return}
            listening.set(true);let here=scope();
            spawn_local(async move{
                let result=dictate().await.ok().and_then(|v|v.as_string());
                listening.try_set(false);
                if scope()!=here{return}
                if let Some(words)=result{ui.edited();ui.composer.text.update(|v|v.push_str(&words))}else{ui.error.set(tr(TextKey::VoiceUnavailable).into())}
            })
        }>{icon("audio")}<span>{move||if listening.get(){"…"}else{tr(TextKey::Dictation)}}</span></button>
    }
}

pub(super) fn import_files(ui: Ui, target: RwSignal<String>) -> impl IntoView {
    view! {<label>{tr(TextKey::ImportSource)}
    <input type="file" multiple accept=".pdf,.docx,.xlsx,.pptx,.txt,.md,.json,.csv,.tsv,.log"
        on:change=move|e|select_files(ui,target,e,false)/></label>}
}

fn select_files(ui: Ui, target: RwSignal<String>, e: web_sys::Event, chat: bool) {
    let input = event_target::<web_sys::HtmlInputElement>(&e);
    let Some(list) = input.files() else { return };
    let files = (0..list.length())
        .filter_map(|i| list.get(i))
        .collect::<Vec<_>>();
    input.set_value("");
    let scope = move || {
        (
            ui.session.room.get_untracked(),
            ui.session.agent.get_untracked(),
            ui.current().model,
        )
    };
    let here = scope();
    spawn_local(async move {
        let issue = || ui.error.set(tr(TextKey::AttachmentLimit).into());
        if files.len() > 8 {
            return issue();
        }
        let mut text = String::new();
        let mut image = None;
        for file in files {
            let mime = file.type_();
            let picture = chat && matches!(mime.as_str(), "image/png" | "image/jpeg");
            let limit = if picture { 384 * 1024 } else { 6 * 1024 * 1024 };
            if file.size() == 0. || file.size() > limit as f64 || (picture && image.is_some()) {
                return issue();
            }
            let Ok(buffer) = JsFuture::from(file.array_buffer()).await else {
                return issue();
            };
            let data = STANDARD.encode(js_sys::Uint8Array::new(&buffer).to_vec());
            if picture {
                image = Some(format!("data:{mime};base64,{data}"));
                continue;
            }
            let name = file.name();
            match call::<String>(Request::ExtractDocument {
                name: name.clone(),
                data,
            })
            .await
            {
                Ok(value) => text.push_str(&format!("\n【{name}】\n{value}\n【/】\n")),
                Err(e) => {
                    ui.error.set(e);
                    return;
                }
            }
        }
        if scope() != here {
            return;
        }
        if let Some(size) = target.try_with_untracked(String::len) {
            if size + text.len() > 64000 {
                return issue();
            }
            if chat {
                ui.edited();
            }
            if let Some(value) = image {
                ui.composer.image.set(value)
            }
            target.update(|v| v.push_str(&text));
        }
    });
}
