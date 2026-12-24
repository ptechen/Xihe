//! Tauri IPC for Xihe. Desktop sessions share a per-user, per-studio service.
mod evolution;
mod extensions;
mod learning;
mod runtime;
#[cfg(unix)]
mod service;
#[path = "../../shared.rs"]
mod shared;
mod workspace;

use shared::Request;
#[cfg(any(test, not(all(unix, desktop))))]
use std::sync::Arc;
use tauri::Manager;
#[cfg(any(test, not(all(unix, desktop))))]
use workspace::Workspace;
type Result<T> = std::result::Result<T, String>;

enum Backend {
    #[cfg(not(all(unix, desktop)))]
    Local(Arc<Workspace>),
    #[cfg(unix)]
    Service(service::Client),
}
impl Backend {
    async fn dispatch(&self, request: Request) -> Result<serde_json::Value> {
        match self {
            #[cfg(not(all(unix, desktop)))]
            Self::Local(host) => host.dispatch(request).await,
            #[cfg(unix)]
            Self::Service(client) => client.dispatch(request).await,
        }
    }
}
struct Desktop {
    workspace: Result<Backend>,
    smoke: Option<tempfile::TempDir>,
}

#[tauri::command]
async fn dispatch(
    app: tauri::AppHandle,
    desktop: tauri::State<'_, Desktop>,
    request: Request,
) -> Result<serde_json::Value> {
    let host = desktop.workspace.as_ref().map_err(Clone::clone)?;
    let initial_load = desktop.smoke.is_some() && matches!(request, Request::Load);
    let result = host.dispatch(request).await?;
    if initial_load {
        println!("XIHE_SMOKE_OK");
        app.exit(0);
    }
    Ok(result)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(unix)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--xihe-runtime")
    {
        let Some(root) = std::env::args_os().nth(2) else {
            std::process::exit(2)
        };
        if let Err(e) = service::run(
            root.into(),
            std::env::args_os()
                .nth(3)
                .is_some_and(|s| s == "--attached"),
        ) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let smoke = std::env::args_os().any(|arg| arg == "--smoke");
    let mut context = tauri::generate_context!();
    if smoke {
        for window in &mut context.config_mut().app.windows {
            window.visible = false;
        }
    }
    tauri::Builder::default()
        .setup(move |app| {
            #[cfg(unix)]
            let temp = smoke.then(|| tempfile::tempdir_in("/tmp")).transpose()?;
            #[cfg(not(unix))]
            let temp = smoke.then(tempfile::tempdir).transpose()?;
            let root = match &temp {
                Some(dir) => dir.path().join("studio"),
                None => app.path().app_data_dir()?.join("studio"),
            };
            // Report ownership errors through the normal UI without starting another scheduler.
            #[cfg(not(all(unix, desktop)))]
            let local = |root| {
                Workspace::open(root).map(Arc::new).map(|host| {
                    tauri::async_runtime::spawn({
                        let host = host.clone();
                        async move { host.background() }
                    });
                    Backend::Local(host)
                })
            };
            #[cfg(all(unix, desktop))]
            let workspace = service::Client::attach(root).map(Backend::Service);
            #[cfg(not(all(unix, desktop)))]
            let workspace = local(root);
            app.manage(Desktop {
                workspace,
                smoke: temp,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![dispatch])
        .run(context)
        .expect("Xihe 启动失败");
}

#[cfg(test)]
mod tests;
