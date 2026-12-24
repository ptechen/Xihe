use super::{Workspace, invalid};
use crate::{
    Tool, ToolContext, ToolOutcome,
    agent_llm::{ToolCall, ToolDescriptor},
};
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

/// 宿主选择绝对程序和全部参数。每次调用使用空环境及独立临时目录。
#[derive(Clone)]
pub struct Program {
    path: PathBuf,
    #[cfg(target_os = "macos")]
    sandbox_workdir: bool,
    args: Vec<String>,
    pub(super) limit: Duration,
    env: std::collections::BTreeMap<String, String>,
}

impl Program {
    /// 只用于受信任的程序。进程仍有宿主用户权限。
    pub fn new(path: impl AsRef<Path>, args: Vec<String>, limit: Duration) -> io::Result<Self> {
        let path = path.as_ref();
        if !path.is_absolute() || !path.is_file() || limit.is_zero() || limit.as_secs() > 300 {
            return Err(invalid("expected absolute program and bounded timeout"));
        }
        Ok(Self {
            path: path.into(),
            #[cfg(target_os = "macos")]
            sandbox_workdir: false,
            args,
            limit,
            env: Default::default(),
        })
    }

    /// 显式提供给受信进程的环境。其余宿主变量不会继承。
    pub fn with_env(
        mut self,
        vars: std::collections::BTreeMap<String, String>,
    ) -> io::Result<Self> {
        if vars.len() > 64
            || vars.iter().any(|(k, v)| {
                k.is_empty() || k.contains(['=', '\0']) || k == "HOME" || v.contains('\0')
            })
        {
            return Err(invalid("invalid child environment"));
        }
        self.env = vars;
        Ok(self)
    }

    /// 将本次调用的私有临时目录作为 WORKDIR 参数提供给宿主指定的 macOS 沙箱策略。
    #[cfg(target_os = "macos")]
    pub fn macos_sandbox(args: Vec<String>, limit: Duration) -> io::Result<Self> {
        let mut program = Self::new("/usr/bin/sandbox-exec", args, limit)?;
        program.sandbox_workdir = true;
        Ok(program)
    }

    pub(super) fn command(&self, dir: &Path) -> Command {
        let mut c = Command::new(&self.path);
        #[cfg(target_os = "macos")]
        if self.sandbox_workdir
            && let Ok(root) = dir.canonicalize()
        {
            let mut parameter = std::ffi::OsString::from("WORKDIR=");
            parameter.push(root);
            c.arg("-D").arg(parameter);
        }
        c.env_clear()
            .envs(&self.env)
            .env("HOME", dir)
            .current_dir(dir)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        c
    }

    /// Execute only the host-bound command and arguments, with no model input.
    pub async fn run_fixed(&self) -> io::Result<(i32, String)> {
        self.output(&[]).await
    }

    pub(super) async fn output(&self, extra: &[String]) -> io::Result<(i32, String)> {
        self.output_with_input(extra, None).await
    }

    pub(super) async fn output_with_input(
        &self,
        extra: &[String],
        input: Option<&[u8]>,
    ) -> io::Result<(i32, String)> {
        let dir = tempfile::tempdir()?;
        timeout(self.limit, async {
            let mut command = self.command(dir.path());
            command.args(extra);
            if input.is_some() {
                command.stdin(Stdio::piped());
            }
            let mut child = command.spawn()?;
            if let Some(bytes) = input {
                let mut stdin = child.stdin.take().unwrap();
                stdin.write_all(bytes).await?;
                stdin.shutdown().await?;
            }
            let mut data = Vec::new();
            child
                .stdout
                .take()
                .unwrap()
                .take(262145)
                .read_to_end(&mut data)
                .await?;
            if data.len() > 262144 {
                return Err(invalid("oversized output"));
            }
            let code = child
                .wait()
                .await?
                .code()
                .ok_or_else(|| invalid("aborted command"))?;
            Ok((
                code,
                String::from_utf8(data).map_err(|_| invalid("non-UTF8 output"))?,
            ))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "command timed out"))?
    }
}

