use crate::{Result, shared::Model};
use std::time::Duration;
use xihe_ecs_agent::agent_llm::{
    AnthropicConfig, AnthropicProvider, ChatClient, LlmError, OpenAiConfig, OpenAiProvider,
    RetryPolicy,
};
impl Model {
    pub fn validate(&self) -> Result<bool> {
        if !(1024..=4_194_304).contains(&self.window()) || self.reserve() > self.window() - 256 {
            return Err(
                "上下文窗口应为 1024 到 4194304 个 token，至少为输入留出 256 个 token".into(),
            );
        }
        let url = reqwest::Url::parse(&self.base).map_err(|_| "请填写完整服务地址")?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if self.name.is_empty()
            || self.name.len() > 256
            || self.base.len() > 1024
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(url.scheme() == "https" || (local && url.scheme() == "http"))
            || url.path().ends_with("/messages")
            || url.path().ends_with("/chat/completions")
        {
            return Err("请填写模型 ID 和 HTTPS 服务地址，本机可用 HTTP。地址填写到 /v1，不含凭据和接口名。".into());
        }
        Ok(local)
    }
    pub(crate) fn gateway(&self) -> bool {
        self.name.starts_with("openclaw:")
            || self.name.starts_with("openclaw/")
            || self.base.contains(":18789")
    }
    pub(crate) async fn probe(&self, key: Option<String>) -> Result<serde_json::Value> {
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
            let probe = super::Advisor {
                agent: Default::default(),
                model: self.clone(),
                key,
                system: "Read the provided image.".into(),
                execution: None,
            };
            use base64::{Engine, engine::general_purpose::STANDARD};
            let encoded = STANDARD.encode(include_bytes!("../../icons/32x32.png"));
            probe
                .vision(&crate::shared::device::Content {
                    kind: crate::shared::device::Kind::Ask,
                    text: "Reply only OK.".into(),
                    image: format!("data:image/png;base64,{encoded}"),
                    ..Default::default()
                })
                .await
                .is_ok()
        };
        Ok(serde_json::json!([streaming, tools, vision]))
    }
    pub fn client(&self, key: Option<String>) -> Result<ChatClient> {
        let local = self.validate()?;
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
            let cfg = OpenAiConfig {
                base_url: self.base.clone(),
                model: self.name.clone(),
                api_key: key,
                timeout,
                headers: vec![],
            };
            ChatClient::from_provider(
                OpenAiProvider::fixed_endpoint(cfg, local).map_err(|_| "请检查 OpenAI 兼容配置")?,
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
