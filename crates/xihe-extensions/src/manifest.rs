use super::*;

pub(super) struct Package {
    pub info: Listing,
    pub skills: Vec<Skill>,
    pub entries: Vec<PathBuf>,
    pub declared: Vec<String>,
    pub missing: Vec<String>,
    pub id: String,
}
pub(super) struct Skill {
    pub name: String,
    pub description: String,
    pub version: String,
    pub manual: bool,
    pub hidden: bool,
    pub dispatch: Option<String>,
    pub dispatch_only: bool,
    pub options: Vec<crate::shared::SkillOption>,
    pub tags: Vec<String>,
    pub requires_toolsets: Vec<String>,
    pub fallback_for_toolsets: Vec<String>,
    pub config: Vec<String>,
    pub requirements: crate::shared::ScriptRequirements,
    pub allowed: Vec<String>,
    pub missing: Vec<String>,
    pub root: PathBuf,
}

fn strings(v: &Value) -> Vec<String> {
    if let Some(value) = v.as_str() {
        return vec![value.to_owned()];
    }
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}
pub(super) fn read(root: &Path, name: &str) -> Result<String> {
    let path = inside(root, name)?;
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 256 * 1024 {
        return Err("扩展清单或技能超过 256 KB".into());
    }
    fs::read_to_string(path).map_err(|e| e.to_string())
}
fn metadata(root: &Path, name: &str) -> Result<Value> {
    serde_json::from_str(&read(root, name)?).map_err(|e| format!("无法读取 {name}，{e}"))
}

fn platform(os: &str) -> &str {
    match os {
        "darwin" | "macos" | "mac" | "osx" => "macos",
        "win32" | "windows" | "win" => "windows",
        other => other,
    }
}

// Only use JSON5 for object-valued metadata, never for the skill body.
pub(super) fn object(raw: &str) -> Option<Value> {
    if !raw.trim_start().starts_with('{') {
        return None;
    }
    let value: Value = serde_json::from_str(raw).ok().or_else(|| {
        if raw.matches(['{', '[']).count() > 256 {
            return None;
        }
        json5::from_str(raw).ok()
    })?;
    value.is_object().then_some(value)
}

fn public_options(config: &Value) -> Vec<crate::shared::SkillOption> {
    let mut options = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for option in config.as_array().into_iter().flatten().take(32) {
        let Some(key) = option["key"].as_str() else {
            continue;
        };
        let lower = key.to_ascii_lowercase();
        if key.is_empty()
            || key.len() > 128
            || !key
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            || [
                "password",
                "token",
                "secret",
                "credential",
                "api_key",
                "api-key",
                "apikey",
                "private_key",
            ]
            .iter()
            .any(|s| lower.contains(s))
            || option["secret"] == true
            || !seen.insert(key)
        {
            continue;
        }
        let label = option["prompt"]
            .as_str()
            .or_else(|| option["description"].as_str())
            .unwrap_or("")
            .chars()
            .take(180)
            .collect();
        let default = match &option["default"] {
            Value::String(s) => s.clone(),
            v @ (Value::Number(_) | Value::Bool(_)) => v.to_string(),
            _ => String::new(),
        };
        if default.len() <= 512 && !default.contains("PRIVATE KEY-----") {
            options.push(crate::shared::SkillOption {
                key: key.to_owned(),
                label,
                default,
            });
        }
    }
    options
}

impl Skill {
    pub(super) fn frontmatter(raw: &str) -> Result<(Value, &str)> {
        let (front, body) = raw
            .trim_start_matches('\u{feff}')
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .ok_or("SKILL.md 缺少 YAML 头部")?;
        // Compact JSON5 after "metadata:" can contain unquoted keys with
        // no following space, which the YAML scanner itself would reject.
        let mut normalized = std::borrow::Cow::Borrowed(front);
        for line in front.lines() {
            if let Some(meta) = line.strip_prefix("metadata:").and_then(object) {
                normalized =
                    std::borrow::Cow::Owned(front.replacen(line, &format!("metadata: {meta}"), 1));
                break;
            }
        }
        let mut doc: Value =
            yaml_serde::from_str(&normalized).map_err(|e| format!("技能格式不正确，{e}"))?;
        if let Some(meta) = doc["metadata"].as_str().and_then(object) {
            doc["metadata"] = meta;
        }
        Ok((doc, body))
    }

    pub(super) fn metadata(doc: &Value) -> &Value {
        let meta = &doc["metadata"];
        meta.get("openclaw")
            .or_else(|| meta.get("hermes"))
            .or_else(|| meta.get("clawdbot"))
            .or_else(|| meta.get("clawdis"))
            .unwrap_or(meta)
    }

