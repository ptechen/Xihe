//! 桌面工具：把命令注入真实终端（需人工审批）、读文件与列目录（只读免审批）。

use cap_std::fs::{Dir, OpenOptions};
use std::io::{self, Read};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use xihe::agent::{Tool, ToolContext, ToolOutcome};
use xihe::agent_llm::{ToolCall, ToolDescriptor};

use crate::blocks::BlockState;
use crate::engine::{EventBus, TerminalLink, UiEvent};

const OUTPUT_CAP: usize = 8_000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

fn cap(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut cut = limit;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n…[truncated]", &text[..cut])
}

fn arg_str<'a>(call: &'a ToolCall, key: &str) -> Option<&'a str> {
    call.arguments.get(key).and_then(|value| value.as_str())
}

/// 把命令注入用户的真实终端；运行前必须有人批准，输出以块的形式回收。
pub struct RunInTerminal {
    bus: EventBus,
    link: TerminalLink,
    active: Mutex<Option<ActiveCommand>>,
    timeout: Duration,
}

struct ActiveCommand {
    id: u64,
    command: String,
    agent: String,
}

impl RunInTerminal {
    /// 绑定一个终端；每次仅允许一条命令占用提示符。
    pub fn new(bus: EventBus, link: TerminalLink) -> Self {
        Self {
            bus,
            link,
            active: Mutex::new(None),
            timeout: COMMAND_TIMEOUT,
        }
    }

    // 共享终端上只能中断本次注入且仍在前台的块。绝不按历史命令文本猜测。
    fn interrupt(&self, active: &ActiveCommand) -> String {
        let snapshot = self.link.blocks.borrow();
        let Some(block) = snapshot
            .last()
            .filter(|b| b.id == active.id && b.command.trim() == active.command.trim())
        else {
            return "no matching foreground command; check the terminal".into();
        };
        match block.state {
            BlockState::Done => "command already finished".into(),
            BlockState::Running => match self
                .link
                .writer
                .interrupt_if_owned(active.id, &active.command)
            {
                Ok(true) => "Ctrl+C sent; check the terminal to confirm exit".into(),
                Ok(false) => "foreground command changed; check the terminal".into(),
                Err(error) => format!("could not interrupt command: {error}"),
            },
            _ => "command start unconfirmed; check the terminal".into(),
        }
    }

    // ReAct 取消时会丢弃工具 future，驱动器返回后由引擎负责收尾。
    pub(crate) async fn cancel_pending(&self) {
        let pending = self.active.lock().expect("command lock").take();
        if let Some(active) = pending {
            // 取消可能紧随写入到达，留出一次 PTY 回显和 GUI 发布的时间。
            let mut blocks = self.link.blocks.clone();
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                blocks.wait_for(|snapshot| {
                    snapshot
                        .last()
                        .is_some_and(|b| b.id != active.id || b.state != BlockState::Input)
                }),
            )
            .await;
            let output = format!("cancelled: {}", self.interrupt(&active));
            self.bus.send(UiEvent::ToolFinished {
                agent: active.agent,
                name: "run_command".into(),
                ok: false,
                output,
            });
        }
    }

    async fn execute(&self, agent: &str, command: &str) -> Result<String, String> {
        if command.trim().is_empty() || command.chars().any(char::is_control) {
            return Err("expected one non-empty shell command without control characters".into());
        }
        let mut blocks = self.link.blocks.clone();
        blocks
            .has_changed()
            .map_err(|_| "terminal block stream closed")?;
        let id = {
            let ready = tokio::time::timeout(
                Duration::from_secs(2),
                blocks.wait_for(|snapshot| {
                    snapshot
                        .last()
                        .is_some_and(|b| matches!(b.state, BlockState::Input | BlockState::Running))
                }),
            )
            .await
            .map_err(|_| "no shell prompt available")?
            .map_err(|_| "terminal block stream closed")?;
            let block = ready.last().expect("prompt present");
            if block.state != BlockState::Input || !block.command.is_empty() {
                return Err("terminal is busy or has unfinished input".into());
            }
            let mut active = self.active.lock().expect("command lock");
            if active.is_some() {
                return Err("another command is in progress".into());
            }
            self.link
                .writer
                .submit(block.id, command)
                .map_err(|error| format!("cannot write to terminal: {error}"))?;
            *active = Some(ActiveCommand {
                id: block.id,
                command: command.into(),
                agent: agent.into(),
            });
            block.id
        };
        let wait = blocks.wait_for(|snapshot| {
            snapshot
                .last()
                .is_some_and(|b| b.id > id || (b.id == id && b.state == BlockState::Done))
        });
        let result = tokio::time::timeout(self.timeout, wait).await;
        let active = self
            .active
            .lock()
            .expect("command lock")
            .take()
            .expect("active command");
        let snapshot = match result {
            Ok(Ok(snapshot)) => snapshot,
            Ok(Err(_)) => return Err("terminal block stream closed".into()),
            Err(_) => {
                return Err(format!(
                    "command timed out after {}s: {}",
                    self.timeout.as_secs(),
                    self.interrupt(&active)
                ));
            }
        };
        let block = snapshot
            .iter()
            .rev()
            .find(|b| {
                b.id == id && b.state == BlockState::Done && b.command.trim() == command.trim()
            })
            .ok_or("terminal command did not match the approved block")?;
        let text = format!(
            "exit: {}\n{}",
            block.exit_code.unwrap_or(-1),
            cap(&block.output, OUTPUT_CAP)
        );
        if block.exit_code == Some(0) {
            Ok(text)
        } else {
            Err(text)
        }
    }
}

