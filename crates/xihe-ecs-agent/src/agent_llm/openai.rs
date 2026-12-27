//! 一个 OpenAI 兼容的聊天补全提供方，置于 `openai` feature 之后。
//!
//! 这里只有 HTTP 传输；请求与响应编码位于 [`crate::agent_llm::wire`]，
//! 即使没有此 feature 它也会被编译与测试。启用 `openai` 会引入
//! `reqwest`，因此工作区首次以该 feature 构建时需要注册表访问。

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent_llm::GenerationResponse;
use crate::agent_llm::error::LlmError;
use crate::agent_llm::message::StreamChunk;
use crate::agent_llm::provider::{Capabilities, Provider, StreamBox};
use crate::agent_llm::request::GenerationRequest;
use crate::agent_llm::wire::{
    StreamDecoder, error_from_status, parse_completion, parse_retry_after, take_sse_line, to_wire,
};

/// 地址语法和服务地址策略分别处理，便于宿主提示用户修改配置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointError {
    /// 无法解析为绝对 URL。
    InvalidUrl,
    /// 地址不满足服务协议、凭据或路径要求。
    Disallowed,
    /// 上下文容量过小或输出预留超出窗口。
    InvalidWindow,
}

impl std::fmt::Display for EndpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidWindow => {
                "上下文窗口应为 1024 到 4194304 个 token，至少为输入留出 256 个 token"
            }
            Self::InvalidUrl => "请填写完整服务地址",
            Self::Disallowed => {
                "请填写模型 ID 和 HTTPS 服务地址，本机可用 HTTP。地址填写到 /v1，不含凭据和接口名。"
            }
        })
    }
}
impl std::error::Error for EndpointError {}

/// 用户配置的服务根地址。仅允许 HTTPS 或本机 HTTP，禁止在 URL 中携带凭据。
pub struct ModelEndpoint {
    url: reqwest::Url,
    local: bool,
}

impl ModelEndpoint {
    /// 校验工作台的模型连接及上下文预算，推理与本地训练共用同一规则。
    pub fn for_chat(
        base: &str,
        name: &str,
        window: u32,
        reserve: u32,
    ) -> Result<Self, EndpointError> {
        if !(1024..=4_194_304).contains(&window) || reserve > window - 256 {
            return Err(EndpointError::InvalidWindow);
        }
        let endpoint = Self::parse(base)?;
        if name.is_empty()
            || name.len() > 256
            || base.len() > 1024
            || endpoint.base().ends_with("/messages")
        {
            return Err(EndpointError::Disallowed);
        }
        Ok(endpoint)
    }

    /// 验证地址，拒绝已经包含聊天补全路径的 URL。
    pub fn parse(base: &str) -> Result<Self, EndpointError> {
        let url = reqwest::Url::parse(base.trim()).map_err(|_| EndpointError::InvalidUrl)?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if base.contains('\0')
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(url.scheme() == "https" || (local && url.scheme() == "http"))
            || url
                .path()
                .trim_end_matches('/')
                .ends_with("/chat/completions")
        {
            return Err(EndpointError::Disallowed);
        }
        Ok(Self { url, local })
    }

    /// 去除末尾分隔符后的地址。
    pub fn base(&self) -> &str {
        self.url.as_str().trim_end_matches('/')
    }

    /// 回环服务不经过系统代理。
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// 使用固定地址和独立凭据创建 OpenAI 兼容连接，不跟随重定向。
    pub fn openai(
        &self,
        model: &str,
        api_key: Option<String>,
        timeout: Duration,
    ) -> Result<OpenAiProvider, LlmError> {
        OpenAiProvider::fixed_endpoint(
            OpenAiConfig {
                base_url: self.base().to_owned(),
                model: model.to_owned(),
                api_key,
                timeout,
                headers: vec![],
            },
            self.local,
        )
    }
}

/// 仅返回完整文本的单图问答。
#[async_trait]
pub trait ImageCompletion {
    /// 请求不声明任何工具，拒绝截断结果、工具调用及超过 1 MiB 的响应。
    async fn image_completion(
        &self,
        system: &str,
        text: &str,
        image: &str,
        max_tokens: u32,
    ) -> Result<String, LlmError>;
}

