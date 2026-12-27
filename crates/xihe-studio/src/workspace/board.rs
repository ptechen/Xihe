use super::*;
use std::path::Path;
use xihe_ecs_agent::agent_host::desk::{self, TaskBoard, TaskService};

// Only fixed, read-only diagnostics run in the OS command sandbox. The language
// model supplies neither a program nor arguments. Writes stay in the task copy.
struct FixedCommand {
    name: &'static str,
    program: &'static str,
    argument: &'static str,
    description: &'static str,
}

fn available_commands() -> impl Iterator<Item = FixedCommand> {
    use xihe_ecs_agent::agent_tasks::Program;
    [
        FixedCommand {
            name: "system",
            program: "/usr/bin/uname",
            argument: "-sm",
            description: "读取系统与处理器类型",
        },
        FixedCommand {
            name: "sort_lines",
            program: "/usr/bin/sort",
            argument: "-u",
            description: "对 source.txt 的行排序并去重",
        },
        FixedCommand {
            name: "count_lines",
            program: "/usr/bin/wc",
            argument: "-l",
            description: "统计 source.txt 的换行符数",
        },
        FixedCommand {
            name: "clock",
            program: "/bin/date",
            argument: "-u",
            description: "读取 UTC 时间",
        },
    ]
    .into_iter()
    .filter(|cmd| {
        // Use the same preflight as the worker. This never starts a process.
        Program::restricted(
            cmd.program,
            vec![cmd.argument.to_owned()],
            std::time::Duration::from_secs(20),
        )
        .is_ok()
    })
}

pub(super) fn command_names() -> Vec<String> {
    available_commands().map(|c| c.name.to_owned()).collect()
}

fn profiles() -> Value {
    let mut profiles =
        json!({"default":{"profile":{"allow":["read_file","search_files","write_file"]}}});
    for FixedCommand {
        name,
        program,
        argument,
        description,
    } in available_commands()
    {
        let stdin = matches!(name, "sort_lines" | "count_lines").then_some("source.txt");
        profiles[name] = json!({"profile":{
            "allow":["read_file","search_files","write_file",name],
            "external":{(name):{"kind":"command","program":program,"args":[argument],"stdin":stdin,"description":description}}
        }});
    }
    profiles
}

pub(super) trait BoardPermissions {
    fn approved_profile(
        &self,
        market: &Market,
        agent: &str,
        model: &str,
        kind: &str,
    ) -> Result<String>;
    fn catalog(&self, market: &Market, model: &str) -> Value;
}
impl BoardPermissions for Library {
    fn approved_profile(
        &self,
        market: &Market,
        agent: &str,
        model: &str,
        kind: &str,
    ) -> Result<String> {
        match kind {
            "" | "default" => Ok("default".into()),
            "clock" | "sort_lines" | "count_lines" | "system" => available_commands()
                .find(|c| c.name == kind)
                .map(|c| c.name.to_owned())
                .ok_or_else(|| "当前平台缺少该系统命令或隔离运行环境".to_string()),
            "browser" | "search" => {
                let c = &self
                    .desk(agent, model)
                    .ok_or("请先配置此智能体的工具")?
                    .connections;
                let entry = market.research_entry(kind, c)?;
                Ok(scope_name(agent, kind, &entry))
            }
            _ => Err("未知工具权限".into()),
        }
    }
    fn catalog(&self, market: &Market, model: &str) -> Value {
        let mut list = profiles();
        for d in self.desks.iter().filter(|d| d.model == model) {
            for (kind, tool) in [("search", "web_search"), ("browser", "read_page")] {
                if let Ok(entry) = market.research_entry(kind, &d.connections) {
                    let name = scope_name(&d.agent, kind, &entry);
                    list[name] = json!({"profile":{"allow":["read_file","search_files","write_file",tool],"external":{(tool):entry}}});
                }
            }
        }
        list
    }
}
fn scope_name(agent: &str, kind: &str, entry: &Value) -> String {
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(json!([agent, entry]).to_string()));
    format!("{kind}_{}", &digest[..40])
}

