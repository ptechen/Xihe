//! Model evolution is opt-in per local connection. No service credentials or
//! complete workspace snapshots are passed to the offline Python process.
mod bridge;
mod tools;
pub(crate) use tools::ToolTraining;
mod weights;
use crate::runtime::ModelConnection;
use crate::{Result, shared::*};
use bridge::Bridge;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as AsyncMutex, watch};
use uuid::Uuid;
pub(crate) use weights::{TrainingTarget, WeightTarget};
use xihe_ecs_agent::{
    agent_llm::{ChatClient, GenerationRequest},
    model_evolution::{TrainingAgent, TrainingSpec},
};

pub(crate) struct Worker {
    config: EvolutionConfig,
    root: PathBuf,
    status: Mutex<EvolutionStatus>,
    process: AsyncMutex<Option<Bridge>>,
    training: AsyncMutex<()>,
    stopped: watch::Sender<bool>,
}

pub(crate) trait LocalEvolution {
    fn check_local(&self) -> Result<()>;
    fn evolution_path(&self, root: &Path) -> Result<PathBuf>;
}

impl LocalEvolution for Model {
    fn check_local(&self) -> Result<()> {
        let name = self.name.to_ascii_lowercase();
        if !self.validate()?
            || self.anthropic
            || name.starts_with("openclaw:")
            || name.starts_with("openclaw/")
        {
            return Err("仅支持本机直连的 OpenAI 兼容模型".into());
        }
        Ok(())
    }

    fn evolution_path(&self, root: &Path) -> Result<PathBuf> {
        self.check_local()?;
        let id = Uuid::parse_str(&self.id).map_err(|_| "无效模型标识")?;
        let dir = root.join("evolution");
        let model = dir.join(id.to_string());
        let path = model.join("lora");
        if dir.is_symlink() || model.is_symlink() || path.is_symlink() {
            return Err("模型数据目录不能是符号链接".into());
        }
        Ok(path)
    }
}

impl Worker {
    pub fn new(root: PathBuf, config: EvolutionConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            root,
            process: AsyncMutex::new(None),
            training: AsyncMutex::new(()),
            status: Mutex::default(),
            stopped: watch::channel(false).0,
        })
    }

    pub fn status(&self) -> EvolutionStatus {
        self.status.lock().unwrap().clone()
    }

    pub async fn stop(&self) {
        self.stopped.send_replace(true);
        if let Some(mut bridge) = self.process.lock().await.take() {
            bridge.stop().await;
        }
    }

    // Serialize every command, including delayed verdicts, against one writer.
    pub async fn request(&self, command: Value) -> Result<Value> {
        let mut stopped = self.stopped.subscribe();
        let mut slot = self.process.lock().await;
        if *stopped.borrow_and_update() || !self.config.enabled {
            return Err("此模型的进化已关闭".into());
        }
        let call = async {
            let mut bridge = match slot.take() {
                Some(bridge) => bridge,
                None => Bridge::connect(&self.root, &self.config).await?,
            };
            let response = bridge.exchange(command).await?;
            *slot = Some(bridge);
            if let Some(e) = response["error"].as_str() {
                return Err(e.to_owned());
            }
            let status = serde_json::from_value(response["status"].clone())
                .map_err(|_| "无法读取模型进化状态")?;
            *self.status.lock().unwrap() = status;
            Ok(response)
        };
        tokio::select! {
            result = call => result,
            _ = stopped.changed() => Err("此模型的进化已关闭".into()),
        }
    }

    /// 只在显式训练时生成。推理期间释放 IPC 通道，关闭进化可立即取消本次生成。
    pub async fn train(&self, agent: Option<ChatClient>) -> Result<()> {
        let _guard = self.training.try_lock().map_err(|_| "正在准备训练")?;
        let mut command = json!({"op":"train"});
        if let Some(client) = agent {
            let mut stopped = self.stopped.subscribe();
            let context = self.request(json!({"op":"training_context"})).await?;
            let spec: TrainingSpec = serde_json::from_value(context["spec"].clone())
                .map_err(|_| "训练环境未返回可用的模型结构")?;
            let program = tokio::select! {
                biased;
                _ = stopped.changed() => return Err("此模型的进化已关闭".into()),
                result = client.generate_program(&spec) => result.map_err(|e| {
                    format!("{e}。未开始训练，可重试或取消勾选训练 Agent。")
                })?,
            };
            command["program"] = json!(program);
            // 不把版本标识、路径、样本、验收标签或会话历史发送给生成器。
            command["snapshot"] = context["snapshot"].clone();
        }
        self.request(command).await?;
        Ok(())
    }

    pub fn new_turn(&self) -> EvolvedTurn {
        EvolvedTurn {
            epoch: self.config.epoch.clone(),
            id: Uuid::new_v4().to_string(),
            release: None,
            submitted: false,
        }
    }

    pub async fn predict(
        self: &Arc<Self>,
        session: &str,
        turn: &str,
        request: &GenerationRequest,
    ) -> Result<Option<(String, String)>> {
        // Tool calls must continue through the normal permission-checked host.
        if !request.tools.is_empty() {
            return Ok(None);
        }
        // Do not transfer conversation content to a training-only process.
        if self.status().route.is_empty() {
            self.request(json!({"op":"status"})).await?;
        }
        let status = self.status();
        if status.current.is_none() && !status.running {
            return Ok(None);
        }
        let messages: Vec<_> = request
            .messages
            .iter()
            .filter(|m| !m.content.is_empty())
            .map(|m| json!({"role":m.role.as_str(),"content":m.content}))
            .collect();
        let cmd = json!({"op":"predict","session":session,"turn":turn,"messages":messages});
        // A cancelled chat must not drop an in-flight IPC read and interrupt training.
        let worker = self.clone();
        let response = tokio::spawn(async move { worker.request(cmd).await })
            .await
            .map_err(|_| "本地模型进程异常")??;
        Ok(response["answer"]
            .as_str()
            .zip(response["release"].as_str())
            .map(|(answer, version)| (answer.to_owned(), version.to_owned())))
    }
}
