use super::*;
use std::path::{Component, Path};

pub(in crate::workspace) fn validate_grants(studio: &Path, roots: &mut [String]) -> Result<()> {
    if roots.len() > 16 {
        return Err("最多授权 16 个外部目录".into());
    }
    let mut seen = std::collections::HashSet::new();
    for root in roots {
        let path = external(studio, root)?;
        if !seen.insert(path.clone()) {
            return Err("外部目录重复".into());
        }
        *root = path
            .into_os_string()
            .into_string()
            .map_err(|_| "请使用 UTF-8 路径")?;
    }
    Ok(())
}

pub(super) fn directory<'a>(roots: &'a [String], root: &str) -> Option<&'a str> {
    let slot = root.strip_prefix("dir:")?.parse::<usize>().ok()?;
    roots.get(slot.checked_sub(1)?).map(String::as_str)
}

// Store the canonical destination at grant time and re-resolve it on every
// access. A symlink retargeted after authorization must not broaden the grant.
pub(super) fn external(studio: &Path, raw: &str) -> Result<PathBuf> {
    let home = std::env::home_dir().ok_or("找不到用户目录")?;
    let path = match raw.trim().strip_prefix("~/") {
        Some(s) => home.join(s),
        None => PathBuf::from(raw.trim()),
    };
    if !path.is_absolute() || path.components().any(|p| matches!(p, Component::ParentDir)) {
        return Err("请填写已存在的外部目录绝对路径或 ~/ 下的目录".into());
    }
    let path = path.canonicalize().map_err(|_| "外部目录不可用")?;
    let studio = studio.canonicalize().map_err(|_| "工作室不可用")?;
    let home = home.canonicalize().unwrap_or(home);
    let private = path
        .components()
        .any(|p| matches!(p, Component::Normal(s) if !allowed_name(&s.to_string_lossy())));
    let system = [
        "/etc",
        "/dev",
        "/proc",
        "/sys",
        "/boot",
        "/root",
        "/run",
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/System",
        "/Library",
        "/Applications",
        "/private/etc",
        "/private/var/root",
        "/private/var/db",
        "/var/lib",
        "/var/db",
        "/var/run",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix));
    let broad = path.components().count() < 3
        || ["/private/tmp", "/private/var", "/private/var/folders"]
            .iter()
            .any(|p| path == Path::new(p));
    if private
        || system
        || broad
        || !path.is_dir()
        || home.starts_with(&path)
        || studio.starts_with(&path)
        || path.starts_with(&studio)
        || path.starts_with(home.join("Library"))
    {
        return Err(
            "请选择独立的工作目录，禁止授权系统目录、隐藏目录、用户根目录或羲和数据目录".into(),
        );
    }
    Ok(path)
}

pub(crate) fn allowed_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with([' ', '.'])
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or_default();
    !matches!(
        stem,
        "id_rsa"
            | "id_dsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "credentials"
            | "keychain"
            | "keychains"
            | "con"
            | "prn"
            | "aux"
            | "nul"
            | "windows"
            | "appdata"
            | "programdata"
            | "program files"
            | "program files (x86)"
    ) && !matches!(
        lower.rsplit('.').next(),
        Some("pem" | "key" | "pfx" | "p12" | "kdbx" | "keychain" | "keychain-db")
    ) && !(stem.len() == 4
        && (stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.ends_with(|c: char| c.is_ascii_digit()))
}
