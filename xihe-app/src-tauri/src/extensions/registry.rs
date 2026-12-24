use super::*;
use std::process::Stdio;
impl Market {
    async fn claw(&self, dir: &Path, args: &[&str]) -> Result<String> {
        let cli = self
            .cli
            .as_ref()
            .ok_or("未找到 OpenClaw CLI。可直接导入已有的本地技能和插件。")?;
        let state = dir.join(".openclaw");
        fs::create_dir_all(&state).map_err(|e| e.to_string())?;
        let cfg = state.join("openclaw.json");
        if !cfg.exists() {
            let config = json!({"agents":{"defaults":{"workspace":dir.join("workspace")}}});
            fs::write(&cfg, config.to_string()).map_err(|e| e.to_string())?;
        }
        let mut cmd = Command::new(cli);
        cmd.env_clear()
            .env("PATH", search_path())
            .env("HOME", dir)
            .env("OPENCLAW_HOME", dir)
            .env("OPENCLAW_STATE_DIR", &state)
            .env("OPENCLAW_CONFIG_PATH", cfg)
            .env("NO_COLOR", "1")
            .current_dir(dir)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(180), cmd.output())
            .await
            .map_err(|_| "连接 ClawHub 超时，请稍后重试")?
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            let log = format!("{}\n{}", text, String::from_utf8_lossy(&out.stderr));
            return Err(log
                .trim()
                .chars()
                .rev()
                .take(520)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect());
        }
        Ok(text.into_owned())
    }
    fn remote_ref(source: &str) -> Result<()> {
        let valid = |s: &str| {
            s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        let ok = if let Some(scoped) = source.strip_prefix('@') {
            scoped
                .split_once('/')
                .is_some_and(|(a, b)| valid(a) && valid(b))
        } else {
            valid(source)
        };
        if !ok || source.len() > 200 {
            return Err("无效的 ClawHub 标识".into());
        }
        Ok(())
    }
    fn listing(row: &Value, plugin: bool) -> Option<Listing> {
        let p = row.get("package").unwrap_or(row);
        let read = |k: &str| p[k].as_str().unwrap_or_default().trim();
        let publisher = read("ownerHandle");
        let source = if plugin {
            read("name").to_owned()
        } else {
            // Never reinterpret an external/GitHub install reference as a ClawHub slug.
            if p["install"]["kind"]
                .as_str()
                .is_some_and(|kind| kind != "clawhub")
            {
                return None;
            }
            let slug = read("slug");
            if !read("installRef").is_empty() {
                read("installRef").to_owned()
            } else if publisher.is_empty() || slug.starts_with('@') {
                slug.to_owned()
            } else {
                format!("@{publisher}/{slug}")
            }
        };
        Self::remote_ref(&source).ok()?;
        let version = p["version"]
            .as_str()
            .or_else(|| p["latestVersion"].as_str())
            .or_else(|| p["latestVersion"]["version"].as_str())
            .or_else(|| p["tags"]["latest"].as_str())
            .unwrap_or_default();
        let icon = [
            &p["icon"],
            &p["emoji"],
            &p["metadata"]["emoji"],
            &p["native"]["skill"]["icon"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .find_map(Self::icon_reference);
        Some(Listing {
            name: p["displayName"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(&source)
                .to_owned(),
            source,
            summary: read("summary").to_owned(),
            publisher: publisher.to_owned(),
            version: version.to_owned(),
            plugin,
            icon,
            ..Default::default()
        })
    }

    fn results(raw: &[u8], plugin: bool) -> Result<CatalogPage> {
        let parsed: Value = serde_json::from_slice(raw).map_err(|_| "无法解析 ClawHub 的响应")?;
        let results = parsed["items"]
            .as_array()
            .or_else(|| parsed["results"].as_array())
            .ok_or("ClawHub 返回的列表格式不正确")?;
        Ok(CatalogPage {
            items: results
                .iter()
                .filter_map(|row| Self::listing(row, plugin))
                .collect(),
            next_cursor: parsed["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from),
            limited: parsed["results"].is_array() && results.len() >= SEARCH_LIMIT,
        })
    }
}

const SEARCH_LIMIT: usize = 100;

impl Packages for Market {
    async fn search(&self, plugin: bool, query: &str, cursor: Option<&str>) -> Result<CatalogPage> {
        let query = query.trim();
        if query.len() > 160 || query.chars().any(char::is_control) {
            return Err("请缩短或更换搜索词".into());
        }
        if cursor
            .is_some_and(|c| !query.is_empty() || c.len() > 4096 || c.chars().any(char::is_control))
        {
            return Err("请重新浏览 ClawHub".into());
        }
        let endpoint = match (plugin, query.is_empty()) {
            (false, true) => "skills",
            (true, true) => "plugins",
            (false, false) => "search",
            (true, false) => "plugins/search",
        };
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "无法初始化 ClawHub 连接")?;
        let request = client.get(format!("https://clawhub.ai/api/v1/{endpoint}"));
        // Only directory endpoints support cursors. Never synthesize a search term for browsing.
        let request = if query.is_empty() {
            request
                .query(&[("sort", "downloads"), ("limit", "48")])
                .query(&[("cursor", cursor)])
        } else {
            request
                .query(&[("q", query)])
                .query(&[("limit", SEARCH_LIMIT)])
        };
        let mut response = request
            .send()
            .await
            .map_err(|_| "无法连接 ClawHub，请检查网络")?;
        if !response.status().is_success() {
            return Err(format!("ClawHub 返回 {}，请稍后重试", response.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| {
            if e.is_timeout() {
                "读取 ClawHub 响应超时"
            } else {
                "读取 ClawHub 响应失败"
            }
        })? {
            if body.len() + chunk.len() > 8 * 1024 * 1024 {
                return Err("ClawHub 响应过大".into());
            }
            body.extend_from_slice(&chunk);
        }
        Self::results(&body, plugin)
    }
    async fn install(&self, source: &str, plugin: bool, trusted: bool) -> Result<Installation> {
        let local = Path::new(source).is_absolute();
        let built = source.starts_with("xihe:");
        if !built && !local {
            Self::remote_ref(source)?
        }
        if !trusted {
            return Err("安装前请核对来源和权限".into());
        }
        let id = Uuid::new_v4().to_string();
        let dir = tempfile::Builder::new()
            .prefix(&id)
            .rand_bytes(0)
            .tempdir_in(self.root.join("packages"))
            .map_err(|e| e.to_string())?;
        let root = if local || built {
            let path = dir.path().join("content");
            fs::create_dir(&path).map_err(|e| e.to_string())?;
            if built {
                Self::builtin(&path, source)?
            } else {
                self.copy_local(source, &path)?
            }
            path
        } else {
            let remote = format!("clawhub:{source}");
            let parent = if plugin {
                self.claw(
                    dir.path(),
                    &[
                        "plugins",
                        "install",
                        &remote,
                        "--no-enable",
                        "--accept-capabilities",
                    ],
                )
                .await?;
                dir.path().join(".openclaw/extensions")
            } else {
                self.claw(dir.path(), &["skills", "install", source])
                    .await?;
                dir.path().join("workspace/skills")
            };
            fs::read_dir(parent)
                .map_err(|_| "OpenClaw 没有返回扩展目录")?
                .flatten()
                .map(|p| p.path())
                .find(|path| Package::load(path).is_ok())
                .ok_or("该扩展没有可识别的清单，暂不支持")?
        };
        let mut pkg = Package::load(&root)?;
        if pkg.info.plugin != plugin {
            return Err("请选择与目录一致的扩展类型".into());
        }
        pkg.info.source = source.into();
        pkg.info.publisher = if built {
            "Xihe"
        } else if local {
            "本机"
        } else {
            "ClawHub"
        }
        .into();
        if !pkg.entries.is_empty() && self.node.is_none() {
            pkg.missing.push("Node.js".into())
        }
        fs::write(
            dir.path().join("location"),
            root.strip_prefix(dir.path())
                .unwrap()
                .to_string_lossy()
                .as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        let addon = Addon {
            id,
            info: pkg.info,
            skills: pkg.skills.iter().map(|s| s.name.clone()).collect(),
            tools: pkg.declared,
            missing: pkg.missing,
        };
        Ok(Installation { addon, dir })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_icons_accept_clawhub_images_and_named_symbols() {
        let hash = "a1".repeat(32);
        for prefix in ["", "https://clawhub.ai"] {
            let row = json!({"package":{"name":"@example/tool","icon":format!("{prefix}/api/v1/skill-icons/{hash}")}});
            assert_eq!(
                Market::listing(&row, true).unwrap().icon.as_ref(),
                Some(&format!("/api/v1/skill-icons/{hash}"))
            );
            let skill = json!({"slug":"sky","icon":row["package"]["icon"]});
            assert_eq!(
                Market::listing(&skill, false).unwrap().icon,
                Market::listing(&row, true).unwrap().icon
            );
        }
        let symbol = json!({"slug":"sky","icon":"lucide:Globe"});
        assert_eq!(
            Market::listing(&symbol, false).unwrap().icon.as_deref(),
            Some("lucide:Globe")
        );
        let emoji = json!({"slug":"sky","metadata":{"emoji":"☔"}});
        assert_eq!(
            Market::listing(&emoji, false).unwrap().icon.as_deref(),
            Some("emoji:☔")
        );
        for path in [
            format!("https://elsewhere.test/api/v1/skill-icons/{hash}"),
            format!("/api/v1/skill-icons/{hash}?next=elsewhere"),
            "/api/v1/skill-icons/../file".into(),
        ] {
            let row = json!({"name":"@example/tool","icon":path});
            assert!(Market::listing(&row, true).unwrap().icon.is_none());
        }
    }

    #[test]
    fn parses_directory_and_keyword_results_without_losing_owners_or_cursors() {
        let raw = json!({"items":[
            {"slug":"weather","ownerHandle":"alpha","latestVersion":{"version":"1.2"}},
            {"slug":"weather","ownerHandle":"beta","tags":{"latest":"1.3"}},
            {"slug":"bad","install":{"kind":"github"}},
            {"slug":"../bad","ownerHandle":"alpha"}
        ], "nextCursor":"a+b/c="});
        let page = Market::results(&serde_json::to_vec(&raw).unwrap(), false).unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("a+b/c="));
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].source, "@alpha/weather");
        assert_eq!(page.items[0].version, "1.2");
        assert_eq!(page.items[1].source, "@beta/weather");
        assert_eq!(page.items[1].version, "1.3");
        assert!(!page.limited);
        let page = Market::results(
            br#"{"results":[{"package":{"name":"@beta/reader","latestVersion":"2"}}]}"#,
            true,
        )
        .unwrap();
        assert_eq!(page.items[0].source, "@beta/reader");
        assert_eq!(page.items[0].version, "2");
        assert!(page.items[0].plugin);
        assert!(page.next_cursor.is_none());
        let page = Market::results(br#"{"items":[],"nextCursor":"more"}"#, true).unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("more"));
        assert!(Market::results(br#"{"error":"bad"}"#, false).is_err());
    }

    #[tokio::test]
    #[ignore = "reads two public ClawHub pages per category"]
    async fn live_catalog_pages() {
        let dir = tempfile::tempdir().unwrap();
        let mut market = Market::new(dir.path().into());
        market.cli = None;
        for plugin in [false, true] {
            let first = market.search(plugin, "", None).await.unwrap();
            assert!(!first.items.is_empty());
            let cursor = first.next_cursor.as_deref().unwrap();
            let second = market.search(plugin, "", Some(cursor)).await.unwrap();
            assert!(
                second.items.iter().any(
                    |r| r.plugin == plugin && !first.items.iter().any(|i| i.source == r.source)
                )
            );
        }
    }
}
