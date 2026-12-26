use super::*;
use std::path::Path;
use xihe_ecs_agent::agent_host::desk::{self, TaskBoard, TaskService};

// Only fixed, read-only diagnostics run in the OS command sandbox. The language
// model supplies neither a program nor arguments. Writes stay in the task copy.
fn profiles() -> Value {
    let mut profiles =
        json!({"default":{"profile":{"allow":["read_file","search_files","write_file"]}}});
    for (name, program, args, label) in [
        (
            "system",
            "/usr/bin/uname",
            vec!["-sm"],
            "读取系统与处理器类型",
        ),
        (
            "sort_lines",
            "/usr/bin/sort",
            vec!["-u"],
            "对 source.txt 的行排序并去重",
        ),
        (
            "count_lines",
            "/usr/bin/wc",
            vec!["-l"],
            "统计 source.txt 的换行符数",
        ),
        ("clock", "/bin/date", vec!["-u"], "读取 UTC 时间"),
    ] {
        profiles[name] = json!({"profile":{"allow":["read_file","search_files","write_file",name],
            "external":{(name):{"kind":"command","program":program,"args":args,"stdin":matches!(name,"sort_lines"|"count_lines").then_some("source.txt"),"description":label}}}});
    }
    profiles
}

impl State {
    pub(super) fn task_board(&mut self, root: &Path, id: &str) -> Result<&desk::Desk> {
        let model = self.model(id)?;
        let file = Uuid::parse_str(id).map_err(|_| "请使用工作台新建的模型连接")?;
        let key = self.keys.get(id);
        if model.needs_key && key.is_none() {
            return Err("请在模型服务重新输入凭据".into());
        }
        if !self.boards.contains_key(id) {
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
                profiles(),
            )
            .map_err(|e| format!("无法打开看板，{e}"))?;
            self.boards.insert(id.to_owned(), desk);
        }
        Ok(&self.boards[id])
    }
}
impl Workspace {
    #[cfg(all(unix, desktop))]
    pub(crate) fn keep_alive(&self) -> bool {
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
                .task_board(&root, &id.to_string())
                .and_then(|d| d.advance().map_err(|e| e.to_string()))
            {
                eprintln!("任务看板暂停调度，{e}");
            }
        }
        Ok(())
    }
    pub(super) fn board(&self, model: &str, action: BoardAction) -> Result<Value> {
        let root = self.board_root()?;
        let mut s = self.lock()?;
        let mut request = desk::Request {
            event: Uuid::new_v4().to_string(),
            ..Default::default()
        };
        match action {
            BoardAction::List => {}
            BoardAction::Create {
                agent,
                question,
                source,
                profile,
                after,
            } => {
                let a = s.bound(&agent, model)?;
                let role = self.role(a)?;
                if question.trim().is_empty()
                    || !matches!(
                        profile.as_str(),
                        "default" | "clock" | "system" | "sort_lines" | "count_lines"
                    )
                {
                    return Err("请检查任务和权限".into());
                }
                request.question = format!("【{}】{question}\n\n{role}", a.name);
                if request.question.len() > 8192 || source.len() > 65536 {
                    return Err("任务和工作空间角色文件合计限 8 KiB，资料限 64 KiB".into());
                }
                request.action = "submit".into();
                request.source = source;
                request.profile = profile;
                s.task_board(&root, model)?
                    .enqueue(request, &after)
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
                s.task_board(&root, model)?
                    .handle(desk::Channel::Web, request)
                    .map_err(|e| format!("请刷新后核对状态，{e}"))?;
            }
        }
        let d = s.task_board(&root, model)?;
        d.advance().map_err(|e| e.to_string())?;
        let board: BoardSnapshot = serde_json::from_value(d.snapshot().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        Ok(json!(board))
    }
}
