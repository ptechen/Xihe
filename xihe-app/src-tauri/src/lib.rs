//! Tauri IPC for Xihe. Desktop sessions share a per-user, per-studio service.
#[cfg(desktop)]
mod paths;
#[cfg(all(unix, desktop))]
mod service;
#[cfg(desktop)]
mod updater;
#[cfg(desktop)]
mod vault;

use shared::Request;
#[cfg(not(all(unix, desktop)))]
use std::sync::Arc;
use tauri::Manager;
use tauri_plugin_notification::NotificationExt;
use xihe_protocol as shared;
use xihe_studio::Workspace;
pub use xihe_studio::maintain;
type Result<T> = std::result::Result<T, String>;

fn open_workspace(root: std::path::PathBuf) -> Result<Workspace> {
    #[cfg(desktop)]
    return Workspace::with_vault(root, vault::System);
    #[cfg(mobile)]
    Workspace::open(root)
}

enum Backend {
    #[cfg(not(all(unix, desktop)))]
    Local(Arc<Workspace>),
    #[cfg(all(unix, desktop))]
    Service(service::Client),
}
impl Backend {
    async fn dispatch(&self, request: Request) -> Result<serde_json::Value> {
        match self {
            #[cfg(not(all(unix, desktop)))]
            Self::Local(host) => host.dispatch(request).await,
            #[cfg(all(unix, desktop))]
            Self::Service(client) => client.dispatch(request).await,
        }
    }
}
struct Desktop {
    workspace: Result<Backend>,
    smoke: Option<tempfile::TempDir>,
}

// The same WASM frontend runs on mobile, where the updater is unavailable.
#[cfg(desktop)]
#[tauri::command]
fn login_start(app: tauri::AppHandle, enabled: Option<bool>) -> Result<bool> {
    use tauri_plugin_autostart::ManagerExt;
    let service = app.autolaunch();
    if let Some(enabled) = enabled {
        if enabled {
            service.enable()
        } else {
            service.disable()
        }
        .map_err(|e| e.to_string())?;
    }
    service.is_enabled().map_err(|e| e.to_string())
}
#[tauri::command]
fn desktop_version(app: tauri::AppHandle) -> Option<String> {
    cfg!(desktop).then(|| app.package_info().version.to_string())
}

