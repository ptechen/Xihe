//! Read artwork only for extensions discovered by this host or installed in its store.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use manifest::{Skill, read};
use std::io::Read;
use unicode_segmentation::UnicodeSegmentation;

const MAX_BYTES: u64 = 512 * 1024;

/// Read package icons only from authorized locations.
pub trait ExtensionIcons {
    /// Resolve an installed or discovered icon.
    fn extension_icon(&self, source: &str, installed: Option<&str>) -> Option<String>;
}

impl ExtensionIcons for Market {
    fn extension_icon(&self, source: &str, installed: Option<&str>) -> Option<String> {
        // The IPC source is a lookup key, never a path supplied to the filesystem.
        let root = match installed {
            Some(id) => self.package_root(id).ok()?,
            None => self.icon_roots.lock().ok()?.get(source)?.clone(),
        };
        let (doc, agent) = if let Some(manifest) = Package::plugin_manifest(&root) {
            (manifest.ok()?, Value::Null)
        } else {
            let raw = read(&root, "SKILL.md").ok()?.replace("\r\n", "\n");
            let (doc, _) = Skill::frontmatter(&raw).ok()?;
            let agent = read(&root, "agents/openai.yaml")
                .ok()
                .and_then(|s| yaml_serde::from_str::<Value>(&s).ok())
                .unwrap_or_default();
            (doc, agent)
        };
        let meta = Skill::metadata(&doc);
        let declared = [
            &doc["icon"],
            &doc["interface"]["logo"],
            &doc["logo"],
            &meta["icon"],
            &agent["interface"]["icon_large"],
            &agent["interface"]["icon_small"],
        ];
        let paths = declared.into_iter().filter_map(Value::as_str);
        let standard = [
            "assets/icon.png",
            "assets/icon.webp",
            "assets/icon.svg",
            "icon.png",
            "icon.svg",
            "icon.webp",
            "icon.jpg",
            "assets/icon.jpg",
        ];
        if let Some(data) = paths
            .clone()
            .chain(standard)
            .find_map(|name| Self::icon_data(&root, name))
        {
            return Some(data);
        }
        // Some personal skills ship a single icon_<name>.png without a manifest field.
        let mut named = fs::read_dir(&root)
            .ok()?
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.starts_with("icon_") || name.starts_with("icon-"))
            .filter(|name| {
                matches!(
                    name.rsplit('.').next(),
                    Some("png" | "webp" | "jpg" | "svg")
                )
            });
        if let Some(name) = named.next()
            && named.next().is_none()
            && let Some(data) = Self::icon_data(&root, &name)
        {
            return Some(data);
        }
        paths
            .chain(
                [meta["emoji"].as_str(), doc["emoji"].as_str()]
                    .into_iter()
                    .flatten(),
            )
            .find_map(Self::icon_reference)
    }
}

impl Market {
    /// Validate an icon identifier supplied by a catalog or UI.
    pub fn icon_reference(input: &str) -> Option<String> {
        let input = input.trim();
        let path = input.strip_prefix("https://clawhub.ai").unwrap_or(input);
        if let Some(hash) = path.strip_prefix("/api/v1/skill-icons/") {
            return Listing::valid_icon_hash(hash).then(|| path.to_owned());
        }
        if let Some(name) = input.strip_prefix("lucide:") {
            return (!name.is_empty()
                && name.len() <= 64
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .then(|| input.to_owned());
        }
        let emoji = input.strip_prefix("emoji:").unwrap_or(input);
        (emoji.len() <= 64
            && !emoji.is_ascii()
            && emoji.graphemes(true).count() == 1
            && emoji
                .chars()
                .any(|c| matches!(c as u32, 0x2000..=0x2bff | 0x1f000..=0x1faff | 0xfe0f)))
        .then(|| format!("emoji:{emoji}"))
    }

    fn icon_data(root: &Path, name: &str) -> Option<String> {
        if Path::new(name).is_absolute() {
            return None;
        }
        let path = inside(root, name).ok()?;
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(&path)
            .ok()?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_BYTES {
            return None;
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else if path.extension()?.eq_ignore_ascii_case("svg")
            && std::str::from_utf8(&bytes).ok()?.contains("<svg")
        {
            // SVG stays in an image context. Never insert its markup into the page.
            "image/svg+xml"
        } else {
            return None;
        };
        Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_prefer_their_own_images_and_support_emoji() {
        let home = tempfile::tempdir().unwrap();
        let mut market = Market::new(home.path().join("store"));
        market.home = home.path().into();
        market.cli = None;
        let skill = home.path().join(".agents/skills/forecast");
        fs::create_dir_all(skill.join("agents")).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: forecast\ndescription: weather\nmetadata: {openclaw: {emoji: '⛈️'}}\n---\nToday",
        ).unwrap();
        market.local();
        let lookup = || {
            market
                .extension_icon(skill.to_str().unwrap(), None)
                .unwrap()
        };
        assert_eq!(lookup(), "emoji:⛈️");
        fs::write(
            skill.join("icon_forecast.png"),
            include_bytes!("../fixtures/icon.png"),
        )
        .unwrap();
        assert!(lookup().starts_with("data:image/png;base64,"));
        fs::write(
            skill.join("agents/openai.yaml"),
            "interface:\n  icon_large: ./forecast.svg",
        )
        .unwrap();
        fs::write(
            skill.join("forecast.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#,
        )
        .unwrap();
        assert!(lookup().starts_with("data:image/svg+xml;base64,"));
    }

    #[tokio::test]
    async fn icons_are_scoped_to_discovered_and_installed_packages() {
        let home = tempfile::tempdir().unwrap();
        let mut market = Market::new(home.path().join("store"));
        market.home = home.path().into();
        market.cli = None;
        fs::create_dir_all(market.root.join("packages")).unwrap();
        let dir = home.path().join(".openclaw/extensions/example");
        fs::create_dir_all(dir.join("assets")).unwrap();
        let source = dir.to_str().unwrap();
        let png = include_bytes!("../fixtures/icon.png");
        let icon = dir.join("assets/icon.png");
        fs::write(&icon, png).unwrap();
        fs::write(dir.join("plugin.json"), r#"{"name":"test"}"#).unwrap();
        assert!(market.extension_icon(source, None).is_none());
        market.local();
        let expected = format!("data:image/png;base64,{}", STANDARD.encode(png));
        assert_eq!(
            market.extension_icon(source, None).as_deref(),
            Some(expected.as_str())
        );
        let installed = market.install(source, true, true).await.unwrap();
        fs::remove_file(&icon).unwrap();
        assert_eq!(
            market.extension_icon(source, Some(&installed.addon.id)),
            Some(expected)
        );

        fs::write(
            dir.join("plugin.json"),
            r#"{"name":"test","icon":"../outside.png"}"#,
        )
        .unwrap();
        fs::write(dir.parent().unwrap().join("outside.png"), png).unwrap();
        assert!(market.extension_icon(source, None).is_none());
        fs::write(&icon, b"not an image").unwrap();
        assert!(market.extension_icon(source, None).is_none());
        fs::File::create(&icon)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(market.extension_icon(source, None).is_none());
        fs::write(
            dir.join("plugin.json"),
            r#"{"name":"test","interface":{"logo":"./assets/custom.svg"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("assets/custom.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#,
        )
        .unwrap();
        assert!(
            market
                .extension_icon(source, None)
                .unwrap()
                .starts_with("data:image/svg+xml;base64,")
        );
    }
}
