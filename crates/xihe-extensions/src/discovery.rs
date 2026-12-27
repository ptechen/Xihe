//! Read manifests only. Never invoke the CLI or import plugin code during discovery.
use super::*;
use std::collections::HashSet;

/// Discover local packages without loading plugin code.
pub trait LocalPackages {
    /// List candidates from configured local roots.
    fn local(&self) -> Vec<Listing>;
}

impl LocalPackages for Market {
    fn local(&self) -> Vec<Listing> {
        let mut catalog = Inventory::default();
        catalog.rows.extend([
            Listing {
                source: "xihe:review".into(),
                name: "方案评审".into(),
                summary: "检查方案中的前提、风险和遗漏，给出修改意见。".into(),
                publisher: "Xihe".into(),
                ..Default::default()
            },
            Listing {
                source: "xihe:minutes".into(),
                name: "会议纪要".into(),
                summary: "整理决策、待办和负责人，保留未决问题。".into(),
                publisher: "Xihe".into(),
                ..Default::default()
            },
            Listing {
                source: "xihe:clock".into(),
                name: "世界时钟".into(),
                summary: "查询本地和全球时区的日期与时间。".into(),
                publisher: "Xihe".into(),
                plugin: true,
                ..Default::default()
            },
        ]);
        let hermes = self.home.join(".hermes");
        catalog.hermes(&hermes.join("skills"));
        for profile in Inventory::directories(&hermes.join("profiles")) {
            if !profile.is_symlink() {
                catalog.hermes(&profile.join("skills"));
            }
        }
        let oc = self.home.join(".openclaw");
        for relative in [".agents/skills", ".codex/skills", ".claude/skills"] {
            catalog.scan(&self.home.join(relative), Origin::Personal);
        }
        for dir in [
            oc.join("workspace/skills"),
            oc.join("workspace/.agents/skills"),
            oc.join("skills"),
            oc.join("workspace/.openclaw/extensions"),
            oc.join("extensions"),
        ] {
            catalog.scan(&dir, Origin::OpenClaw);
        }
        // OpenClaw's managed npm projects put each top-level plugin under node_modules.
        for project in Inventory::directories(&oc.join("npm/projects")) {
            catalog.scan(&project.join("node_modules"), Origin::OpenClaw);
        }
        let mut runtimes = vec![self.sdk()];
        // npm's bin/openclaw typically links to <package>/openclaw.mjs.
        if let Some(cli) = self.cli.as_ref().and_then(|p| p.canonicalize().ok())
            && cli.ends_with("openclaw.mjs")
            && let Some(root) = cli.parent()
        {
            runtimes.push(root.to_owned());
        }
        for sdk in runtimes {
            catalog.scan(&sdk.join("skills"), Origin::OpenClaw);
            catalog.scan(&sdk.join("custodian-skills"), Origin::OpenClaw);
            catalog.scan(&sdk.join("extensions"), Origin::OpenClaw);
            // Compiled entries import shared chunks outside their package. Copying
            // just the plugin directory would leave the local tool host unusable.
            catalog.scan(&sdk.join("dist/extensions"), Origin::Bundled);
        }
        // Often symlinks to skills already discovered through their plugin.
        catalog.scan(&oc.join("plugin-skills"), Origin::OpenClaw);
        if let Ok(mut roots) = self.icon_roots.lock() {
            *roots = catalog.icon_roots;
        }
        catalog.rows
    }
}

#[derive(Clone, Copy)]
enum Origin {
    Personal,
    Hermes,
    OpenClaw,
    Bundled,
}

#[derive(Default)]
struct Inventory {
    seen: HashSet<PathBuf>,
    rows: Vec<Listing>,
    icon_roots: HashMap<String, PathBuf>,
}

impl Inventory {
    fn directories(root: &Path) -> Vec<PathBuf> {
        let mut dirs = fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        dirs.sort();
        dirs
    }

