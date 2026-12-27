use super::*;
use std::{env, fs};

const GLIMMER: &str = "meta-models/Muse-Glimmer-1.5-30B";

/// Locate matching weights and bind a training configuration.
pub trait TrainingTarget: LocalEvolution {
    /// Check the local model cache for compatible files.
    fn inspect_weights(&self) -> Result<EvolutionHint>;
    /// Create a fresh training epoch for a verified weights directory.
    fn bind_weights(&self, target: &str, mps: bool) -> Result<EvolutionConfig>;
}

/// Check compatibility between model metadata and local weights.
pub trait WeightTarget {
    /// Whether the model requires the Glimmer 1.5 architecture.
    fn is_glimmer_15(&self) -> bool;
    /// Reject incompatible configurations or mismatched model identities.
    fn match_target(&self, dir: &Path) -> Result<()>;
}

impl WeightTarget for Model {
    fn is_glimmer_15(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        matches!(
            name.as_str(),
            "glimmer_1_5" | "glimmer-1.5" | "muse-glimmer-1.5-30b"
        ) || name.eq_ignore_ascii_case(GLIMMER)
            || name.eq_ignore_ascii_case(&format!("{GLIMMER}-ExecuTorch"))
    }

    fn match_target(&self, dir: &Path) -> Result<()> {
        let config: Value = fs::read(dir.join("config.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .ok_or("无法读取权重目录的 config.json")?;
        if self.is_glimmer_15() {
            let text = &config["text_config"];
            if config["model_type"] != "muse_glimmer"
                || text["hidden_size"] != 6656
                || text["num_hidden_layers"] != 52
                || text["vocab_size"] != 202048
                || text["max_position_embeddings"] != 1048576
                || config["dtype"] != "bfloat16"
                || !config["quantization_config"].is_null()
                || !dir.join("chat_template.jinja").is_file()
            {
                return Err(format!(
                    "请选择 {GLIMMER} 的 BF16 权重目录，含 1.5 版对话模板"
                ));
            }
            return Ok(());
        }
        // An API alias does not identify a weights file. Accept a matching
        // local directory, canonical Hub repository or declared model ID.
        let name = self.name.trim_end_matches('/');
        let repo = format!("models--{}", name.replace('/', "--"));
        let matches = |value: &str| value.eq_ignore_ascii_case(name);
        let folder = dir.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        let cached = dir
            .parent()
            .filter(|p| p.ends_with("snapshots"))
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|s| s.to_str());
        if cached.is_some_and(|s| {
            s.eq_ignore_ascii_case(&repo)
                || (!name.contains('/') && s.rsplit("--").next().is_some_and(matches))
        }) || config["_name_or_path"].as_str().is_some_and(matches)
            || matches(&dir.to_string_lossy())
            || (cached.is_none()
                && name
                    .rsplit('/')
                    .next()
                    .is_some_and(|id| id.eq_ignore_ascii_case(folder)))
        {
            Ok(())
        } else {
            Err(format!(
                "权重目录与当前模型「{name}」不匹配。请核对模型 ID、目录名或 Hugging Face 仓库名"
            ))
        }
    }
}

trait WeightDirectory {
    fn canonical_weights(&self) -> Result<PathBuf>;
}

impl WeightDirectory for Path {
    fn canonical_weights(&self) -> Result<PathBuf> {
        let path = self;
        if path.join("model.pte").is_file()
            || matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("pte" | "ptn" | "gguf")
            )
        {
            return Err(
                "这是推理文件，无法直接训练 LoRA。请选择同一模型的 safetensors 权重目录".into(),
            );
        }
        if !path.is_absolute()
            || !path.join("config.json").is_file()
            || !path.join("tokenizer.json").is_file()
        {
            return Err("需要本机 Hugging Face 模型目录，包含 config.json、tokenizer.json 和 safetensors 权重".into());
        }
        if !path.join("model.safetensors").is_file() {
            let index: Value = fs::read(path.join("model.safetensors.index.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or("缺少 safetensors 权重或分片索引")?;
            let files = index["weight_map"]
                .as_object()
                .filter(|m| !m.is_empty())
                .ok_or("无效的权重分片索引")?;
            let mut checked = std::collections::HashSet::new();
            for file in files.values() {
                let name = file
                    .as_str()
                    .filter(|s| s.ends_with(".safetensors") && !s.contains(['/', '\\']))
                    .ok_or("无效的权重分片名")?;
                if checked.insert(name) && !path.join(name).is_file() {
                    return Err(format!("模型下载不完整，缺少 {name}"));
                }
            }
        }
        fs::canonicalize(path).map_err(|_| "无法读取模型路径".into())
    }
}

struct ModelHub(PathBuf);

impl ModelHub {
    fn local() -> Option<Self> {
        env::var_os("HF_HUB_CACHE")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HF_HOME").map(|d| PathBuf::from(d).join("hub")))
            .or_else(|| {
                env::var_os("HOME").map(|d| PathBuf::from(d).join(".cache/huggingface/hub"))
            })
            .map(Self)
    }

    fn snapshots(&self, repo: &str) -> Vec<PathBuf> {
        if !repo.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        }) {
            return vec![];
        }
        let cache = self.0.join(format!("models--{}", repo.replace('/', "--")));
        let mut dirs: Vec<_> = fs::read_dir(cache.join("snapshots"))
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.is_dir())
            .collect();
        let main = fs::read_to_string(cache.join("refs/main")).unwrap_or_default();
        dirs.sort_by_key(|dir| (!dir.ends_with(main.trim()), dir.clone()));
        dirs
    }
}

impl TrainingTarget for Model {
    fn inspect_weights(&self) -> Result<EvolutionHint> {
        self.check_local()?;
        let glimmer = self.is_glimmer_15();
        let mut hint = EvolutionHint {
            glimmer,
            ..Default::default()
        };
        if let Some(hub) = ModelHub::local() {
            let repo = if glimmer { GLIMMER } else { &self.name };
            hint.directory = hub
                .snapshots(repo)
                .into_iter()
                .filter_map(|dir| dir.canonical_weights().ok())
                .find(|dir| self.match_target(dir).is_ok())
                .and_then(|dir| dir.into_os_string().into_string().ok());
            hint.inference_export = glimmer
                && hub
                    .snapshots(&format!("{GLIMMER}-ExecuTorch"))
                    .iter()
                    .any(|dir| {
                        ["metal-int4-text", "metal-int4-text-vision"]
                            .iter()
                            .any(|variant| dir.join(variant).join("model.pte").is_file())
                    });
        }
        Ok(hint)
    }

    fn bind_weights(&self, target: &str, mps: bool) -> Result<EvolutionConfig> {
        self.check_local()?;
        let target = Path::new(target.trim()).canonical_weights()?;
        self.match_target(&target)?;
        let target = target
            .into_os_string()
            .into_string()
            .map_err(|_| "无法读取模型路径")?;
        Ok(EvolutionConfig {
            enabled: true,
            target,
            glimmer: self.is_glimmer_15(),
            mps,
            epoch: Uuid::new_v4().to_string(),
        })
    }
}
