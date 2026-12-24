use super::*;
use std::{env, fs, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

pub(super) struct Bridge {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _scripts: tempfile::TempDir,
}

impl Bridge {
    pub async fn connect(root: &Path, config: &EvolutionConfig) -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
        let glimmer_python = home.join(".local/share/xihe/evolution-glimmer/bin/python3");
        let python = env::var_os("XIHE_EVOLUTION_PYTHON")
            .map(PathBuf::from)
            .or_else(|| (config.glimmer && glimmer_python.is_file()).then_some(glimmer_python))
            .unwrap_or_else(|| home.join(".local/share/xihe/evolution/bin/python3"));
        if !python.is_absolute() || !python.is_file() {
            return Err(
                "缺少本地训练环境，请配置 XIHE_EVOLUTION_PYTHON 或安装专用 Python 环境".into(),
            );
        }
        let scripts = tempfile::tempdir().map_err(|e| e.to_string())?;
        for (name, source) in [
            ("worker.py", include_str!("worker.py")),
            (
                "xihe_samples.py",
                include_str!("../../../../sdk/python/xihe_samples.py"),
            ),
            (
                "xihe_pipeline.py",
                include_str!("../../../../sdk/python/xihe_pipeline.py"),
            ),
            (
                "xihe_transformer.py",
                include_str!("../../../../sdk/python/xihe_transformer.py"),
            ),
        ] {
            fs::write(scripts.path().join(name), source).map_err(|e| e.to_string())?;
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .recursive(true)
            .create(root)
            .map_err(|e| e.to_string())?;
        let mut child = Command::new(python)
            .env_clear()
            .env("HOME", scripts.path())
            .env("PATH", "/usr/bin:/bin")
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .env("TOKENIZERS_PARALLELISM", "false")
            .current_dir(scripts.path())
            .args(["-I", "-u", "-B", "worker.py"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "无法启动本地训练环境")?;
        let mut bridge = Self {
            input: child.stdin.take().ok_or("训练输入通道不可用")?,
            output: BufReader::new(child.stdout.take().ok_or("训练输出通道不可用")?),
            child,
            _scripts: scripts,
        };
        let init = bridge
            .exchange(json!({"root":root,
            "target":config.target,"glimmer":config.glimmer,"mps":config.mps}))
            .await?;
        if let Some(e) = init["error"].as_str() {
            return Err(e.into());
        }
        Ok(bridge)
    }

    pub async fn exchange(&mut self, command: Value) -> Result<Value> {
        let mut bytes = serde_json::to_vec(&command).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        let send = async {
            self.input
                .write_all(&bytes)
                .await
                .map_err(|_| "训练进程已退出")?;
            let mut line = String::new();
            self.output
                .read_line(&mut line)
                .await
                .map_err(|_| "读取训练结果失败")?;
            serde_json::from_str(&line)
                .map_err(|_| "训练进程未返回结果，请检查依赖和内存".to_string())
        };
        tokio::time::timeout(Duration::from_secs(300), send)
            .await
            .map_err(|_| "本地模型操作超时")?
    }

    pub async fn stop(&mut self) {
        let _ = self.child.kill().await;
    }
}