impl State {
    pub(super) fn task_board(
        &mut self,
        root: &Path,
        id: &str,
        market: &Market,
    ) -> Result<&desk::Desk> {
        let model = self.model(id)?;
        let file = Uuid::parse_str(id).map_err(|_| "请使用工作台新建的模型连接")?;
        let key = self.keys.get(id);
        if model.needs_key && key.is_none() {
            return Err("请在模型服务重新输入凭据".into());
        }
        let catalog = self.saved.data.catalog(market, id);
        if let Some(board) = self.boards.get(id) {
            board.studio_profiles(catalog).map_err(|e| e.to_string())?;
        } else {
            let local = model.validate()?;
            let config = json!({"model":model.name,"base":model.base,"local":local,"anthropic":model.anthropic,"bearer":model.bearer,"key":key});
            let binary = std::env::current_exe().map_err(|e| e.to_string())?;
            #[cfg(test)]
            let binary = std::env::var_os("XIHE_TEST_WORKER")
                .map(PathBuf::from)
                .unwrap_or(binary);
            let desk = desk::Desk::studio(
                &root.join(format!("{file}.sqlite")),
                &binary,
                config,
                catalog,
            )
            .map_err(|e| format!("无法打开看板，{e}"))?;
            self.boards.insert(id.to_owned(), desk);
        }
        Ok(&self.boards[id])
    }
}
impl Workspace {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    /// Whether the desktop service should stay alive after the last window closes.
    pub fn keep_alive(&self) -> bool {
        self.lock().is_ok_and(|s| s.saved.data.background)
    }
    pub(super) fn board_root(&self) -> Result<PathBuf> {
        let root = self.root.join("boards");
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        Ok(root)
    }
    pub(super) fn advance_boards(&self) -> Result<()> {
        let root = self.board_root()?;
        let mut s = self.lock()?;
        let ids = s
            .saved
            .data
            .models
            .iter()
            .filter(|m| !m.needs_key || s.keys.contains_key(&m.id))
            .filter_map(|m| Uuid::parse_str(&m.id).ok())
            .filter(|id| root.join(format!("{id}.sqlite")).is_file())
            .collect::<Vec<_>>();
        for id in ids {
            if let Err(e) = s
                .task_board(&root, &id.to_string(), &self.market)
                .and_then(|d| d.advance().map_err(|e| e.to_string()))
            {
                eprintln!("任务看板暂停调度，{e}");
            }
        }
        Ok(())
    }
    // Never send a cross-model decision to the chat picker’s current connection.
    fn inbox_boards(&self, active: &str) -> Result<Value> {
        let root = self.board_root()?;
        let mut s = self.lock()?;
        let models = s
            .saved
            .data
            .models
            .iter()
            .filter(|m| {
                m.id == active
                    || Uuid::parse_str(&m.id)
                        .is_ok_and(|id| root.join(format!("{id}.sqlite")).is_file())
            })
            .map(|m| (m.id.clone(), m.name.clone()))
            .collect::<Vec<_>>();
        let mut inbox = BoardSnapshot::default();
        for (id, name) in models {
            let result = s.task_board(&root, &id, &self.market).and_then(|b| {
                b.advance().map_err(|e| e.to_string())?;
                let snapshot = b.snapshot().map_err(|e| e.to_string())?;
                serde_json::from_value::<BoardSnapshot>(snapshot).map_err(|e| e.to_string())
            });
            match result {
                Ok(board) => {
                    for mut row in board.tasks {
                        if id != active
                            && !matches!(row.state.as_str(), "approval" | "review" | "suspended")
                        {
                            continue;
                        }
                        row.origin_model = id.clone();
                        inbox.tasks.push(row)
                    }
                }
                Err(e) => inbox.unavailable.push(format!("{name} · {e}")),
            }
        }
        Ok(json!(inbox))
    }

