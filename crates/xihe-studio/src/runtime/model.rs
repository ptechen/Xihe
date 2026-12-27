use crate::{Result, shared::Model};
use std::time::Duration;
use xihe_ecs_agent::agent_llm::{
    AnthropicConfig, AnthropicProvider, ChatClient, EndpointError, ImageCompletion, LlmError,
    ModelEndpoint, RetryPolicy,
};
pub(crate) trait ModelConnection {
    fn validate(&self) -> Result<bool>;
    fn endpoint(&self) -> Result<ModelEndpoint>;
    async fn vision(
        &self,
        key: Option<String>,
        system: &str,
        text: &str,
        image: &str,
    ) -> Result<String>;
    fn gateway(&self) -> bool;
    async fn probe(&self, key: Option<String>) -> Result<serde_json::Value>;
    fn client(&self, key: Option<String>) -> Result<ChatClient>;
}

impl ModelConnection for Model {
    fn validate(&self) -> Result<bool> {
        Ok(self.endpoint()?.is_local())
    }
    fn endpoint(&self) -> Result<ModelEndpoint> {
        if !(1024..=4_194_304).contains(&self.window()) || self.reserve() > self.window() - 256 {
            return Err(
                "上下文窗口应为 1024 到 4194304 个 token，至少为输入留出 256 个 token".into(),
            );
        }
        const INVALID_SERVICE: &str =
            "请填写模型 ID 和 HTTPS 服务地址，本机可用 HTTP。地址填写到 /v1，不含凭据和接口名。";
        let endpoint = ModelEndpoint::parse(&self.base).map_err(|error| match error {
            EndpointError::InvalidUrl => "请填写完整服务地址",
            EndpointError::Disallowed => INVALID_SERVICE,
        })?;
        if self.name.is_empty()
            || self.name.len() > 256
            || self.base.len() > 1024
            || endpoint.base().ends_with("/messages")
        {
            return Err(INVALID_SERVICE.into());
        }
        Ok(endpoint)
    }
    async fn vision(
        &self,
        key: Option<String>,
        system: &str,
        text: &str,
        image: &str,
    ) -> Result<String> {
        self.endpoint()?
            .openai(&self.name, key, Duration::from_secs(90))
            .map_err(describe)?
            .image_completion(system, text, image, self.reserve())
            .await
            .map_err(describe)
    }
    fn gateway(&self) -> bool {
        self.name.starts_with("openclaw:")
            || self.name.starts_with("openclaw/")
            || self.base.contains(":18789")
    }
    async fn probe(&self, key: Option<String>) -> Result<serde_json::Value> {
        use futures::StreamExt;
        use xihe_ecs_agent::agent_llm::{GenerationRequest, ToolDescriptor};
        if self.needs_key && key.is_none() {
            return Err("请先补充模型凭据".into());
        }
        let client = self.client(key.clone())?;
        let text = GenerationRequest::new(&self.name)
            .with_user("Reply only OK")
            .with_max_tokens(32);
        let result = client.generate(&text).await.map_err(describe)?;
        super::check_finish(result.finish_reason, false)?;
        if result.content.trim().is_empty() {
            return Err("模型没有返回文本".into());
        }
        let mut streaming = false;
        if let Ok(mut stream) = client.stream(&text).await {
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(c) if !c.text.is_empty() => {
                        streaming = true;
                        break;
                    }
                    Err(_) => break,
                    _ => {}
                }
            }
        }
        let tools = if self.gateway() {
            false
        } else {
            let probe = GenerationRequest::new(&self.name)
                .with_user("Call the xihe_probe tool once.")
                .with_tool(ToolDescriptor::new(
                    "xihe_probe",
                    "Check client compatibility",
                ))
                .with_max_tokens(96);
            client
                .generate(&probe)
                .await
                .is_ok_and(|a| a.tool_calls.iter().any(|t| t.name == "xihe_probe"))
        };
        let vision = if self.anthropic || self.gateway() {
            false
        } else {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let encoded = STANDARD.encode(include_bytes!("../../assets/probe.png"));
            self.vision(
                key,
                "Read the provided image.",
                "Reply only OK.",
                &format!("data:image/png;base64,{encoded}"),
            )
            .await
            .is_ok()
        };
        Ok(serde_json::json!([streaming, tools, vision]))
    }
    fn client(&self, key: Option<String>) -> Result<ChatClient> {
        let endpoint = self.endpoint()?;
        let timeout = Duration::from_secs(90);
        let client = if self.anthropic {
            let mut cfg = AnthropicConfig::new(&self.name).with_base_url(&self.base);
            cfg.timeout = timeout;
            if let Some(secret) = key {
                cfg = if self.bearer {
                    cfg.with_auth_token(secret)
                } else {
                    cfg.with_api_key(secret)
                }
            }
            ChatClient::from_provider(
                AnthropicProvider::new(cfg).map_err(|_| "请检查 Anthropic 配置")?,
            )
        } else {
            ChatClient::from_provider(
                endpoint
                    .openai(&self.name, key, timeout)
                    .map_err(|_| "请检查 OpenAI 兼容配置")?,
            )
        };
        Ok(client.with_policy(RetryPolicy::none()))
    }
}
pub(super) fn describe(err: LlmError) -> String {
    match err.root() {
        LlmError::Auth { .. } => "服务拒绝访问，请检查密钥和认证方式",
        LlmError::RateLimited { .. } => "请求过多，请稍后重试",
        LlmError::Api { status: 404, .. } => "找不到服务路径或模型 ID",
        LlmError::Api { .. } => "模型拒绝请求，请检查工具支持和上下文长度",
        LlmError::Timeout { .. } => "模型响应超时",
        LlmError::Decode { .. } => "模型响应格式不兼容，请检查协议和流式设置",
        _ => "无法连接模型，请检查服务地址和网络",
    }
    .into()
}

#[test]
fn distinguish_incomplete_and_insecure_service_urls() {
    let mut model = Model {
        name: "test".into(),
        base: "example.invalid".into(),
        ..Default::default()
    };
    assert_eq!(model.validate().unwrap_err(), "请填写完整服务地址");
    model.base = "http://example.invalid/v1".into();
    assert!(model.validate().unwrap_err().contains("HTTPS"));
    model.base = "http://localhost/v1".into();
    assert_eq!(model.validate(), Ok(true));
}
