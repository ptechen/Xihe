//! 桌面模型配置。读取旧版配置，保存时只持久化连接参数。

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

/// 桌面模型来源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelMode {
    /// 兼容旧配置。缺少密钥时继续使用离线演示。
    #[default]
    Auto,
    /// 脚本化离线演示。
    Demo,
    /// 回环接口上的 OpenAI 兼容服务。
    Local,
    /// 使用密钥的 HTTPS 服务。
    Remote,
}

/// 桌面模型设置。密钥仅用于当前进程，兼容读取旧版 JSON 中的密钥。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// 模型来源。
    #[serde(default)]
    pub mode: ModelMode,
    /// 端点基址，例如 `https://api.openai.com/v1`。
    pub base_url: String,
    /// 仅远程模式必填。
    #[serde(default, skip_serializing)]
    pub api_key: String,
    /// 模型名。
    pub model: String,
}

impl std::fmt::Debug for ModelConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelConfig")
            .field("mode", &self.mode)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            mode: ModelMode::Auto,
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
        }
    }
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

impl ModelConfig {
    /// 解析旧配置中的隐式模式。
    pub fn resolved_mode(&self) -> ModelMode {
        match self.mode {
            ModelMode::Auto if self.api_key.trim().is_empty() => ModelMode::Demo,
            ModelMode::Auto if Url::parse(&self.base_url).is_ok_and(|url| loopback(&url)) => {
                ModelMode::Local
            }
            ModelMode::Auto => ModelMode::Remote,
            mode => mode,
        }
    }

    /// 是否使用网络提供方。
    pub fn is_live(&self) -> bool {
        self.resolved_mode() != ModelMode::Demo
    }

    /// 验证设置，规范化地址和字段；不发出网络请求。
    pub fn validated(&self) -> Result<Self, &'static str> {
        let mode = self.resolved_mode();
        if mode == ModelMode::Demo {
            return Ok(Self {
                mode,
                ..Self::default()
            });
        }
        let url = Url::parse(self.base_url.trim()).map_err(|_| "Enter a valid base URL.")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port() == Some(0)
        {
            return Err("Use an HTTP(S) base URL without credentials, query or fragment.");
        }
        if url
            .path()
            .trim_end_matches('/')
            .ends_with("/chat/completions")
        {
            return Err("Remove /chat/completions from the base URL.");
        }
        if mode == ModelMode::Local && !loopback(&url) {
            return Err("Local mode requires localhost or a loopback IP address.");
        }
        if mode == ModelMode::Remote && (loopback(&url) || url.scheme() != "https") {
            return Err("Use HTTPS for remote servers or select Local for loopback.");
        }
        let model = self.model.trim();
        if model.is_empty() || model.chars().any(char::is_control) {
            return Err("Enter a model ID.");
        }
        let key = self.api_key.trim();
        if mode == ModelMode::Remote && key.is_empty() {
            return Err("Enter an API key for this session.");
        }
        if !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("API key contains invalid characters.");
        }
        Ok(Self {
            mode,
            base_url: url.as_str().trim_end_matches('/').into(),
            api_key: key.into(),
            model: model.into(),
        })
    }

    /// 配置文件路径。
    pub fn path() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".xihe-desktop.json"))
    }

    /// 文件优先，未保存设置时读取 OpenAI 环境变量。
    pub fn load() -> Self {
        let defaults = Self::default();
        let env = Self {
            base_url: std::env::var("OPENAI_BASE_URL").unwrap_or(defaults.base_url),
            api_key: std::env::var("OPENAI_API_KEY").unwrap_or_default(),
            model: std::env::var("OPENAI_MODEL").unwrap_or(defaults.model),
            mode: ModelMode::Auto,
        };
        let saved = Self::path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok());
        Self::resolve(saved, env)
    }

    fn resolve(saved: Option<Self>, env: Self) -> Self {
        let mut config = if let Some(mut saved) = saved {
            // 不把环境中的密钥转交给其他基址。旧版空密钥配置保持离线。
            if matches!(saved.mode, ModelMode::Remote | ModelMode::Local)
                && saved.api_key.is_empty()
                && saved.base_url.trim_end_matches('/') == env.base_url.trim_end_matches('/')
            {
                saved.api_key = env.api_key;
            }
            saved
        } else {
            env
        };
        config.mode = config.resolved_mode();
        config
    }

    /// 原子替换配置文件，始终省略密钥。
    pub fn save(&self) -> io::Result<()> {
        let path = Self::path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        self.save_at(&path)
    }

    fn save_at(&self, path: &Path) -> io::Result<()> {
        let config = self
            .validated()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let mut tmp = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| io::Error::other("missing directory"))?,
        )?;
        serde_json::to_writer_pretty(&mut tmp, &config)?;
        tmp.flush()?;
        tmp.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(url: &str) -> ModelConfig {
        ModelConfig {
            mode: ModelMode::Local,
            base_url: url.into(),
            model: " test-model ".into(),
            api_key: String::new(),
        }
    }

    #[test]
    fn local_is_explicit_and_restricted_to_loopback() {
        for base in [
            "http://localhost:8000/v1/",
            "http://127.0.0.1:11434/v1",
            "http://[::1]:8000/v1",
        ] {
            let config = local(base).validated().unwrap();
            assert_eq!(config.model, "test-model");
            assert_eq!(config.base_url, base.trim_end_matches('/'));
            assert!(config.is_live());
            assert!(config.api_key.is_empty());
        }
        for base in [
            "http://localhost.example/v1",
            "https://example.com",
            "file:///tmp",
            "http://key@localhost",
            "http://127.0.0.1:0",
            "http://localhost/v1/chat/completions",
            "http://localhost?key=x",
            "http://127.0.0.1#foo",
        ] {
            assert!(local(base).validated().is_err(), "{base}");
        }
        let mut remote = ModelConfig {
            mode: ModelMode::Remote,
            ..Default::default()
        };
        assert!(remote.validated().is_err());
        remote.api_key = "secret".into();
        assert!(remote.validated().is_ok());
        remote.base_url = "http://example.com/v1".into();
        assert!(remote.validated().is_err());
    }

    #[test]
    fn legacy_empty_key_stays_offline_and_environment_keys_are_endpoint_scoped() {
        let env = ModelConfig {
            api_key: "test-key".into(),
            ..Default::default()
        };
        let old = serde_json::from_str(
            r#"{"base_url":"http://localhost:9000/v1","api_key":"","model":"m"}"#,
        )
        .unwrap();
        assert_eq!(
            ModelConfig::resolve(Some(old), env.clone()).mode,
            ModelMode::Demo
        );
        let mut saved = ModelConfig {
            mode: ModelMode::Remote,
            ..Default::default()
        };
        assert_eq!(
            ModelConfig::resolve(Some(saved.clone()), env.clone()).api_key,
            "test-key"
        );
        saved.base_url = "https://other.example/v1".into();
        assert!(ModelConfig::resolve(Some(saved), env).api_key.is_empty());
    }

    #[test]
    fn save_replaces_legacy_key_without_serializing_or_logging_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(&path, "old-key").unwrap();
        let config = ModelConfig {
            api_key: "test-key".into(),
            ..Default::default()
        };
        config.save_at(&path).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert!(!text.contains("key"));
        assert!(!format!("{config:?}").contains("test-key"));
        let restored: ModelConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.mode, ModelMode::Remote);
        assert!(restored.api_key.is_empty());
        assert!(restored.validated().is_err());
    }
}