#[async_trait]
impl ImageCompletion for OpenAiProvider {
    async fn image_completion(
        &self,
        system: &str,
        text: &str,
        image: &str,
        max_tokens: u32,
    ) -> Result<String, LlmError> {
        let body = json!({"model": self.config.model, "max_tokens": max_tokens, "messages":[
            {"role":"system","content":system},
            {"role":"user","content":[{"type":"text","text":text},
                {"type":"image_url","image_url":{"url":image}}]}]});
        let started = Instant::now();
        let mut response = self
            .request(body)
            .timeout(self.config.timeout)
            .send()
            .await
            .map_err(|e| map_send_error(e, started))?;
        if !response.status().is_success() {
            return Err(LlmError::api(
                response.status().as_u16(),
                "image request rejected",
            ));
        }
        let mut raw = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| map_send_error(e, started))?
        {
            if raw.len() + chunk.len() > 1024 * 1024 {
                return Err(LlmError::decode("image response too large"));
            }
            raw.extend_from_slice(&chunk)
        }
        let data: Value =
            serde_json::from_slice(&raw).map_err(|_| LlmError::decode("invalid image response"))?;
        let choice = &data["choices"][0];
        if choice["finish_reason"] != "stop" || !choice["message"]["tool_calls"].is_null() {
            return Err(LlmError::decode("incomplete image response"));
        }
        choice["message"]["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| LlmError::decode("empty image response"))
    }
}

/// 在何处、以何种方式连接服务器。
#[derive(Clone)]
pub struct OpenAiConfig {
    /// 服务器根地址，不含 `/chat/completions` 后缀。
    pub base_url: String,
    /// Bearer 令牌；`None` 则以未鉴权方式发送请求。
    pub api_key: Option<String>,
    /// 在请求体中发送的模型名。
    pub model: String,
    /// 连接超时、非流式调用的总截止时间，以及流帧之间允许的空闲间隔。
    /// 停滞的连接会浮现为 [`LlmError::Timeout`]；
    /// 健康的长流不会被它截断。
    pub timeout: Duration,
    /// 额外头部，例如网关部署用的 `api-version`。
    pub headers: Vec<(String, String)>,
}

impl std::fmt::Debug for OpenAiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiConfig")
            .field("model", &self.model)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl OpenAiConfig {
    /// 读取 `OPENAI_BASE_URL`（或 `XIHE_OPENAI_BASE_URL`）、`OPENAI_API_KEY`
    /// 与 `XIHE_MODEL`（或 `OPENAI_MODEL`）。
    pub fn from_env() -> Result<Self, LlmError> {
        let read = |keys: &[&str]| -> Option<String> {
            keys.iter()
                .find_map(|key| std::env::var(key).ok())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Self::build(
            read(&["XIHE_OPENAI_BASE_URL", "OPENAI_BASE_URL"]).as_deref(),
            read(&["OPENAI_API_KEY"]).as_deref(),
            read(&["XIHE_MODEL", "OPENAI_MODEL"]).as_deref(),
        )
    }

    /// 环境变量读取规则，单独拆出以便测试能喂入显式值——
    /// edition 2024 使 `set_var` 成为 unsafe，因此绝不触碰进程环境变量。
    pub fn build(
        base_url: Option<&str>,
        api_key: Option<&str>,
        model: Option<&str>,
    ) -> Result<Self, LlmError> {
        let api_key = api_key.map(str::to_string);
        if api_key.is_none() {
            return Err(LlmError::config(
                "OPENAI_API_KEY is not set; export it or use MockProvider for offline runs",
            ));
        }
        Ok(Self {
            base_url: trim_slashes(base_url.unwrap_or("https://api.openai.com/v1")),
            api_key,
            model: model.unwrap_or("gpt-4o-mini").to_string(),
            timeout: Duration::from_secs(120),
            headers: Vec::new(),
        })
    }

    /// 替换请求与流空闲超时。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 替换请求未指明模型时所发送的模型。
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// 在每个请求上发送一个额外头部。
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// 此 base URL 对应的聊天补全端点。
    pub fn completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }
}

