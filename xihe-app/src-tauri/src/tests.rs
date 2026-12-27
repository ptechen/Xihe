#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "set XIHE_UPDATE_ASSETS to a signed release directory"]
fn signed_desktop_update() {
    use serde_json::{Value, json};
    use std::fs;
    use tauri_plugin_updater::UpdaterExt;

    let assets = std::path::PathBuf::from(std::env::var_os("XIHE_UPDATE_ASSETS").unwrap());
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(assets.join("latest.json")).unwrap()).unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    *context.config_mut() = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    // Tauri defaults the mock to 0.1.0, also the first signed release.
    // Use an older fixture without modifying the signed release metadata.
    context.package_info_mut().version = "0.0.0".parse().unwrap();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Xihe.app");
    let binary = bundle.join("Contents/MacOS/xihe-app");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, b"old").unwrap();
    let updater = app
        .updater_builder()
        .executable_path(&binary)
        .build()
        .unwrap();
    let update = updater.restore_update(manifest.clone()).unwrap().unwrap();
    let name = update
        .download_url
        .path_segments()
        .unwrap()
        .next_back()
        .unwrap();
    assert_eq!(name, "Xihe-macOS-arm64.app.tar.gz");
    let mut package = fs::read(assets.join(name)).unwrap();

    manifest["version"] = json!(update.current_version);
    assert!(updater.restore_update(manifest.clone()).unwrap().is_none());
    manifest["version"] = json!("9999.0.0");
    let mismatch = updater.restore_update(manifest).unwrap().unwrap();
    assert!(matches!(
        mismatch.install(&package),
        Err(tauri_plugin_updater::Error::SignedVersionMismatch { .. })
    ));
    package[0] ^= 1;
    assert!(update.install(&package).is_err());
    assert_eq!(fs::read(&binary).unwrap(), b"old");

    package[0] ^= 1;
    update.install(&package).unwrap();
    assert!(
        std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(bundle)
            .status()
            .unwrap()
            .success()
    );
}
