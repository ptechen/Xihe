//! 受信宿主定义工具和权限。外部请求只能选择已授权的配置名。
use super::*;
use crate::ToolRegistry;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Entry {
    Command {
        stdin: Option<String>,
        program: PathBuf,
        args: Vec<String>,
        description: String,
    },
    Script {
        relative: PathBuf,
        sha256: String,
        description: String,
    },
    Browser {
        node: PathBuf,
        recipe: super::web::Recipe,
    },
    Page {
        chrome: PathBuf,
        url: String,
    },
    Search {
        endpoint: String,
        key: String,
    },
    Mcp {
        program: PathBuf,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        remote: String,
        #[serde(default)]
        item: McpKind,
        #[serde(default)]
        modern: bool,
    },
    McpHttp {
        url: String,
        remote: String,
        #[serde(default)]
        item: McpKind,
        #[serde(default)]
        header_env: BTreeMap<String, String>,
        #[serde(default)]
        modern: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Imported {
    path: PathBuf,
    version: String,
    compatibility: Option<String>,
    #[serde(default)]
    references: Vec<String>,
}

/// 一份由宿主提供的白名单。未列入 allow 的工具不会被注册。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskProfile {
    allow: BTreeSet<String>,
    #[serde(default)]
    external: BTreeMap<String, Entry>,
    skill: Option<Imported>,
}

/// 已通过依赖与版本核对的单次执行环境。
pub struct PreparedTask {
    /// 本次可见工具。
    pub tools: ToolRegistry,
    /// 任务与技能授权的交集。
    pub limits: Guardrails,
    /// 本次选中的技能正文和批准的引用。
    pub instructions: String,
    /// 注入执行上下文的外部技能名。
    pub skill: Option<String>,
}

impl Default for TaskProfile {
    fn default() -> Self {
        Self {
            allow: ["read_file", "search_files", "write_file"]
                .map(String::from)
                .into(),
            external: BTreeMap::new(),
            skill: None,
        }
    }
}

impl TaskProfile {
    // Approval metadata comes from the exact tool binding, never from model arguments.
    #[cfg(feature = "openai")]
    pub(super) fn network_target(&self, tool: &str) -> Option<serde_json::Value> {
        match self.external.get(tool)? {
            Entry::Search { endpoint, .. } => Some(serde_json::json!({"url":endpoint})),
            Entry::Page { url, .. } => Some(serde_json::json!({"url":url})),
            Entry::Browser { recipe, .. } => Some(recipe.approval_target()),
            _ => None,
        }
    }

    /// 创建完整的工具注册表。调用者仍须使用返回的执行权限。
    pub async fn prepare(
        &self,
        task: &TaskSpec,
        workspace: &Workspace,
    ) -> io::Result<PreparedTask> {
        let mut tools = workspace.tools();
        let visible: BTreeSet<_> = task.tools.intersection(&self.allow).cloned().collect();
        let mut limits = task.limits()?.allow_tools(visible.iter().cloned());
        if self.external.len() > 32 {
            return Err(invalid("too many external tools"));
        }
        for (name, entry) in &self.external {
            if tools.contains(name) || crate::Skill::sequence([name]).is_none() {
                return Err(invalid("invalid or reserved tool name"));
            }
            if !visible.contains(name) {
                continue;
            }
            let timeout = Duration::from_secs(20);
            match entry {
                Entry::Command {
                    program,
                    args,
                    description,
                    stdin,
                } => {
                    let command = Program::restricted(program, args.clone(), timeout)?;
                    let mut tool = HostCommand::new(name, description, command, workspace.clone());
                    if let Some(file) = stdin {
                        if !task.files.contains_key(file) {
                            return Err(invalid("missing command input"));
                        }
                        tool = tool.with_stdin(file.clone());
                    }
                    tools.register(tool);
                }
                Entry::Script {
                    relative,
                    sha256,
                    description,
                } => {
                    let source = self
                        .skill
                        .as_ref()
                        .ok_or_else(|| invalid("missing script owner"))?;
                    let mut skill = SkillDirectory::open(&source.path)?;
                    skill.enable(Some(&source.version));
                    let text = skill.script(relative, sha256)?;
                    let command = Program::restricted("/bin/sh", vec!["-c".into(), text], timeout)?;
                    tools.register(HostCommand::new(
                        name,
                        description,
                        command,
                        workspace.clone(),
                    ));
                }
                Entry::Browser { node, recipe } => {
                    tools.register(recipe.bind(name, node, workspace.clone())?);
                }
                Entry::Page { chrome, url } => {
                    tools.register(BrowserPage::new(chrome, name, url, workspace.clone())?);
                }
                Entry::Search { endpoint, key } => {
                    if name != "web_search" {
                        return Err(invalid("search name must be web_search"));
                    }
                    tools.register(WebSearch::new(endpoint, key, workspace.clone())?);
                }
                Entry::Mcp {
                    program,
                    args,
                    env,
                    remote,
                    item,
                    modern,
                } => {
                    let program =
                        Program::new(program, args.clone(), timeout)?.with_env(env.clone())?;
                    let client = if *modern {
                        McpClient::discover(program).await?
                    } else {
                        McpClient::connect(program).await?
                    };
                    client.register_item(&mut tools, *item, remote, name, false)?;
                }
                Entry::McpHttp {
                    url,
                    remote,
                    item,
                    header_env,
                    modern,
                } => {
                    let mut http = McpHttp::new(url, timeout)?;
                    for (header, key) in header_env {
                        let value =
                            std::env::var(key).map_err(|_| invalid("missing host MCP header"))?;
                        http = http.with_header(header, &value)?;
                    }
                    let client = if *modern {
                        McpClient::discover_http(http).await?
                    } else {
                        McpClient::connect_http(http).await?
                    };
                    client.register_item(&mut tools, *item, remote, name, false)?;
                }
            }
        }
        if visible.iter().any(|name| !tools.contains(name)) {
            return Err(invalid("unknown tool in profile"));
        }
        let mut instructions = String::new();
        let mut skill = None;
        if let Some(source) = &self.skill {
            let mut imported = SkillDirectory::open(&source.path)?;
            imported.enable(Some(&source.version));
            let active = imported.activate(&limits, &tools, |c| {
                source.compatibility.as_deref() == Some(c)
            })?;
            limits = active.limits;
            instructions = active.body;
            for path in &source.references {
                instructions.push('\n');
                instructions.push_str(&imported.resource(path)?);
                if instructions.len() > 131072 {
                    return Err(invalid("oversize skill"));
                }
            }
            skill = Some(imported.name().to_owned());
        }
        for name in tools.names() {
            if limits.check_tool(&name).is_err() {
                tools.unregister(&name);
            }
        }
        Ok(PreparedTask {
            tools,
            limits,
            instructions,
            skill,
        })
    }

    /// 工作台的任务从宿主授权生成，不从模型提示生成。
    pub fn allowed(&self) -> BTreeSet<String> {
        self.allow.clone()
    }
}
