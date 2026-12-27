//! Shared Tauri transport, workbench synchronization and room observers.
mod snapshot;
mod subscription;
use super::*;
pub(super) use snapshot::SyncWorkspace;
pub(super) use subscription::{Observe, Subscriptions};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"])]
    pub(super) type Channel;
    #[wasm_bindgen(constructor, js_namespace = ["window", "__TAURI__", "core"])]
    pub(super) fn new(callback: &js_sys::Function) -> Channel;
    #[wasm_bindgen(catch,js_namespace=["window","__TAURI__","core"])]
    pub(super) async fn invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;
}

pub(super) async fn call<T: DeserializeOwned>(request: Request) -> Result<T, String> {
    #[derive(Serialize)]
    struct Dispatch {
        request: Request,
    }
    let args = Dispatch { request }
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| e.to_string())?;
    let value = invoke("dispatch", args).await.map_err(|e| {
        e.as_string()
            .unwrap_or(tr(TextKey::DesktopAppRequired).into())
    })?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}
