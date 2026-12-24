//! The OS enforces the boundary before Node imports any package code.
use super::*;

const PROFILE: &str = r#"(version 1)
(deny default)
(allow process-exec (literal (param "NODE")))
(allow sysctl-read file-read-metadata)
(allow file-read* (literal "/") (literal "/dev/null") (literal "/dev/random") (literal "/dev/urandom")
 (subpath "/usr/lib") (subpath "/System/Library") (subpath "/private/var/db/timezone")
 (subpath "/opt/homebrew/Cellar") (subpath "/usr/local/Cellar")
 (literal (param "NODE")) (subpath (param "PACKAGE")) (subpath (param "SDK")))"#;

pub(super) trait Isolate {
    fn isolated(&self, package: &Path, sdk: Option<&Path>) -> Result<Vec<String>>;
}

impl Isolate for Path {
    fn isolated(&self, package: &Path, sdk: Option<&Path>) -> Result<Vec<String>> {
        if !cfg!(target_os = "macos") || !Path::new("/usr/bin/sandbox-exec").is_file() {
            return Err("无法使用 macOS 沙箱，已阻止插件执行".into());
        }
        let resolve = |p: &Path| {
            p.canonicalize()
                .ok()
                .and_then(|p| p.into_os_string().into_string().ok())
                .ok_or("无法定位隔离目录")
        };
        let node = resolve(self)?;
        let dir = resolve(package)?;
        let sdk = resolve(sdk.filter(|p| p.is_dir()).unwrap_or(package))?;
        Ok(vec![
            "-D".into(),
            format!("NODE={node}"),
            "-D".into(),
            format!("PACKAGE={dir}"),
            "-D".into(),
            format!("SDK={sdk}"),
            "-p".into(),
            PROFILE.into(),
            node,
            "--openssl-config=/dev/null".into(),
            "--no-addons".into(),
        ])
    }
}
