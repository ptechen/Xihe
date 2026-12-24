//! 原生 Anthropic Messages API。一个实例绑定一个服务地址及其认证方式。
//!
//! ```no_run
//! use xihe_ecs_agent::agent_llm::{AnthropicProvider, ChatClient, LlmError};
//!
//! # async fn run() -> Result<(), LlmError> {
//! let client = ChatClient::from_provider(AnthropicProvider::from_env()?);
//! let reply = client.ask("用中文简明回答。", "什么是 ECS？").await?;
//! println!("{reply}");
//! # Ok(()) }
//! ```
mod stream;
mod wire;

use super::wire::{error_from_status, parse_retry_after};
use super::{Capabilities, GenerationRequest, GenerationResponse, LlmError, Provider, StreamBox};
use reqwest::{
    Client, Response, Url,
    header::{HeaderMap, HeaderValue, RETRY_AFTER},
};
use std::{sync::Arc, time::Duration};

/// 默认采用仍受支持、兼容常见网关的版本。
pub const VERSION: &str = "2023-06-01";

#[derive(Clone)]
enum Credential {
    ApiKey(String),
    Bearer(String),
}

/// 用 [`AnthropicConfig::new`] 指定模型，再选择认证、服务地址与缓存策略。
#[derive(Clone)]
pub struct AnthropicConfig {
    /// 服务根地址或以 /v1 结尾的 API 前缀。
    pub base_url: String,
    /// 请求未指定模型时的默认 ID。
    pub model: String,
    /// anthropic-version 请求头。
    pub version: String,
    /// 请求未指定输出上限时的 max_tokens。
    pub max_tokens: u32,
    /// 是否通过顶层 cache_control 启用自动前缀缓存。
    pub prompt_cache: bool,
    /// 连接、非流式请求及流式读空闲的超时时间。
    pub timeout: Duration,
    credential: Option<Credential>,
}

impl std::fmt::Debug for AnthropicConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicConfig")
            .field("model", &self.model)
            .field("version", &self.version)
            .field("max_tokens", &self.max_tokens)
            .field("prompt_cache", &self.prompt_cache)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl AnthropicConfig {
    /// 默认使用官方服务。匿名请求只允许发往本机。
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.anthropic.com/v1".into(),
            model: model.into(),
            version: VERSION.into(),
            max_tokens: 4096,
            prompt_cache: false,
            timeout: Duration::from_secs(120),
            credential: None,
        }
    }

    /// 读取 ANTHROPIC_MODEL、可选 ANTHROPIC_BASE_URL，以及 API key 或 Bearer 令牌。
    pub fn from_env() -> Result<Self, LlmError> {
        let read = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let mut cfg = Self::new(
            read("ANTHROPIC_MODEL")
                .ok_or_else(|| LlmError::config("ANTHROPIC_MODEL is not set"))?,
        );
        if let Some(base) = read("ANTHROPIC_BASE_URL") {
            cfg.base_url = base;
        }
        match (read("ANTHROPIC_API_KEY"), read("ANTHROPIC_AUTH_TOKEN")) {
            (Some(key), None) => Ok(cfg.with_api_key(key)),
            (None, Some(token)) => Ok(cfg.with_auth_token(token)),
            (None, None) => Err(LlmError::config(
                "set ANTHROPIC_API_KEY or ANTHROPIC_AUTH_TOKEN",
            )),
            _ => Err(LlmError::config(
                "choose one Anthropic credential, not both",
            )),
        }
    }

    /// 选择服务地址，支持带路径前缀的网关。
    pub fn with_base_url(mut self, base: impl Into<String>) -> Self {
        self.base_url = base.into();
        self
    }

    /// 以 x-api-key 方式发送凭据。
    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.credential = Some(Credential::ApiKey(key.into()));
        self
    }

    /// 以 Authorization: Bearer 方式发送凭据。
    pub fn with_auth_token(mut self, token: impl Into<String>) -> Self {
        self.credential = Some(Credential::Bearer(token.into()));
        self
    }

    /// 使用服务端的临时自动缓存，默认关闭。
    pub fn with_prompt_cache(mut self, enabled: bool) -> Self {
        self.prompt_cache = enabled;
        self
    }

    fn headers(&self, local: bool) -> Result<HeaderMap, LlmError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            "anthropic-version",
            HeaderValue::from_str(&self.version)
                .map_err(|_| LlmError::config("invalid Anthropic version"))?,
        );
        if let Some(auth) = &self.credential {
            let (header, prefix, token) = match auth {
                Credential::ApiKey(key) => ("x-api-key", "", key.as_str()),
                Credential::Bearer(token) => ("authorization", "Bearer ", token.as_str()),
            };
            if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(LlmError::config("invalid Anthropic credential"));
            }
            let mut value = HeaderValue::from_str(&format!("{prefix}{token}"))
                .map_err(|_| LlmError::config("invalid Anthropic credential"))?;
            value.set_sensitive(true);
            headers.insert(header, value);
        } else if !local {
            return Err(LlmError::config(
                "remote Anthropic service requires credentials",
            ));
        }
        Ok(headers)
    }
}