    // Hermes nests skills by category. Do not treat tools, hooks or
    // arbitrary directories in the profile as executable plugins.
    fn hermes(&mut self, root: &Path) {
        if root.is_symlink() {
            return;
        }
        let walker = walkdir::WalkDir::new(root).follow_links(false).max_depth(5);
        for entry in walker.into_iter().filter_map(|x| x.ok()).take(20000) {
            if entry.file_type().is_file()
                && entry.file_name() == "SKILL.md"
                && let Some(parent) = entry.path().parent()
                && !parent.join("openclaw.plugin.json").exists()
                && Package::load(parent).is_ok_and(|p| !p.info.plugin)
            {
                self.add(parent.to_path_buf(), Origin::Hermes);
            }
        }
    }
    fn scan(&mut self, root: &Path, origin: Origin) {
        for path in Self::directories(root) {
            if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('@'))
            {
                for scoped in Self::directories(&path) {
                    self.add(scoped, origin);
                }
            } else {
                self.add(path, origin);
            }
        }
    }

    fn add(&mut self, path: PathBuf, origin: Origin) {
        let Ok(real) = path.canonicalize() else {
            return;
        };
        if !self.seen.insert(real.clone()) {
            return;
        }
        let Ok(pkg) = Package::load(&path) else {
            return;
        };
        let plugin = pkg.info.plugin;
        let publisher = match origin {
            Origin::Hermes => "Hermes",
            Origin::Personal => "本机",
            Origin::OpenClaw | Origin::Bundled => "OpenClaw",
        };
        self.rows.push(Listing {
            source: path.display().to_string(),
            publisher: publisher.into(),
            gateway_only: plugin && matches!(origin, Origin::Bundled),
            ..pkg.info
        });
        self.icon_roots
            .insert(path.display().to_string(), real.clone());
        if plugin {
            for skill in pkg.skills {
                // Keep the stable runtime/current prefix in installation sources.
                if let Ok(relative) = skill.root.strip_prefix(&real)
                    && !relative.as_os_str().is_empty()
                    && self.seen.insert(skill.root.clone())
                {
                    let source = path.join(relative).display().to_string();
                    self.icon_roots.insert(source.clone(), skill.root);
                    self.rows.push(Listing {
                        source,
                        name: skill.name,
                        summary: skill.description,
                        publisher: publisher.into(),
                        ..Default::default()
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(path: &Path, name: &str) {
        fs::create_dir_all(path).unwrap();
        fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: useful\n---\nInstructions"),
        )
        .unwrap();
    }

    #[test]
    fn all_local_packages_and_attached_skills_are_discovered_once() {
        let home = tempfile::tempdir().unwrap();
        let market = Market {
            mcp: Default::default(),
            root: home.path().join("app"),
            home: home.path().into(),
            cli: None,
            node: None,
            icon_roots: Default::default(),
        };
        let oc = home.path().join(".openclaw");
        for i in 0..305 {
            let name = format!("local-{i:03}");
            skill(&oc.join("skills").join(&name), &name);
        }
        skill(&home.path().join(".agents/skills/personal"), "personal");
        skill(&oc.join("workspace/.agents/skills/project"), "project");
        skill(&market.sdk().join("skills/builtin"), "builtin");
        let plugin = market.sdk().join("dist/extensions/browser");
        skill(&plugin.join("skills/nested"), "nested");
        fs::write(
            plugin.join("openclaw.plugin.json"),
            r#"{"id":"browser","configSchema":{},"skills":["./skills"]}"#,
        )
        .unwrap();
        fs::write(
            plugin.join("package.json"),
            r#"{"description":"browser tools"}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            fs::create_dir_all(oc.join("plugin-skills")).unwrap();
            std::os::unix::fs::symlink(plugin.join("skills/nested"), oc.join("plugin-skills/link"))
                .unwrap();
        }
        let npm = oc.join("npm/projects/project/node_modules/@openclaw/test");
        fs::create_dir_all(&npm).unwrap();
        fs::write(npm.join("plugin.json"), r#"{"name":"npm-plugin"}"#).unwrap();
        skill(
            &home.path().join(".hermes/skills/productivity/calendar"),
            "hermes-calendar",
        );
        skill(
            &home.path().join(".hermes/profiles/work/skills/docs/notes"),
            "hermes-notes",
        );
        let rows = market.local();
        assert_eq!(
            rows.iter()
                .filter(|e| e.publisher == "Hermes" && !e.plugin)
                .count(),
            2
        );
        let names = rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>();
        assert_eq!(
            names.iter().filter(|n| n.starts_with("local-")).count(),
            305
        );
        for name in [
            "personal",
            "project",
            "builtin",
            "nested",
            "npm-plugin",
            "browser",
        ] {
            assert_eq!(names.iter().filter(|n| **n == name).count(), 1, "{name}");
        }
        let browser = rows.iter().find(|r| r.name == "browser").unwrap();
        assert!(browser.plugin && browser.gateway_only);
        assert_eq!(browser.summary, "browser tools");
        let nested = rows.iter().find(|r| r.name == "nested").unwrap();
        assert!(!nested.plugin && !nested.gateway_only);
        assert_eq!(Path::new(&nested.source), plugin.join("skills/nested"));
    }
}