    pub fn parse(root: &Path) -> Result<Self> {
        Self::parse_text(root, &read(root, "SKILL.md")?)
    }

    pub(super) fn parse_text(root: &Path, text: &str) -> Result<Self> {
        let raw = text.replace("\r\n", "\n");
        let (doc, body) = Self::frontmatter(&raw)?;
        let ext = Self::metadata(&doc);
        let name = doc["name"]
            .as_str()
            .ok_or("请补充技能名称")?
            .trim()
            .to_owned();
        let description = doc["description"]
            .as_str()
            .ok_or("请补充技能描述")?
            .to_string();
        if name.is_empty()
            || name.chars().count() > 64
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            || name.starts_with('.')
            || description.trim().is_empty()
            || description.len() > 4096
            || body.trim().is_empty()
        {
            return Err("技能名限 64 字，可用文字、数字、连字符、下划线和非开头的点。说明限 4 KB，正文不能为空".into());
        }
        let mut allowed = match &doc["allowed-tools"] {
            Value::Null => vec![],
            Value::String(names) => names
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
            Value::Array(names) => names
                .iter()
                .map(|v| v.as_str().map(String::from).ok_or("工具名必须为文本"))
                .collect::<std::result::Result<Vec<_>, _>>()?,
            _ => return Err("allowed-tools 须为工具名列表或空格分隔的名称".into()),
        };
        let dispatch = match doc["command-dispatch"].as_str() {
            None => None,
            Some("tool") => {
                let tool = doc["command-tool"]
                    .as_str()
                    .ok_or("工具直调缺少 command-tool")?
                    .to_owned();
                if !doc["command-arg-mode"].is_null() && doc["command-arg-mode"] != "raw" {
                    return Err("仅支持 raw 命令参数".into());
                }
                if doc["allowed-tools"].is_null() {
                    allowed.push(tool.clone())
                }
                if !allowed.contains(&tool) {
                    return Err("直调工具不在 allowed-tools 内".into());
                }
                Some(tool)
            }
            _ => return Err("不支持的 command-dispatch".into()),
        };
        super::skills::validate_tools(&allowed)?;
        let hermes = &doc["metadata"]["hermes"];
        let mut tags = strings(&hermes["tags"]);
        tags.extend(strings(&hermes["category"]));
        tags.extend(strings(&doc["tags"]));
        tags.retain(|t| !t.trim().is_empty() && t.len() <= 128);
        tags.truncate(32);
        let mut missing = Vec::new();
        let req = &ext["requires"];
        let mut platforms = strings(&ext["os"]);
        if platforms.is_empty() {
            platforms = strings(&doc["platforms"])
        }
        if !platforms.is_empty()
            && !platforms
                .iter()
                .any(|p| platform(&p.to_ascii_lowercase()) == env::consts::OS)
        {
            missing.push(format!("仅支持 {}", platforms.join("/")))
        }
        let mut config = vec![];
        if ext["always"] != true {
            for list in [
                &doc["required_environment_variables"],
                &ext["required_environment_variables"],
            ] {
                if let Some(names) = list.as_array() {
                    for value in names {
                        let name = value
                            .as_str()
                            .or_else(|| value["name"].as_str())
                            .unwrap_or_default();
                        if !name.is_empty()
                            && !name.contains(['=', '\0'])
                            && env::var_os(name).is_none()
                        {
                            missing.push(name.to_owned());
                        }
                    }
                }
            }
            missing.extend(
                strings(&req["bins"])
                    .into_iter()
                    .filter(|bin| binary(bin).is_none()),
            );
            let any = strings(&req["anyBins"]);
            if !any.is_empty() && !any.iter().any(|b| binary(b).is_some()) {
                missing.push(any.join(" 或 "))
            }
            missing.extend(
                strings(&req["env"])
                    .into_iter()
                    .filter(|name| !name.contains(['=', '\0']) && env::var_os(name).is_none()),
            );
            config = strings(&req["config"]);
        }
        Ok(Self {
            name,
            description,
            version: ext["version"]
                .as_str()
                .or_else(|| doc["metadata"]["version"].as_str())
                .or_else(|| doc["version"].as_str())
                .unwrap_or_default()
                .into(),
            allowed,
            manual: doc["disable-model-invocation"] == true,
            hidden: doc["user-invocable"] == false,
            dispatch_only: dispatch.is_some() && doc["allowed-tools"].is_null(),
            dispatch,
            options: public_options(&hermes["config"]),
            tags,
            config,
            requirements: crate::shared::ScriptRequirements::parse(
                &doc["metadata"]["xihe"]["requires"],
            )?,
            requires_toolsets: strings(&hermes["requires_toolsets"]),
            fallback_for_toolsets: strings(&hermes["fallback_for_toolsets"]),
            missing,
            root: root.to_owned(),
        })
    }
}