fn trim_slashes(value: &str) -> String {
    value.trim_end_matches('/').to_string()
}

/// 通过 HTTP 连接的聊天补全服务器。
#[derive(Clone)]
pub struct OpenAiProvider {
    config: Arc<OpenAiConfig>,
    http: reqwest::Client,
}

impl OpenAiProvider {
    /// 构建提供方，在各次调用间共享一个 HTTP 客户端。
    pub fn new(config: OpenAiConfig) -> Self {
        // 共享客户端上不设总截止时间：那也会限制 SSE 体读取，
        // 截断健康的长流。`generate` 为每个请求设置自己的总截止时间；
        // `stream` 则改为依赖空闲间隔。
        let http = reqwest::Client::builder()
            .connect_timeout(config.timeout)
            .build()
            .unwrap_or_default();
        Self {
            config: Arc::new(config),
            http,
        }
    }

    /// 固定到用户选择的服务，不跟随重定向。连接本机服务时可绕过系统代理。
    pub fn fixed_endpoint(config: OpenAiConfig, bypass_proxy: bool) -> Result<Self, LlmError> {
        Self::fixed_endpoint_with_ca(config, bypass_proxy, None)
    }

    /// 可选地信任宿主指定的私有 PEM 根证书，保留主机名校验和禁止重定向的限制。
    pub fn fixed_endpoint_with_ca(
        config: OpenAiConfig,
        bypass_proxy: bool,
        ca: Option<&[u8]>,
    ) -> Result<Self, LlmError> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(config.timeout)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(pem) = ca {
            let root = reqwest::Certificate::from_pem(pem)
                .map_err(|_| LlmError::config("invalid root certificate"))?;
            builder = builder.add_root_certificate(root);
        }
        if bypass_proxy {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|error| LlmError::config(error.to_string()))?;
        Ok(Self {
            config: Arc::new(config),
            http,
        })
    }

    /// 从环境构建提供方。
    pub fn from_env() -> Result<Self, LlmError> {
        Ok(Self::new(OpenAiConfig::from_env()?))
    }

    /// 此提供方发送的配置。
    pub fn config(&self) -> &OpenAiConfig {
        &self.config
    }

    /// 替换此提供方上的模型，克隆不受影响。
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let mut config = self.config.as_ref().clone();
        config.model = model.into();
        self.config = Arc::new(config);
        self
    }

    fn request(&self, body: Value) -> reqwest::RequestBuilder {
        let mut builder = self
            .http
            .post(self.config.completions_url())
            .header("content-type", "application/json")
            .json(&body);
        if let Some(key) = &self.config.api_key {
            builder = builder.header("authorization", format!("Bearer {key}"));
        }
        for (name, value) in &self.config.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn id(&self) -> &str {
        "openai"
    }

    fn default_model(&self) -> &str {
        &self.config.model
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            tools: true,
            streaming: true,
            vision: true,
            json_mode: true,
        }
    }

    async fn generate(&self, request: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        let mut body = to_wire(request, &self.config.model);
        body["stream"] = json!(false);
        let started = Instant::now();
        let response = self
            .request(body)
            .timeout(self.config.timeout)
            .send()
            .await
            .map_err(|error| map_send_error(error, started))?;
        let status = response.status().as_u16();
        let retry_after = retry_after_header(&response);
        let text = response
            .text()
            .await
            .map_err(|error| LlmError::transport(error.to_string()))?;
        if !(200..300).contains(&status) {
            return Err(error_from_status(status, text, retry_after));
        }
        let value: Value =
            serde_json::from_str(&text).map_err(|error| LlmError::decode(error.to_string()))?;
        tracing::debug!(
            model = %self.config.model,
            millis = started.elapsed().as_millis() as u64,
            "chat completion finished"
        );
        parse_completion(value)
    }

    async fn stream(&self, request: &GenerationRequest) -> Result<StreamBox, LlmError> {
        let mut body = to_wire(request, &self.config.model);
        body["stream"] = json!(true);
        body["stream_options"] = json!({ "include_usage": true });
        // 限制连接 + 头部，但不限制体：健康的长流必须比此截止时间
        // 活得更久，因此只有下面的空闲间隔来管控它。
        let response = tokio::time::timeout(self.config.timeout, self.request(body).send())
            .await
            .map_err(|_| LlmError::Timeout {
                elapsed: self.config.timeout,
            })?
            .map_err(|error| map_send_error(error, Instant::now()))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let retry_after = retry_after_header(&response);
            let text = response.text().await.unwrap_or_default();
            return Err(error_from_status(status, text, retry_after));
        }
        // 在等待网络数据时也监听接收端关闭，取消时立即释放连接。
        let (sender, receiver) = mpsc::channel::<Result<StreamChunk, LlmError>>(32);
        let idle_timeout = self.config.timeout;
        let mut bytes = response.bytes_stream();
        tokio::spawn(async move {
            let mut decoder = StreamDecoder::default();
            let mut finished = false;
            let mut pending = Vec::new();
            loop {
                let next = tokio::select! {
                    _ = sender.closed() => return,
                    next = tokio::time::timeout(idle_timeout, bytes.next()) => next,
                };
                let frame = match next {
                    Err(_) => {
                        let _ = sender
                            .send(Err(LlmError::Timeout {
                                elapsed: idle_timeout,
                            }))
                            .await;
                        return;
                    }
                    Ok(None) => {
                        if decoder.has_pending_calls() {
                            let _ = sender
                                .send(Err(LlmError::decode("stream ended during a tool call")))
                                .await;
                        } else if !finished {
                            // [DONE] exits at the decoder below. A bare EOF is not a successful reply.
                            let _ = sender
                                .send(Err(LlmError::decode("stream ended before a finish marker")))
                                .await;
                        }
                        return;
                    }
                    Ok(Some(Err(error))) => {
                        let _ = sender
                            .send(Err(LlmError::transport(error.to_string())))
                            .await;
                        return;
                    }
                    Ok(Some(Ok(chunk))) => chunk,
                };
                // HTTP 帧可在中文字符中间断开。按完整 SSE 行解码，保留未完成的字节。
                let Some(end) = frame.iter().rposition(|&b| b == b'\n') else {
                    pending.extend_from_slice(&frame);
                    continue;
                };
                pending.extend_from_slice(&frame[..=end]);
                let mut buffer = String::from_utf8_lossy(&pending).into_owned();
                pending.clear();
                pending.extend_from_slice(&frame[end + 1..]);
                while let Some(line) = take_sse_line(&mut buffer) {
                    if line == "[DONE]" && !decoder.has_pending_calls() {
                        return;
                    }
                    match decoder.push(&line) {
                        Ok(Some(chunk)) => {
                            finished |= chunk.is_last();
                            if sender.send(Ok(chunk)).await.is_err() || line == "[DONE]" {
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            let _ = sender.send(Err(error)).await;
                            return;
                        }
                    }
                }
            }
        });
        Ok(stream_channel_to_pin_box(receiver))
    }
}