/// 共享连接池，禁止自动重定向，回环请求绕过系统代理。
#[derive(Clone)]
pub struct AnthropicProvider {
    config: Arc<AnthropicConfig>,
    url: Url,
    http: Client,
}

impl AnthropicProvider {
    /// 校验配置并构建提供方。不会发起探测请求。
    pub fn new(config: AnthropicConfig) -> Result<Self, LlmError> {
        if config.model.trim().is_empty()
            || config.version.trim().is_empty()
            || config.max_tokens == 0
        {
            return Err(LlmError::config(
                "expected a model, API version and positive max_tokens",
            ));
        }
        let mut url = Url::parse(config.base_url.trim())
            .map_err(|_| LlmError::config("invalid Anthropic base URL"))?;
        let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if url.host().is_none()
            || !(url.scheme() == "https" || local && url.scheme() == "http")
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(LlmError::config(
                "use HTTPS or HTTP on loopback without credentials or query strings",
            ));
        }
        let path = url.path().trim_end_matches('/');
        let base = path
            .strip_suffix("/v1/messages")
            .or_else(|| path.strip_suffix("/v1"))
            .unwrap_or(path);
        url.set_path(&format!("{base}/v1/messages"));
        let mut builder = Client::builder()
            .connect_timeout(config.timeout)
            .read_timeout(config.timeout)
            .default_headers(config.headers(local)?)
            .redirect(reqwest::redirect::Policy::none());
        if local {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|_| LlmError::config("cannot create Anthropic client"))?;
        Ok(Self {
            config: Arc::new(config),
            url,
            http,
        })
    }

    /// 通过环境变量创建提供方。
    pub fn from_env() -> Result<Self, LlmError> {
        Self::new(AnthropicConfig::from_env()?)
    }

    /// 获取此客户端的配置。
    pub fn config(&self) -> &AnthropicConfig {
        &self.config
    }

    async fn send(&self, request: &GenerationRequest, stream: bool) -> Result<Response, LlmError> {
        let body = wire::encode(request, &self.config, stream)?;
        let mut req = self.http.post(self.url.clone()).json(&body);
        if !stream {
            req = req.timeout(self.config.timeout);
        }
        self.execute(req).await
    }

    /// 列出服务返回的第一页可用模型 ID。沿用消息请求的认证和禁止重定向策略。
    pub async fn list_models(&self) -> Result<Vec<String>, LlmError> {
        let url = self
            .url
            .join("models")
            .map_err(|_| LlmError::config("invalid model list endpoint"))?;
        let response = self
            .execute(self.http.get(url).timeout(self.config.timeout))
            .await?;
        let value = self.read_json(response).await?;
        value["data"]
            .as_array()
            .ok_or_else(|| LlmError::decode("missing model list"))?
            .iter()
            .map(|model| wire::required(model, "id").map(String::from))
            .collect()
    }

    async fn read_json(&self, mut response: Response) -> Result<serde_json::Value, LlmError> {
        let mut bytes = Vec::new();
        while let Some(frame) = response
            .chunk()
            .await
            .map_err(|e| transport(e, self.config.timeout))?
        {
            if bytes.len() + frame.len() > 8 * 1024 * 1024 {
                return Err(LlmError::decode("Anthropic response too large"));
            }
            bytes.extend_from_slice(&frame);
        }
        serde_json::from_slice(&bytes).map_err(LlmError::decode)
    }

    async fn execute(&self, req: reqwest::RequestBuilder) -> Result<Response, LlmError> {
        let response = tokio::time::timeout(self.config.timeout, req.send())
            .await
            .map_err(|_| LlmError::Timeout {
                elapsed: self.config.timeout,
            })?
            .map_err(|e| transport(e, self.config.timeout))?;
        let status = response.status();
        if !status.is_success() {
            let retry = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|h| h.to_str().ok())
                .and_then(parse_retry_after);
            // 不将上游可能回显的凭据和用户输入拼入日志。
            return Err(error_from_status(
                status.as_u16(),
                format!("Anthropic returned {status}"),
                retry,
            ));
        }
        Ok(response)
    }
}

fn transport(e: reqwest::Error, timeout: Duration) -> LlmError {
    if e.is_timeout() {
        LlmError::Timeout { elapsed: timeout }
    } else {
        LlmError::transport(e.without_url())
    }
}

#[async_trait::async_trait]
impl Provider for AnthropicProvider {
    fn id(&self) -> &str {
        "anthropic"
    }
    fn default_model(&self) -> &str {
        &self.config.model
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            tools: true,
            streaming: true,
            ..Capabilities::default()
        }
    }
    async fn generate(&self, request: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        wire::decode(self.read_json(self.send(request, false).await?).await?)
    }
    async fn stream(&self, request: &GenerationRequest) -> Result<StreamBox, LlmError> {
        let response = self.send(request, true).await?;
        Ok(stream::messages(response, self.config.timeout))
    }
}

#[cfg(test)]
mod tests;