impl Package {
    pub(super) fn plugin_manifest(root: &Path) -> Option<Result<Value>> {
        let name = [
            "openclaw.plugin.json",
            "plugin.json",
            ".claude-plugin/plugin.json",
            ".codex-plugin/plugin.json",
            ".cursor-plugin/plugin.json",
        ]
        .into_iter()
        .find(|f| root.join(f).is_file())?;
        Some(metadata(root, name))
    }

    pub fn load(root: &Path) -> Result<Self> {
        Self::parse(root, true)
    }

    pub(super) fn parse(root: &Path, include_skills: bool) -> Result<Self> {
        if let Some(manifest) = Self::plugin_manifest(root) {
            let native = root.join("openclaw.plugin.json").is_file();
            let mut manifest = manifest?;
            if !native {
                if !manifest.is_object() {
                    return Err("插件包清单格式错误".into());
                }
                if !manifest["id"].is_string() {
                    manifest["id"] = manifest["name"].clone()
                }
                if let Some(path) = manifest["skills"].as_str() {
                    manifest["skills"] = json!([path]);
                }
                if manifest["skills"].is_null() && root.join("skills").is_dir() {
                    manifest["skills"] = json!(["skills"])
                }
            }
            let id = manifest["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("插件缺少 id")?
                .to_string();
            if native && !manifest["configSchema"].is_object() {
                return Err("插件缺少 configSchema".into());
            }
            let package = if native && root.join("package.json").is_file() {
                metadata(root, "package.json")?
            } else {
                Value::Null
            };
            // ClawPack releases can omit TypeScript sources entirely.
            let runtime = strings(&package["openclaw"]["runtimeExtensions"]);
            let paths = if runtime.is_empty() {
                strings(&package["openclaw"]["extensions"])
            } else {
                runtime
            };
            let entries = paths
                .into_iter()
                .map(|path| inside(root, &path))
                .collect::<Result<Vec<_>>>()?;
            let mut skills = vec![];
            for folder in strings(&manifest["skills"])
                .into_iter()
                .filter(|_| include_skills)
            {
                let mut dir = inside(root, &folder)?;
                if dir.ends_with("SKILL.md") {
                    dir.pop();
                }
                if dir.join("SKILL.md").is_file() {
                    skills.push(Skill::parse(&dir)?)
                } else {
                    for sub in fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
                        if sub.file_type().is_ok_and(|t| t.is_dir())
                            && sub.path().join("SKILL.md").is_file()
                        {
                            skills.push(Skill::parse(&sub.path())?)
                        }
                    }
                }
            }
            let mut missing = vec![];
            let declared = strings(&manifest["contracts"]["tools"]);
            if include_skills && skills.is_empty() {
                if entries.is_empty() {
                    missing.push("当前只支持工具插件和含技能的插件包".into())
                } else if declared.is_empty()
                    && manifest["contracts"]
                        .as_object()
                        .is_some_and(|c| !c.is_empty())
                {
                    missing.push("该插件声明的能力需要 OpenClaw Gateway".into());
                }
            }
            let info = Listing {
                plugin: true,
                name: manifest["name"].as_str().unwrap_or(&id).to_owned(),
                summary: manifest["description"]
                    .as_str()
                    .or_else(|| package["description"].as_str())
                    .unwrap_or("")
                    .into(),
                version: manifest["version"]
                    .as_str()
                    .or_else(|| package["version"].as_str())
                    .unwrap_or("")
                    .into(),
                ..Default::default()
            };
            Ok(Self {
                id,
                info,
                entries,
                skills,
                missing,
                declared,
            })
        } else {
            if !include_skills {
                return Err("插件清单缺失".into());
            }
            let skill = Skill::parse(root)?;
            let version = metadata(root, ".clawhub/origin.json")
                .ok()
                .and_then(|d| d["installedVersion"].as_str().map(String::from))
                .unwrap_or_default();
            let info = Listing {
                name: skill.name.clone(),
                summary: skill.description.clone(),
                version: if version.is_empty() {
                    skill.version.clone()
                } else {
                    version
                },
                ..Default::default()
            };
            Ok(Self {
                id: skill.name.clone(),
                info,
                entries: vec![],
                declared: vec![],
                missing: skill.missing.clone(),
                skills: vec![skill],
            })
        }
    }
}