/// 将 mpsc 接收端转为 `StreamBox`；单独拆出以使类型强制转换清晰。
fn stream_channel_to_pin_box(receiver: mpsc::Receiver<Result<StreamChunk, LlmError>>) -> StreamBox {
    Box::pin(stream::unfold(receiver, move |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    }))
}

/// 对传输层失败分类，保持超时可区分。
fn map_send_error(error: reqwest::Error, started: Instant) -> LlmError {
    if error.is_timeout() {
        return LlmError::Timeout {
            elapsed: started.elapsed(),
        };
    }
    if error.is_builder() {
        return LlmError::config(format!("request could not be built: {error}"));
    }
    LlmError::transport(error.to_string())
}

/// 在响应头部仍可用、体尚未被消费时读取 `Retry-After` 提示。
fn retry_after_header(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(parse_retry_after)
}

/// 问一个问题并返回答案文本。
pub async fn ask(
    provider: &OpenAiProvider,
    system: &str,
    question: &str,
) -> Result<String, LlmError> {
    let request = GenerationRequest::new(provider.default_model().to_string())
        .with_system(system)
        .with_user(question);
    Ok(provider.generate(&request).await?.content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> OpenAiConfig {
        OpenAiConfig::build(Some("http://127.0.0.1:1/v1/"), Some("test-key"), Some("m"))
            .unwrap()
            .with_timeout(Duration::from_millis(200))
    }

    #[test]
    fn configuration_is_validated_before_any_call() {
        assert!(
            OpenAiConfig::build(None, None, None).is_err(),
            "a missing key is a configuration error, not a silent 401 later"
        );
        let config = config();
        assert_eq!(
            config.base_url, "http://127.0.0.1:1/v1",
            "trailing slash trimmed"
        );
        assert_eq!(
            config.completions_url(),
            "http://127.0.0.1:1/v1/chat/completions"
        );
        let defaults = OpenAiConfig::build(None, Some("k"), None).unwrap();
        assert_eq!(defaults.base_url, "https://api.openai.com/v1");
        assert_eq!(defaults.model, "gpt-4o-mini");
    }

    #[test]
    fn headers_and_model_are_overridable() {
        let provider = OpenAiProvider::new(
            config()
                .with_header("x-trace", "abc")
                .with_model("qwen-max"),
        );
        assert_eq!(provider.default_model(), "qwen-max");
        assert_eq!(
            provider.config().headers,
            vec![("x-trace".to_string(), "abc".to_string())]
        );
        assert_eq!(provider.id(), "openai");
        assert!(provider.capabilities().streaming);
        assert!(provider.capabilities().tools);
    }

    #[tokio::test]
    async fn an_unreachable_server_is_a_retryable_transport_failure() {
        let provider = OpenAiProvider::new(config());
        let error = provider
            .generate(&GenerationRequest::new("m").with_user("hi"))
            .await
            .unwrap_err();
        assert!(
            error.is_retryable(),
            "connection refused must be retried: {error}"
        );
        assert_eq!(error.root().kind(), "transport");
    }

    #[tokio::test]
    async fn streaming_an_unreachable_server_fails_before_the_stream_starts() {
        let provider = OpenAiProvider::new(config());
        // `StreamBox` 不是 `Debug`，因此对结果做匹配而非 unwrap。
        let error = match provider
            .stream(&GenerationRequest::new("m").with_user("hi"))
            .await
        {
            Ok(_) => panic!("an unreachable server must fail before the stream starts"),
            Err(error) => error,
        };
        assert_eq!(error.root().kind(), "transport");
    }

    #[tokio::test]
    async fn ask_uses_the_provider_default_model() {
        // 没有服务器：失败仍必须指明传输层，而非 panic。
        let provider = OpenAiProvider::new(config());
        assert!(ask(&provider, "be brief", "hi").await.is_err());
    }

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const SSE_HEAD: &[u8] =
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
    const SSE_FRAME: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"tok\"}}]}\n\n";

    /// 绑定一个一次性 HTTP 服务器：读尽请求头部，然后把套接字
    /// 交给 `respond`。返回可供提供方指向的 base URL。
    async fn spawn_server<F, Fut>(respond: F) -> String
    where
        F: FnOnce(TcpStream) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let mut seen = Vec::new();
            loop {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                seen.extend_from_slice(&buf[..n]);
                if seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            respond(socket).await;
        });
        format!("http://{addr}/v1")
    }

    #[test]
    fn fixed_model_endpoint_limits_credentials_and_paths() {
        for url in [
            "http://example.com",
            "https://key@example.com",
            "https://example.com/?key=secret",
            "https://example.com/v1/chat/completions/",
        ] {
            assert!(ModelEndpoint::parse(url).is_err());
        }
        let endpoint = ModelEndpoint::parse("http://[::1]/v1/").unwrap();
        assert!(endpoint.is_local());
        assert_eq!(endpoint.base(), "http://[::1]/v1");
    }

    #[tokio::test]
    async fn vision_only_accepts_complete_text() {
        for (reason, calls, success) in [
            ("stop", Value::Null, true),
            ("length", Value::Null, false),
            ("stop", json!([{}]), false),
        ] {
            let body = json!({"choices":[{"finish_reason":reason,"message":{"content":"result","tool_calls":calls}}]}).to_string();
            let base = spawn_server(move |mut socket| async move {
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            })
            .await;
            let provider = ModelEndpoint::parse(&base)
                .unwrap()
                .openai("vision", None, Duration::from_secs(5))
                .unwrap();
            let reply = provider
                .image_completion("system", "question", "data:image/png;base64,eA==", 32)
                .await;
            assert_eq!(reply.as_deref().ok(), success.then_some("result"));
        }
    }

    #[tokio::test]
    async fn partial_text_followed_by_eof_requires_a_finish_marker() {
        for finished in [false, true] {
            let base = spawn_server(move |mut socket| async move {
                socket.write_all(SSE_HEAD).await.unwrap();
                socket.write_all(SSE_FRAME).await.unwrap();
                if finished {
                    socket
                        .write_all(b"data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n")
                        .await
                        .unwrap();
                }
            })
            .await;
            let provider = OpenAiProvider::new(
                OpenAiConfig::build(Some(&base), Some("k"), Some("m")).unwrap(),
            );
            let mut stream = provider
                .stream(&GenerationRequest::new("m").with_user("hi"))
                .await
                .unwrap();
            assert_eq!(stream.next().await.unwrap().unwrap().text, "tok");
            let terminal = stream.next().await.unwrap();
            if finished {
                assert!(terminal.unwrap().is_last());
            } else {
                assert!(matches!(terminal, Err(LlmError::Decode { .. })));
            }
            assert!(stream.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn a_long_healthy_stream_outlives_the_idle_timeout() {
        let base = spawn_server(|mut socket| async move {
            socket.write_all(SSE_HEAD).await.unwrap();
            for _ in 0..10 {
                socket.write_all(SSE_FRAME).await.unwrap();
                socket.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
            socket.write_all(b"data: [DONE]\n\n").await.unwrap();
            socket.flush().await.unwrap();
        })
        .await;
        let provider = OpenAiProvider::new(
            OpenAiConfig::build(Some(&base), Some("k"), Some("m"))
                .unwrap()
                .with_timeout(Duration::from_millis(200)),
        );
        let mut stream = provider
            .stream(&GenerationRequest::new("m").with_user("hi"))
            .await
            .unwrap();
        let mut text = String::new();
        while let Some(chunk) = stream.next().await {
            text.push_str(&chunk.expect("a healthy long stream must not error").text);
        }
        assert_eq!(
            text, "toktoktoktoktoktoktoktoktoktok",
            "10 frames over ~600ms survive a 200ms idle timeout: no total deadline"
        );
    }

    #[tokio::test]
    async fn a_stalled_stream_times_out_on_the_idle_gap() {
        let base = spawn_server(|mut socket| async move {
            socket.write_all(SSE_HEAD).await.unwrap();
            socket.write_all(SSE_FRAME).await.unwrap();
            socket.flush().await.unwrap();
            // 保持连接打开但不发送：只有空闲间隔会触发。
            tokio::time::sleep(Duration::from_millis(600)).await;
        })
        .await;
        let provider = OpenAiProvider::new(
            OpenAiConfig::build(Some(&base), Some("k"), Some("m"))
                .unwrap()
                .with_timeout(Duration::from_millis(150)),
        );
        let mut stream = provider
            .stream(&GenerationRequest::new("m").with_user("hi"))
            .await
            .unwrap();
        let first = stream
            .next()
            .await
            .unwrap()
            .expect("the first frame arrives");
        assert_eq!(first.text, "tok");
        let error = stream
            .next()
            .await
            .unwrap()
            .expect_err("the stall must surface as an error");
        assert_eq!(
            error.root().kind(),
            "timeout",
            "the idle gap, not a total deadline: {error}"
        );
    }
}