// Forward only changed frames. The attached Unix service and the in-process
// backend both implement the same bounded wait and never hold a lock across it.
#[tauri::command]
async fn subscribe_room(
    desktop: tauri::State<'_, Desktop>,
    room: String,
    updates: tauri::ipc::Channel<shared::Progress>,
) -> Result<()> {
    let host = desktop.workspace.as_ref().map_err(Clone::clone)?;
    let mut since = None;
    loop {
        let value = host
            .dispatch(Request::Observe {
                room: room.clone(),
                since: since.clone(),
            })
            .await?;
        let frame: shared::Progress = serde_json::from_value(value).map_err(|e| e.to_string())?;
        match &frame {
            shared::Progress::Done => return Ok(()),
            shared::Progress::Idle => continue,
            shared::Progress::Full { cursor, .. } | shared::Progress::Append { cursor, .. } => {
                since = Some(cursor.clone())
            }
        }
        updates.send(frame).map_err(|e| e.to_string())?;
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
}

#[tauri::command]
async fn dispatch(
    app: tauri::AppHandle,
    desktop: tauri::State<'_, Desktop>,
    request: Request,
) -> Result<serde_json::Value> {
    let host = desktop.workspace.as_ref().map_err(Clone::clone)?;
    let loading = matches!(request, Request::Load)
        || matches!(&request,Request::View{request,..} if matches!(request.as_ref(),Request::Load));
    let initial_load = desktop.smoke.is_some() && loading;
    #[cfg(target_os = "android")]
    if matches!(
        request,
        Request::Devices {
            action: shared::device::Action::Enable { enabled: true }
        }
    ) {
        let window = app.get_webview_window("main").ok_or("窗口不可用")?;
        window
            .with_webview(|view| {
                view.jni_handle().exec(|env, activity, _| {
                    let _ = env.call_method(activity, "requestXiheNetwork", "()V", &[]);
                })
            })
            .map_err(|e| e.to_string())?;
    }
    if matches!(
        request,
        Request::Devices {
            action: shared::device::Action::Notifications { enabled: true }
        }
    ) {
        let grant = app.clone();
        let permission =
            tauri::async_runtime::spawn_blocking(move || grant.notification().request_permission())
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        if permission != tauri::plugin::PermissionState::Granted {
            return Err("请在系统设置中允许通知".into());
        }
    }
    #[cfg(target_os = "android")]
    let sync_discovery = loading
        || matches!(
            request,
            Request::Devices {
                action: shared::device::Action::Enable { .. }
            }
        );
    let result = host.dispatch(request).await?;
    #[cfg(target_os = "android")]
    if sync_discovery {
        let Backend::Local(workspace) = host;
        set_discovery(&app, workspace.discovery_enabled());
    }
    if initial_load {
        println!("XIHE_SMOKE_OK");
        app.exit(0);
    }
    Ok(result)
}

#[cfg(target_os = "android")]
fn set_discovery(app: &tauri::AppHandle, enabled: bool) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.with_webview(move |view| {
            view.jni_handle().exec(move |env, activity, _| {
                let _ = env.call_method(activity, "setXiheDiscovery", "(Z)V", &[enabled.into()]);
            });
        });
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(all(unix, desktop))]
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
    let builder = tauri::Builder::default().plugin(tauri_plugin_notification::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::PendingUpdate::default());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(all(mobile, feature = "mobile-push"))]
    let builder = builder.plugin(tauri_plugin_push_notifications::init());
    builder
        .setup(move |app| {
            #[cfg(all(unix, desktop))]
            let temp = smoke.then(|| tempfile::tempdir_in("/tmp")).transpose()?;
            #[cfg(not(all(unix, desktop)))]
            let temp = smoke.then(tempfile::tempdir).transpose()?;
            let root = match &temp {
                Some(dir) => Ok(dir.path().join("studio")),
                #[cfg(desktop)]
                None => paths::studio(&app.path().home_dir()?, &app.path().app_data_dir()?),
                #[cfg(mobile)]
                None => Ok(app.path().app_data_dir()?.join("studio")),
            };
            // Report ownership errors through the normal UI without starting another scheduler.
            #[cfg(not(all(unix, desktop)))]
            let local = |root| {
                open_workspace(root).map(Arc::new).map(|host| {
                    tauri::async_runtime::spawn({
                        let host = host.clone();
                        async move { host.background() }
                    });
                    Backend::Local(host)
                })
            };
            #[cfg(all(unix, desktop))]
            let workspace = root.and_then(service::Client::attach).map(Backend::Service);
            #[cfg(not(all(unix, desktop)))]
            let workspace = root.and_then(local);
            #[cfg(windows)]
            if !smoke && let Ok(Backend::Local(host)) = &workspace {
                use tauri::{
                    menu::{Menu, MenuItem},
                    tray::TrayIconBuilder,
                };
                let show = MenuItem::with_id(app, "show", "打开 Xihe / Open", true, None::<&str>)?;
                let exit = MenuItem::with_id(app, "exit", "退出 / Quit", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show, &exit])?;
                let mut tray = TrayIconBuilder::new().menu(&menu).tooltip("Xihe");
                if let Some(icon) = app.default_window_icon() {
                    tray = tray.icon(icon.clone());
                }
                tray.on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                    "exit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
                if let Some(window) = app.get_webview_window("main") {
                    let host = host.clone();
                    let main = window.clone();
                    window.on_window_event(move |event| {
                        if let tauri::WindowEvent::CloseRequested { api, .. } = event
                            && host.keep_alive()
                            && main.hide().is_ok()
                        {
                            api.prevent_close();
                        }
                    });
                }
            }
            if !smoke {
                monitor_activity(app.handle().clone());
            }
            app.manage(Desktop {
                workspace,
                smoke: temp,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            dispatch,
            subscribe_room,
            desktop_version,
            #[cfg(desktop)]
            login_start,
            #[cfg(desktop)]
            updater::check_app_update,
            #[cfg(desktop)]
            updater::install_app_update,
        ])
        .run(context)
        .expect("Xihe 启动失败");
}

#[cfg(test)]
mod tests;

// Keep notification content independent of prompts, answers and identities.
fn monitor_activity(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut previous: Option<String> = None;
        #[cfg(all(mobile, feature = "mobile-push"))]
        let mut registered = None;
        #[cfg(all(mobile, feature = "mobile-push"))]
        let mut retry = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            let Some(desktop) = app.try_state::<Desktop>() else {
                continue;
            };
            let Ok(host) = &desktop.workspace else { return };
            let Ok(value) = host
                .dispatch(Request::Devices {
                    action: shared::device::Action::Pulse,
                })
                .await
            else {
                continue;
            };
            let current = value.as_str().map(str::to_owned);
            #[cfg(all(mobile, feature = "mobile-push"))]
            if std::time::Instant::now() >= retry {
                let Backend::Local(workspace) = host;
                use tauri_plugin_push_notifications::PushNotificationsExt;
                let register = async || {
                    app.push_notifications()
                        .register_for_push()
                        .await
                        .map(|registration| registration.token)
                        .map_err(|_| "无法注册系统推送，请检查签名和推送配置".to_owned())
                };
                if let Err(error) = workspace.sync_push(register, &mut registered).await {
                    workspace.report_push_error(error);
                    retry = std::time::Instant::now() + std::time::Duration::from_secs(60);
                }
            }
            if previous.is_some() && current.is_some() && previous != current {
                let notify = app.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    notify
                        .notification()
                        .builder()
                        .title("Xihe")
                        .body("设备有新动态 · Device activity")
                        .show()
                })
                .await;
            }
            previous = current;
        }
    });
}