/// 注册一个固定的 Shell 任务。只接受空对象，执行前要求审核。
pub struct HostCommand {
    descriptor: ToolDescriptor,
    program: Program,
    workspace: Workspace,
    stdin: Option<String>,
}
impl HostCommand {
    /// 参数可包含宿主预先审核过的脚本，模型无法修改参数。
    pub fn new(name: &str, description: &str, program: Program, workspace: Workspace) -> Self {
        Self {
            descriptor: ToolDescriptor::new(name, description),
            program,
            workspace,
            stdin: None,
        }
    }
    /// Supply a private workspace snapshot to the fixed command, never a host path.
    pub fn with_stdin(mut self, name: String) -> Self {
        self.stdin = Some(name);
        self
    }
}
#[async_trait::async_trait]
impl Tool for HostCommand {
    fn descriptor(&self) -> ToolDescriptor {
        self.descriptor.clone()
    }
    fn requires_approval(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, c: &ToolCall) -> ToolOutcome {
        if c.arguments != json!({}) {
            return ToolOutcome::refused("no arguments allowed");
        }
        self.workspace.invalidate(&self.descriptor.name);
        let Ok(input) = self
            .stdin
            .as_ref()
            .map(|name| self.workspace.read(name))
            .transpose()
        else {
            return ToolOutcome::error("approved input unavailable");
        };
        let Ok((exit, text)) = self
            .program
            .output_with_input(&[], input.as_deref().map(str::as_bytes))
            .await
        else {
            return ToolOutcome::error("command outcome unknown");
        };
        let payload = json!({"exit":exit,"stdout":text});
        self.workspace
            .record(&self.descriptor.name, payload.clone());
        // 非零退出状态也可能是诊断任务需要的证据。
        ToolOutcome::ok(payload.clone(), payload.to_string())
    }
}

impl Program {
    /// 工作台命令仅可运行宿主选定的系统程序。无隔离后端时拒绝启动。
    pub fn restricted(
        path: impl AsRef<Path>,
        args: Vec<String>,
        limit: Duration,
    ) -> io::Result<Self> {
        let path = path.as_ref();
        if !path.is_absolute()
            || !path.is_file()
            || !["/bin", "/usr/bin"].iter().any(|r| path.starts_with(r))
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(invalid("expected a fixed system executable"));
        }
        let path = path
            .to_str()
            .ok_or_else(|| invalid("invalid executable"))?
            .to_owned();
        #[cfg(target_os="macos")]
        let (runtime, mut options) = ("/usr/bin/sandbox-exec", vec![
            "-p".into(), r#"(version 1)
            (deny default)
            (allow process-exec process-fork sysctl-read)
            (allow file-read* (subpath "/usr/lib") (subpath "/System/Library") (subpath "/bin") (subpath "/usr/bin") (literal "/dev/null") (literal "/") (literal "/private/var/select/sh"))"#.into(),
            path
        ]);
        #[cfg(target_os = "linux")]
        let (runtime, mut options) = {
            let mut flags = vec![
                "--unshare-all".to_owned(),
                "--die-with-parent".into(),
                "--new-session".into(),
                "--dev".into(),
                "/dev".into(),
                "--tmpfs".into(),
                "/tmp".into(),
                "--chdir".into(),
                "/tmp".into(),
            ];
            for dir in ["/usr", "/bin", "/lib", "/lib64"] {
                if Path::new(dir).exists() {
                    flags.extend(["--ro-bind".into(), dir.into(), dir.into()]);
                }
            }
            flags.extend(["--".into(), path]);
            ("/usr/bin/bwrap", flags)
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            options.extend(args);
            Self::new(runtime, options, limit)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (path, args, limit);
            Err(invalid("no sandbox backend"))
        }
    }
}
