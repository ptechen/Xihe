use super::*;
use crate::{FnTool, ToolOutcome, ToolRegistry};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
};

struct Files {
    dir: tempfile::TempDir,
    paths: BTreeMap<String, usize>,
    initial: BTreeMap<String, String>,
    writable: BTreeSet<String>,
    receipts: BTreeMap<String, Value>,
}

/// 每项任务独占的新目录。宿主只传入快照，模型永远不能指定真实文件名。
#[derive(Clone)]
pub struct Workspace(Arc<Mutex<Files>>);

/// 在运行结束后从本次工作区读回，不能由模型反序列化提交。
#[derive(Debug)]
pub struct Evidence {
    /// 终态文件内容。
    pub files: BTreeMap<String, String>,
    /// 发生净变化的逻辑路径。
    pub changed: BTreeSet<String>,
    /// 受信工具在本次调用完成后记录的结果。
    pub receipts: BTreeMap<String, Value>,
}

impl Files {
    fn read(&self, name: &str) -> io::Result<String> {
        let id = self
            .paths
            .get(name)
            .ok_or_else(|| invalid("unknown file"))?;
        fs::read_to_string(self.dir.path().join(id.to_string()))
    }
}

impl Workspace {
    /// 重建一次任务，初始文件在后续试验中不会共享。
    pub fn new(task: &TaskSpec) -> io::Result<Self> {
        task.validate()?;
        let dir = tempfile::tempdir()?;
        let mut paths = BTreeMap::new();
        for (name, content) in &task.files {
            let id = paths.len();
            fs::write(dir.path().join(id.to_string()), content)?;
            paths.insert(name.clone(), id);
        }
        Ok(Self(Arc::new(Mutex::new(Files {
            dir,
            paths,
            initial: task.files.clone(),
            writable: task.writable.clone(),
            receipts: BTreeMap::new(),
        }))))
    }

    /// 限定逻辑名的 UTF-8 文件读取。
    pub fn read(&self, name: &str) -> io::Result<String> {
        self.0.lock().unwrap().read(name)
    }

    /// 原子替换授权的任务副本。不能覆盖宿主文件。
    pub fn write(&self, name: &str, content: &str) -> io::Result<()> {
        use std::io::Write;
        let mut w = self.0.lock().unwrap();
        if !w.writable.contains(name) || content.len() > 65536 {
            return Err(invalid("write denied"));
        }
        let id = w.paths.get(name).copied().unwrap_or(w.paths.len());
        let mut file = tempfile::NamedTempFile::new_in(w.dir.path())?;
        file.write_all(content.as_bytes())?;
        file.persist(w.dir.path().join(id.to_string()))?;
        w.paths.insert(name.to_owned(), id);
        Ok(())
    }

    /// 单任务运行时使用的同步验收器。只对终态、无工具错误或拒绝的经验给出正反馈。
    /// 每个实例应绑定到独占此工作区的一项任务。
    pub fn evaluator(
        &self,
        rule: Rule,
    ) -> io::Result<
        impl Fn(crate::Entity, &crate::Experience, &str) -> Option<crate::Feedback>
        + Send
        + Sync
        + 'static,
    > {
        rule.validate()?;
        let workspace = self.clone();
        Ok(
            move |_: crate::Entity, experience: &crate::Experience, answer: &str| {
                if !experience.finished || experience.control {
                    return None;
                }
                if experience.tool_errors != 0 || experience.spend.denied != 0 {
                    return Some(crate::Feedback::Rejected);
                }
                rule.verify(answer, &workspace.evidence().ok()?)
                    .ok()?
                    .feedback()
            },
        )
    }

    /// 新调用开始时清除旧凭据。中断时保持缺失，不能误认成 JSON null。
    pub(super) fn invalidate(&self, name: &str) {
        self.0.lock().unwrap().receipts.remove(name);
    }

    /// 工具实现提交结果。未将该能力注册给 Agent。
    pub fn record(&self, name: &str, value: Value) {
        self.0
            .lock()
            .unwrap()
            .receipts
            .insert(name.to_owned(), value);
    }

    /// 独立读取实际文件并比较所有路径。
    pub fn evidence(&self) -> io::Result<Evidence> {
        let w = self.0.lock().unwrap();
        let mut files = BTreeMap::new();
        let mut changed = BTreeSet::new();
        for name in w.paths.keys() {
            let text = w.read(name)?;
            if w.initial.get(name) != Some(&text) {
                changed.insert(name.clone());
            }
            files.insert(name.clone(), text);
        }
        Ok(Evidence {
            files,
            changed,
            receipts: w.receipts.clone(),
        })
    }

    /// 生成文件工具。写入请求经过 ReAct 审批。
    pub fn tools(&self) -> ToolRegistry {
        let mut tools = ToolRegistry::new();
        let w = self.clone();
        tools.register(
            FnTool::new("read_file", "Read one workspace file.", move |_, c| match w
                .read(c.string_argument("path").unwrap_or(""))
            {
                Ok(t) => ToolOutcome::text(t),
                Err(_) => ToolOutcome::error("file unavailable"),
            })
            .with_required_string("path", "Logical path")
            .with_readonly(),
        );
        let w = self.clone();
        tools.register(
            FnTool::new(
                "search_files",
                "Search literal text in workspace files. Returns matching paths.",
                move |_, c| {
                    let Some(query) = c.string_argument("query").filter(|q| !q.is_empty()) else {
                        return ToolOutcome::error("query required");
                    };
                    let w = w.0.lock().unwrap();
                    let mut hits = Vec::new();
                    for name in w.paths.keys() {
                        let Ok(data) = w.read(name) else {
                            return ToolOutcome::error("file unavailable");
                        };
                        if data.contains(query) || name.contains(query) {
                            hits.push(name);
                        }
                    }
                    ToolOutcome::ok(json!(hits), json!(hits).to_string())
                },
            )
            .with_required_string("query", "Exact text")
            .with_readonly(),
        );
        let w = self.clone();
        tools.register(
            FnTool::new(
                "write_file",
                "Replace one approved task file.",
                move |_, c| {
                    if let (Some(path), Some(text)) =
                        (c.string_argument("path"), c.string_argument("text"))
                        && w.write(path, text).is_ok()
                    {
                        ToolOutcome::text("saved")
                    } else {
                        ToolOutcome::error("write denied")
                    }
                },
            )
            .with_required_string("path", "Logical path")
            .with_required_string("text", "Full UTF-8 contents")
            .requiring_approval(),
        );
        tools
    }
}