#[async_trait::async_trait]
impl Tool for RunInTerminal {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            name: "run_command".to_string(),
            description:
                "Run a single-line shell command in the user's terminal and return its exit code \
                          and output. The command is visible to the user as a block. Requires \
                          human approval before it runs."
                    .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "command": { "type": "string", "description": "The shell command to run." }
                },
                "required": ["command"]
            }),
        }
    }

    fn requires_approval(&self) -> bool {
        true
    }

    async fn run(&self, ctx: &ToolContext, call: &ToolCall) -> ToolOutcome {
        let agent = self.bus.name(ctx.agent);
        let Some(command) = arg_str(call, "command") else {
            return ToolOutcome::error("missing `command` argument");
        };
        self.bus.send(UiEvent::ToolStarted {
            agent: agent.clone(),
            call: call.clone(),
        });
        let (ok, text) = match self.execute(&agent, command).await {
            Ok(text) => (true, text),
            Err(error) => (false, error),
        };
        self.bus.send(UiEvent::ToolFinished {
            agent,
            name: call.name.clone(),
            ok,
            output: text.clone(),
        });
        if ok {
            ToolOutcome::ok(serde_json::json!({ "result": text }), text)
        } else {
            ToolOutcome::error(text)
        }
    }
}

const FILE_CAP: usize = 16_000;

// 所有路径解析（包括中间目录和符号链接）都通过同一个目录句柄完成。
fn read_text(root: &Dir, path: &str) -> io::Result<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // 避免等待 FIFO 的写端。
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = root.open_with(path, &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(FILE_CAP as u64 + 1).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > FILE_CAP;
    if truncated {
        bytes.truncate(FILE_CAP);
    }
    let mut text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_owned(),
        Err(e) if truncated && e.error_len().is_none() => {
            String::from_utf8(bytes[..e.valid_up_to()].to_vec()).expect("valid prefix")
        }
        Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e)),
    };
    if truncated {
        text.push_str("\n…[truncated]");
    }
    Ok(text)
}

fn list_entries(root: &Dir, path: &str) -> io::Result<String> {
    let mut names = Vec::new();
    let mut size = 0;
    for entry in root.read_dir(path)? {
        let entry = entry?;
        let suffix = if entry.file_type()?.is_dir() { "/" } else { "" };
        let name = format!("{}{suffix}", entry.file_name().to_string_lossy());
        size += name.len() + 1;
        names.push(name);
        // join 时仅在相邻条目之间加换行，最后一个换行不计。
        if size > OUTPUT_CAP + 1 {
            break;
        }
    }
    names.sort();
    Ok(cap(&names.join("\n"), OUTPUT_CAP))
}

async fn inspect(
    root: Arc<Dir>,
    path: &str,
    op: fn(&Dir, &str) -> io::Result<String>,
) -> (bool, String) {
    let path = path.to_owned();
    match tokio::task::spawn_blocking(move || op(&root, &path)).await {
        Ok(Ok(text)) => (true, text),
        Ok(Err(error)) => (false, format!("cannot access project path: {error}")),
        Err(error) => (false, format!("inspection failed: {error}")),
    }
}

/// 读取项目内的一个文本文件；只读，免审批。
pub struct ReadFile {
    /// 事件总线。
    pub bus: EventBus,
    /// 相对路径的根目录。
    pub workdir: Arc<Dir>,
}