    pub(super) fn board(&self, model: &str, action: BoardAction) -> Result<Value> {
        if matches!(action, BoardAction::Inbox) {
            return self.inbox_boards(model);
        }
        let root = self.board_root()?;
        let mut s = self.lock()?;
        let mut request = desk::Request {
            event: Uuid::new_v4().to_string(),
            ..Default::default()
        };
        match action {
            BoardAction::List | BoardAction::Inbox => {}
            BoardAction::Create {
                agent,
                question,
                source,
                profile,
                after,
                rule,
                expected,
            } => {
                let a = s.bound(&agent, model)?;
                let role = self.role(a)?;
                if question.trim().is_empty() || profile.is_empty() {
                    return Err("请检查任务和权限".into());
                }
                request.question = format!("【{}】{question}\n\n{role}", a.name);
                if request.question.len() > 8192 || source.len() > 65536 {
                    return Err("任务和工作空间角色文件合计限 8 KiB，资料限 64 KiB".into());
                }
                let check = if rule.is_empty() && expected.is_empty() {
                    None
                } else {
                    Some(
                        desk::Expected::new(&rule, &expected)
                            .map_err(|_| "请填写有效的验收标准，限 4 KiB")?,
                    )
                };
                request.action = "submit".into();
                request.source = source;
                request.profile =
                    s.saved
                        .data
                        .approved_profile(&self.market, &agent, model, &profile)?;
                s.task_board(&root, model, &self.market)?
                    .enqueue_checked(request, &after, check)
                    .map_err(|e| format!("任务没有入队，{e}"))?;
            }
            BoardAction::Decide {
                id,
                revision,
                decision,
            } => {
                if !matches!(
                    decision.as_str(),
                    "approve" | "deny" | "accept" | "reject" | "resume" | "cancel"
                ) {
                    return Err("不支持的决定".into());
                }
                request.key = id;
                request.revision = Some(revision);
                request.action = decision;
                s.task_board(&root, model, &self.market)?
                    .handle(desk::Channel::Web, request)
                    .map_err(|e| format!("请刷新后核对状态，{e}"))?;
            }
        }
        let d = s.task_board(&root, model, &self.market)?;
        d.advance().map_err(|e| e.to_string())?;
        let board: BoardSnapshot = serde_json::from_value(d.snapshot().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        Ok(json!(board))
    }
}

#[test]
fn fixed_tools_require_the_same_backend_for_display_grants_and_execution() {
    let dir = tempfile::tempdir().unwrap();
    let host = Workspace::open(dir.path().to_owned()).unwrap();
    let snapshot: Snapshot = serde_json::from_value(host.snapshot().unwrap()).unwrap();
    let library = &snapshot.data;
    let catalog = library.catalog(&host.market, "m");
    let permits = |name| {
        library
            .approved_profile(&host.market, "main", "m", name)
            .is_ok()
    };
    let sandbox = if cfg!(target_os = "macos") {
        Path::new("/usr/bin/sandbox-exec").is_file()
    } else if cfg!(target_os = "linux") {
        Path::new("/usr/bin/bwrap").is_file()
    } else {
        false
    };
    for (name, program) in [
        ("system", "/usr/bin/uname"),
        ("sort_lines", "/usr/bin/sort"),
        ("count_lines", "/usr/bin/wc"),
        ("clock", "/bin/date"),
    ] {
        let expected = sandbox && Path::new(program).is_file();
        assert_eq!(
            snapshot.board_commands.iter().any(|v| v == name),
            expected,
            "{name}"
        );
        assert_eq!(catalog.get(name).is_some(), expected, "{name}");
        assert_eq!(permits(name), expected, "{name}");
    }
    assert!(permits("default"));
    assert!(!permits("arbitrary-command"));
}
