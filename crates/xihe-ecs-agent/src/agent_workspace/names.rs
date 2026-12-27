//! Names shared by local skills and host-authorized file operations.

/// Reject private, sensitive and reserved names in each relative path component.
/// This does not replace root authorization, file type or link checks.
pub fn allowed_name(name: &str) -> bool {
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
