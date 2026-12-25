//! Keep the verified update source and the installation target in the desktop host.
use crate::{Result, shared::AppUpdate};
use std::time::Duration;
#[cfg(unix)]
use tauri::Manager;
use tauri::{AppHandle, State, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

#[derive(Default)]
pub(crate) struct PendingUpdate(Mutex<Option<Update>>);

impl PendingUpdate {
    fn installable() -> bool {
        use tauri::utils::{config::BundleType, platform::bundle_type};

        // Outside a .app the macOS updater would replace the executable's parent directory.
        match bundle_type() {
            Some(BundleType::App) => std::env::current_exe().is_ok_and(|exe| {
                exe.parent()
                    .is_some_and(|dir| dir.ends_with("Contents/MacOS"))
            }),
            Some(BundleType::Nsis | BundleType::Deb) => true,
            _ => false,
        }
    }
}

#[tauri::command]
pub(crate) async fn check_app_update(
    app: AppHandle,
    state: State<'_, PendingUpdate>,
) -> Result<Option<AppUpdate>> {
    let mut pending = state.0.try_lock().map_err(|_| "Update in progress")?;
    *pending = None;
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let Some(mut update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if update.download_url.scheme() != "https" {
        return Err("HTTPS required".into());
    }
    let info = AppUpdate {
        version: update.version.clone(),
        notes: update.body.clone().unwrap_or_default(),
        installable: PendingUpdate::installable(),
    };
    if info.installable {
        update.timeout = Some(Duration::from_secs(300));
        *pending = Some(update);
    }
    Ok(Some(info))
}

#[tauri::command]
pub(crate) async fn install_app_update(
    app: AppHandle,
    state: State<'_, PendingUpdate>,
    version: String,
    progress: Channel<u8>,
) -> Result<()> {
    // Serialize checks and installs. Only the version the user saw can be installed.
    let mut pending = state.0.try_lock().map_err(|_| "Update in progress")?;
    let update = pending
        .take_if(|update| update.version == version)
        .ok_or("Check for updates again")?;
    let mut downloaded = 0_u64;
    let mut last = 0;
    update
        .download_and_install(
            |chunk, total| {
                downloaded += chunk as u64;
                if let Some(total) = total.filter(|&size| size > 0) {
                    let percent = (downloaded.saturating_mul(100) / total).min(99) as u8;
                    if percent > last {
                        last = percent;
                        let _ = progress.send(percent);
                    }
                }
            },
            || {
                let _ = progress.send(100);
            },
        )
        .await
        .map_err(|e| e.to_string())?;

    // NSIS exits the process itself. On Unix let the old attached runtime retire
    // before the new window connects, without killing independent services.
    #[cfg(unix)]
    if let Ok(crate::Backend::Service(client)) = &app.state::<crate::Desktop>().workspace {
        client.release_for_update().await;
    }
    app.request_restart();
    Ok(())
}
