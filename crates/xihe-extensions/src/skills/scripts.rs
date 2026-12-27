//! Scripts are verified bytes, never a path or arguments supplied by the model.
use super::*;
use crate::shared::ScriptRequirements;
use xihe_ecs_agent::agent_tasks::Program;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Runtime {
    Shell,
    Python,
    Node,
    Module,
}

impl Runtime {
    const ALL: [(&'static str, Self); 5] = [
        ("sh", Self::Shell),
        ("py", Self::Python),
        ("js", Self::Node),
        ("cjs", Self::Node),
        ("mjs", Self::Module),
    ];

    fn for_file(file: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|(ext, _)| file.ends_with(&format!(".{ext}")))
            .map(|(_, runtime)| runtime)
            .ok_or_else(|| "不支持此脚本格式".into())
    }

    fn label(self) -> &'static str {
        match self {
            Self::Shell => "Shell",
            Self::Python => "Python 3",
            Self::Node | Self::Module => "Node.js",
        }
    }

    fn executable(self) -> Result<PathBuf> {
        if self == Self::Shell {
            return Ok("/bin/sh".into());
        }
        let name = if self == Self::Python {
            "python3"
        } else {
            "node"
        };
        #[cfg(target_os = "macos")]
        {
            // Do not search the skill's directory or an inherited PATH. The Python
            // framework launcher re-execs another binary, so select that binary directly.
            for bin in ["/opt/homebrew/bin", "/usr/local/bin"] {
                let Ok(path) = Path::new(bin).join(name).canonicalize() else {
                    continue;
                };
                if !path.starts_with("/opt/homebrew/Cellar")
                    && !path.starts_with("/usr/local/Cellar")
                {
                    continue;
                }
                if self == Self::Python
                    && let Some(prefix) = path.parent().and_then(Path::parent)
                {
                    let framework = prefix.join("Resources/Python.app/Contents/MacOS/Python");
                    if framework.is_file() {
                        return Ok(framework);
                    }
                }
                if path.is_file() {
                    return Ok(path);
                }
            }
            if self == Self::Python {
                let path = Path::new(
                    "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/Versions/Current/Resources/Python.app/Contents/MacOS/Python",
                );
                if path.is_file() {
                    return path.canonicalize().map_err(|e| e.to_string());
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            let path = Path::new("/usr/bin").join(name);
            if path.is_file() {
                return Ok(path);
            }
        }
        Err(format!("{} 解释器 {name}", self.label()))
    }

    fn program(self, source: &str) -> Result<Program> {
        let path = self.executable()?;
        let mut args: Vec<String> = match self {
            Self::Shell => vec!["-c"],
            Self::Python => vec!["-I", "-B", "-S", "-c"],
            Self::Node => vec![
                "--openssl-config=/dev/null",
                "--no-addons",
                "--input-type=commonjs",
                "--eval",
            ],
            Self::Module => vec![
                "--openssl-config=/dev/null",
                "--no-addons",
                "--input-type=module",
                "--eval",
            ],
        }
        .into_iter()
        .map(str::to_owned)
        .collect();
        args.push(source.into());
        let limit = Duration::from_secs(10);
        let blocked = |_: std::io::Error| format!("无法使用 {} 系统沙箱，已阻止脚本", self.label());
        #[cfg(target_os = "macos")]
        if self != Self::Shell {
            let path = path.to_str().ok_or("解释器路径无效")?;
            let mut options = vec![
                "-D".into(),
                format!("RUNTIME={path}"),
                "-p".into(),
                PROFILE.into(),
                path.into(),
            ];
            options.extend(args);
            return Program::macos_sandbox(options, limit).map_err(blocked);
        }
        Program::restricted(path, args, limit).map_err(blocked)
    }
}

#[cfg(target_os = "macos")]
const PROFILE: &str = r#"(version 1)
(deny default)
(allow process-exec (literal (param "RUNTIME")))
(allow sysctl-read file-read-metadata)
(allow file-read* (literal (param "WORKDIR")) (literal "/") (literal "/dev/null") (literal "/dev/random") (literal "/dev/urandom")
 (subpath "/usr/lib") (subpath "/System/Library") (subpath "/private/var/db/timezone")
 (subpath "/opt/homebrew/Cellar") (subpath "/usr/local/Cellar")
 (subpath "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework")
 (literal (param "RUNTIME")))"#;

pub(crate) struct FixedScript {
    pub file: String,
    pub body: String,
    pub program: Program,
}

impl FixedScript {
    pub(super) fn load(resources: &Resources, file: &str) -> Result<Self> {
        let body = resources.text(file)?;
        if body.trim().is_empty()
            || body.contains('\0')
            || json!({"脚本":body}).to_string().len() > 32000
        {
            return Err(format!("脚本 {file} 为空、过大或格式无效"));
        }
        let program = Runtime::for_file(file)?.program(&body)?;
        Ok(Self {
            file: file.into(),
            body,
            program,
        })
    }
}

/// Check a skill against its pinned files and runtime dependencies.
pub trait SkillScripts {
    /// Index scripts against the digest inventory.
    fn index_scripts(&mut self, files: &Files) -> Result<()>;
    /// Probe host-selected modules without executing package code.
    fn check_modules(&self) -> impl Future<Output = Result<()>> + Send;
}

impl SkillScripts for SkillInfo {
    fn index_scripts(&mut self, files: &Files) -> Result<()> {
        for name in &self.allowed {
            for (ext, runtime) in Runtime::ALL {
                let file = format!("scripts/{name}.{ext}");
                let path = Path::new(&self.folder).join(&file);
                if !files.contains_key(path.to_string_lossy().as_ref()) {
                    continue;
                }
                if self.script_files.insert(name.clone(), file).is_some() {
                    return Err(format!("工具 {name} 对应多个脚本，请只保留一个"));
                }
                self.scripts.push(name.clone());
                if let Err(issue) = runtime.program("")
                    && !self.missing.contains(&issue)
                {
                    self.missing.push(issue);
                }
            }
        }
        Ok(())
    }

    async fn check_modules(&self) -> Result<()> {
        // Probes contain only host constants. No imports selected by a package.
        let mut python = false;
        let mut node = false;
        for name in &self.scripts {
            match Runtime::for_file(self.script_files.get(name).ok_or("请重新检查脚本索引")?)?
            {
                Runtime::Python => python = true,
                Runtime::Node | Runtime::Module => node = true,
                Runtime::Shell => (),
            }
        }
        if python {
            ScriptRequirements::check(
                Runtime::Python,
                &self.requirements.python,
                "import sys, pkgutil; print('\\n'.join(set(sys.builtin_module_names) | {m.name for m in pkgutil.iter_modules()}))",
            )
            .await?;
        }
        if node {
            ScriptRequirements::check(
                Runtime::Node,
                &self.requirements.node,
                "console.log(require('node:module').builtinModules.join('\\n'))",
            )
            .await?;
        }
        Ok(())
    }
}

pub(crate) trait ParseRequirements: Sized {
    fn parse(value: &Value) -> Result<Self>;
    async fn check(runtime: Runtime, required: &[String], probe: &str) -> Result<()>;
}

impl ParseRequirements for ScriptRequirements {
    fn parse(value: &Value) -> Result<Self> {
        if value.is_null() {
            return Ok(Self::default());
        }
        let modules: Self = serde_json::from_value(value.clone())
            .map_err(|_| "metadata.xihe.requires 需要 python 或 node 模块名列表")?;
        if modules.python.len() + modules.node.len() > 64
            || modules.python.iter().chain(&modules.node).any(|m| {
                m.is_empty()
                    || m.len() > 96
                    || !m
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'/'))
                    || m.contains("//")
                    || m.starts_with('/')
            })
        {
            return Err("标准库依赖最多 64 项，请使用模块名".into());
        }
        Ok(modules)
    }
    async fn check(runtime: Runtime, required: &[String], probe: &str) -> Result<()> {
        if required.is_empty() {
            return Ok(());
        }
        let (code, available) = runtime
            .program(probe)?
            .run_fixed()
            .await
            .map_err(|_| format!("无法检查 {} 依赖", runtime.label()))?;
        if code != 0 {
            return Err(format!("{} 解释器检查失败", runtime.label()));
        }
        let missing = required
            .iter()
            .filter(|name| !available.lines().any(|s| s == name.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "缺少 {} 标准模块 {}，请检查解释器版本或技能依赖",
                runtime.label(),
                missing.join("、")
            ))
        }
    }
}

/// Check runtime requirements for an installed package.
pub trait AddonScripts {
    /// Refresh all script dependency diagnostics.
    fn check_script_modules(&mut self) -> impl Future<Output = ()> + Send;
    /// Aggregate skill diagnostics on the package.
    fn summarize_missing(&mut self);
}

impl AddonScripts for Addon {
    async fn check_script_modules(&mut self) {
        for info in &mut self.index {
            if let Some(issue) = info.module_issue.take() {
                info.missing.retain(|m| m != &issue);
            }
            if info.missing.is_empty()
                && let Err(error) = info.check_modules().await
            {
                info.module_issue = Some(error.clone());
                info.missing.push(error);
            }
        }
        self.summarize_missing();
    }

    fn summarize_missing(&mut self) {
        const UNAVAILABLE: &str = "没有满足依赖的技能";
        self.missing.retain(|m| m != UNAVAILABLE);
        if !self.executable
            && !self.index.is_empty()
            && self.missing.is_empty()
            && self.index.iter().all(|i| !i.missing.is_empty())
        {
            self.missing.push(UNAVAILABLE.into());
        }
    }
}
