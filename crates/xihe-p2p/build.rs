//! Select native service capabilities from the target platform.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(desktop)");
    if matches!(
        std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("macos" | "windows" | "linux")
    ) {
        println!("cargo:rustc-cfg=desktop");
    }
}