#[async_trait::async_trait]
impl Tool for ReadFile {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            name: "read_file".to_string(),
            description: "Read a UTF-8 text file relative to the project directory.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "description": "File path relative to the project." }
                },
                "required": ["path"]
            }),
        }
    }

    fn readonly(&self) -> bool {
        true
    }

    async fn run(&self, ctx: &ToolContext, call: &ToolCall) -> ToolOutcome {
        let agent = self.bus.name(ctx.agent);
        let Some(path) = arg_str(call, "path") else {
            return ToolOutcome::error("missing `path` argument");
        };
        self.bus.send(UiEvent::ToolStarted {
            agent: agent.clone(),
            call: call.clone(),
        });
        let (ok, text) = inspect(self.workdir.clone(), path, read_text).await;
        self.bus.send(UiEvent::ToolFinished {
            agent,
            name: call.name.clone(),
            ok,
            output: text.clone(),
        });
        if ok {
            ToolOutcome::ok(serde_json::json!({ "content": text }), text)
        } else {
            ToolOutcome::error(text)
        }
    }
}

/// 列出项目内一个目录的条目；只读，免审批。
pub struct ListDir {
    /// 事件总线。
    pub bus: EventBus,
    /// 相对路径的根目录。
    pub workdir: Arc<Dir>,
}

