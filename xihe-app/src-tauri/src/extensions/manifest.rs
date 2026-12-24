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
    pub instructions: String,
    pub manual: bool,
    pub missing: Vec<String>,
    pub root: PathBuf,
}

fn strings(v: &Value) -> Vec<String> {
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

impl Skill {
    pub(super) fn frontmatter(raw: &str) -> Result<(Value, &str)> {
        let (front, body) = raw
            .trim_start_matches('\u{feff}')
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .ok_or("SKILL.md 缺少 YAML 头部")?;
        let doc: Value = yaml_serde::from_str(front).map_err(|e| format!("技能格式不正确，{e}"))?;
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
        let raw = read(root, "SKILL.md")?.replace("\r\n", "\n");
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
            || name.contains(['\n', '/'])
            || description.is_empty()
            || body.trim().is_empty()
        {
            return Err("请检查技能名称、说明和正文".into());
        }
        let mut missing = Vec::new();
        let req = &ext["requires"];
        if ext["always"] != true {
            let mut platforms = strings(&ext["os"]);
            if platforms.is_empty() {
                platforms = strings(&doc["platforms"]);
            }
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
            let os = match env::consts::OS {
                "macos" => "darwin",
                "windows" => "win32",
                other => other,
            };
            if !platforms.is_empty() && !platforms.iter().any(|p| p == os) {
                missing.push(format!("仅支持 {}", platforms.join("/")))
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
            missing.extend(strings(&req["config"]));
        }
        Ok(Self {
            name,
            description,
            instructions: body.trim().into(),
            manual: doc["disable-model-invocation"] == true,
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
            for folder in strings(&manifest["skills"]) {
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
            if skills.is_empty() {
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
            let skill = Skill::parse(root)?;
            let version = metadata(root, ".clawhub/origin.json")
                .ok()
                .and_then(|d| d["installedVersion"].as_str().map(String::from))
                .unwrap_or_default();
            let info = Listing {
                name: skill.name.clone(),
                summary: skill.description.clone(),
                version,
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