#[async_trait::async_trait]
impl Tool for ListDir {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            name: "list_dir".to_string(),
            description: "List entries of a directory relative to the project; directories end \
                          with `/`."
                .to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "description": "Directory path, `.` for the project root." }
                },
                "required": ["path"]
            }),
        }
    }

    fn readonly(&self) -> bool {
        true
    }

    async fn run(&self, ctx: &ToolContext, call: &ToolCall) -> ToolOutcome {
        let agent = self.bus.name(ctx.agent);
        let path = arg_str(call, "path").unwrap_or(".");
        self.bus.send(UiEvent::ToolStarted {
            agent: agent.clone(),
            call: call.clone(),
        });
        let (ok, text) = inspect(self.workdir.clone(), path, list_entries).await;
        self.bus.send(UiEvent::ToolFinished {
            agent,
            name: call.name.clone(),
            ok,
            output: text.clone(),
        });
        if ok {
            ToolOutcome::ok(serde_json::json!({ "entries": text }), text)
        } else {
            ToolOutcome::error(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_keeps_short_text_and_marks_long_text() {
        assert_eq!(cap("abc", 8), "abc");
        let long = "x".repeat(20);
        let capped = cap(&long, 8);
        assert!(capped.starts_with("xxxxxxxx"));
        assert!(capped.contains("truncated"));
    }
}
#[cfg(test)]
mod project_tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_project_relative_paths_are_readable() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("src/main.rs"), "ok").unwrap();
        fs::write(tmp.path().join("outside"), "private").unwrap();
        let dir = Dir::open_ambient_dir(&project, cap_std::ambient_authority()).unwrap();

        assert_eq!(list_entries(&dir, ".").unwrap(), "src/");
        assert_eq!(read_text(&dir, "./src/main.rs").unwrap(), "ok");
        assert!(read_text(&dir, "src").is_err());
        assert!(read_text(&dir, "../outside").is_err());
        assert!(read_text(&dir, "src/../../outside").is_err());
        assert!(read_text(&dir, project.join("src/main.rs").to_str().unwrap()).is_err());
        assert!(list_entries(&dir, "..").is_err());
        assert!(list_entries(&dir, tmp.path().to_str().unwrap()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_or_redirect_the_project_root() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file"), "inside").unwrap();
        fs::write(tmp.path().join("file"), "outside").unwrap();
        symlink("file", project.join("local")).unwrap();
        symlink("../file", project.join("external")).unwrap();
        symlink("..", project.join("parent")).unwrap();
        let dir = Dir::open_ambient_dir(&project, cap_std::ambient_authority()).unwrap();
        assert!(read_text(&dir, "external").is_err());
        assert!(read_text(&dir, "parent/file").is_err());
        assert!(list_entries(&dir, "parent").is_err());
        assert_eq!(read_text(&dir, "local").unwrap(), "inside");
        fs::rename(&project, tmp.path().join("moved")).unwrap();
        symlink(".", &project).unwrap();
        assert_eq!(read_text(&dir, "file").unwrap(), "inside");
    }

    #[test]
    fn reads_are_bounded_and_preserve_complete_utf8_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority()).unwrap();
        dir.write("text", "羲".repeat(FILE_CAP)).unwrap();
        dir.write("binary", [0xff]).unwrap();
        let text = read_text(&dir, "text").unwrap();
        assert_eq!(text, format!("{}\n…[truncated]", "羲".repeat(FILE_CAP / 3)));
        assert!(read_text(&dir, "binary").is_err());
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;
    use crate::blocks::Block;
    use crate::pty::{PtyMessage, PtySession};
    use crate::terminal::{TermListener, TerminalState};
    use tokio::sync::{mpsc, watch};

    #[tokio::test]
    async fn timeout_interrupts_a_real_foreground_command() {
        check_timeout(80, "sleep 15").await;
    }

    #[tokio::test]
    async fn timeout_interrupts_a_wrapped_foreground_command() {
        check_timeout(48, "printf '%s\\n' '羲和; a long command that wraps across the edge of the terminal'; sleep 15").await;
    }

    async fn check_timeout(cols: u16, command: &'static str) {
        let (tx, rx) = std::sync::mpsc::channel();
        let session = PtySession::spawn_shell("/bin/zsh", cols, 24, tx).unwrap();
        let mut state = TerminalState::new(cols.into(), 24, TermListener::new(session.writer()));
        let (tx, blocks) = watch::channel(Arc::new(Vec::new()));
        let bus = EventBus::for_test(mpsc::unbounded_channel().0);
        let mut tool = RunInTerminal::new(
            bus,
            TerminalLink {
                writer: session.writer(),
                blocks,
            },
        );
        tool.timeout = Duration::from_secs(1);
        let pump = tokio::task::spawn_blocking(move || {
            while let Ok(PtyMessage::Bytes(bytes)) = rx.recv_timeout(Duration::from_secs(4)) {
                state.advance(&bytes);
                tx.send_replace(Arc::new(state.blocks().to_vec()));
                if let Some(block) = state
                    .blocks()
                    .iter()
                    .find(|b| b.state == BlockState::Done && b.command.trim() == command)
                {
                    return block.exit_code;
                }
            }
            panic!("no exit after timeout");
        });
        let error = tool.execute("test", command).await.unwrap_err();
        assert!(
            error.contains("timed out") && error.contains("Ctrl+C sent"),
            "{error}, blocks: {:?}",
            tool.link.blocks.borrow()
        );
        assert_ne!(pump.await.unwrap(), Some(0));
    }

    #[tokio::test]
    async fn cursor_motion_and_redraw_cannot_reenable_submission() {
        let writer = crate::pty::PtyWriter::new(Box::new(io::sink()));
        let mut state = TerminalState::new(80, 24, TermListener::new(writer.clone()));
        let prompt = b"\x1b]133;A\x07$ \x1b]133;B\x07";
        state.advance(prompt);
        let (tx, blocks) = watch::channel(Arc::new(state.blocks().to_vec()));
        let tool = RunInTerminal::new(
            EventBus::for_test(mpsc::unbounded_channel().0),
            TerminalLink {
                writer: writer.clone(),
                blocks,
            },
        );
        let first = state.blocks()[0].id;
        // 输入已送往 shell，UI 尚未看到回显。
        writer.write_input(b";ls\x01").unwrap();
        assert!(
            tool.execute("test", "echo OK")
                .await
                .unwrap_err()
                .contains("input changed")
        );
        // zsh / bash 用三个退格回显 Ctrl+A，编辑缓冲区仍非空。
        state.advance(b";ls\x08\x08\x08\x1b]133;B\x07");
        assert!(state.partial_input().is_empty());
        tx.send_replace(Arc::new(state.blocks().to_vec()));
        assert!(
            tool.execute("test", "echo OK")
                .await
                .unwrap_err()
                .contains("input changed")
        );
        writer.write_input(b"\x03").unwrap();
        state.advance(prompt);
        let next = state.blocks().last().unwrap().id;
        assert!(writer.submit(first, "echo stale").is_err());
        writer.submit(next, "echo OK").unwrap();
        assert!(writer.submit(next, "echo duplicate").is_err());
    }

    #[test]
    fn typed_ahead_text_stays_protected_when_the_foreground_job_exits() {
        let writer = crate::pty::PtyWriter::new(Box::new(io::sink()));
        let mut state = TerminalState::new(80, 24, TermListener::new(writer.clone()));
        let prompt = b"\x1b]133;A\x07$ \x1b]133;B\x07";
        state.advance(prompt);
        writer.write_input(b"sleep 1\r").unwrap();
        state.advance(b"sleep 1\r\n\x1b]133;C\x07");
        writer.write_input(b";ls\x01").unwrap();
        state.advance(b"\x1b]133;D;0\x07");
        state.advance(prompt);
        assert!(
            writer
                .submit(state.blocks().last().unwrap().id, "echo OK")
                .is_err()
        );
        writer.write_input(b"\x03").unwrap();
        state.advance(prompt);
        writer
            .submit(state.blocks().last().unwrap().id, "echo OK")
            .unwrap();
    }

    #[test]
    fn stale_running_snapshot_cannot_interrupt_a_new_or_user_owned_command() {
        #[derive(Clone, Default)]
        struct Output(Arc<Mutex<Vec<u8>>>);
        impl io::Write for Output {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let output = Output::default();
        let writer = crate::pty::PtyWriter::new(Box::new(output.clone()));
        let mut terminal = TerminalState::new(80, 24, TermListener::new(writer.clone()));
        let prompt = b"\x1b]133;A\x07$ \x1b]133;B\x07";
        terminal.advance(prompt);
        let id = terminal.blocks().last().unwrap().id;
        writer.submit(id, "sleep 1").unwrap();
        terminal.advance(b"sleep 1\r\n\x1b]133;C\x07");
        assert_eq!(terminal.blocks().last().unwrap().state, BlockState::Running);
        let (_tx, blocks) = watch::channel(Arc::new(terminal.blocks().to_vec()));
        let tool = RunInTerminal::new(
            EventBus::for_test(mpsc::unbounded_channel().0),
            TerminalLink {
                writer: writer.clone(),
                blocks,
            },
        );
        let active = ActiveCommand {
            id,
            command: "sleep 1".into(),
            agent: "test".into(),
        };
        // GUI 的 Running 快照故意保持不变。
        terminal.advance(b"\x1b]133;D;0\x07");
        assert!(tool.interrupt(&active).contains("changed"));
        terminal.advance(prompt);
        writer.write_input(b"sleep 1\r").unwrap();
        assert!(tool.interrupt(&active).contains("changed"));
        terminal.advance(prompt);
        let next = terminal.blocks().last().unwrap().id;
        writer.submit(next, "sleep 1").unwrap();
        assert!(tool.interrupt(&active).contains("changed"));
        assert!(!writer.interrupt_if_owned(next, "other").unwrap());
        assert!(!output.0.lock().unwrap().contains(&3));
        assert!(writer.interrupt_if_owned(next, "sleep 1").unwrap());
        assert!(!writer.interrupt_if_owned(next, "sleep 1").unwrap());
        assert_eq!(
            output.0.lock().unwrap().iter().filter(|b| **b == 3).count(),
            1
        );
    }

    #[tokio::test]
    async fn never_writes_over_input_or_interrupts_a_different_block() {
        struct NoWrites;
        impl io::Write for NoWrites {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                panic!("unexpected PTY write")
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (tx, blocks) = watch::channel(Arc::new(Vec::new()));
        let tool = RunInTerminal::new(
            EventBus::for_test(mpsc::unbounded_channel().0),
            TerminalLink {
                writer: crate::pty::PtyWriter::new(Box::new(NoWrites)),
                blocks,
            },
        );
        let active = ActiveCommand {
            id: 1,
            command: "ls".into(),
            agent: "test".into(),
        };
        let publish = |id, command: &str, state| {
            tx.send_replace(Arc::new(vec![Block {
                id,
                command: command.into(),
                output: String::new(),
                exit_code: None,
                state,
            }]));
        };
        publish(1, "echo partial", BlockState::Input);
        assert!(tool.execute("test", "ls").await.is_err());
        publish(1, "other", BlockState::Running);
        assert!(tool.execute("test", "ls").await.is_err());
        tool.interrupt(&active);
        publish(2, "ls", BlockState::Running);
        tool.interrupt(&active);
        publish(1, "ls", BlockState::Done);
        tool.interrupt(&active);
        publish(3, "", BlockState::Input);
        assert!(tool.execute("test", "ls\necho next").await.is_err());
        assert!(tool.execute("test", "echo\x03").await.is_err());
        drop(tx);
        assert!(tool.execute("test", "ls").await.is_err());
    }
}
