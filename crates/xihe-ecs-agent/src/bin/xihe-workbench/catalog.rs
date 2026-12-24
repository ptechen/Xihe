//! Model and agent definitions. Credentials are held only in this process.
use super::{Error, Result, id};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use xihe_ecs_agent::agent_llm::{
    AnthropicConfig, AnthropicProvider, ChatClient, OpenAiConfig, OpenAiProvider, RetryPolicy,
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Protocol {
    #[default]
    OpenAi,
    Anthropic,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelEdit {
    pub id: String,
    pub name: String,
    pub base: String,
    pub stream: bool,
    pub secret: Option<String>,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub bearer: bool,
    #[serde(default)]
    pub cache: bool,
    pub max_tokens: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Model {
    pub id: String,
    pub name: String,
    pub base: String,
    pub stream: bool,
    pub needs_key: bool,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub bearer: bool,
    #[serde(default)]
    pub cache: bool,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(skip)]
    pub key: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Agent {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub model: String,
    pub color: u8,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Snippet {
    pub id: String,
    pub name: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Catalog {
    #[serde(default)]
    pub snippets: Vec<Snippet>,
    #[serde(default)]
    pub dark: Option<bool>,
    pub models: Vec<Model>,
    pub agents: Vec<Agent>,
}

pub(super) fn valid(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit && !text.contains('\0')
}

fn endpoint(base: &str) -> Result<(String, bool)> {
    let url = Url::parse(base.trim()).map_err(|_| Error("请填写含协议和路径的服务地址"))?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !valid(base, 512)
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https" || local && url.scheme() == "http")
        || url
            .path()
            .trim_end_matches('/')
            .ends_with("/chat/completions")
    {
        return Err(Error(
            "请使用 HTTPS 或回环地址，填写到 /v1，不含密钥和补全路径",
        ));
    }
    Ok((url.as_str().trim_end_matches('/').into(), local))
}

impl Model {
    pub fn provider(&self) -> Result<ChatClient> {
        if self.needs_key && self.key.is_none() {
            return Err(Error("请在模型管理中重新填写密钥"));
        }
        let (base_url, local) = endpoint(&self.base)?;
        let timeout = Duration::from_secs(90);
        let client = match self.protocol {
            Protocol::OpenAi => ChatClient::from_provider(
                OpenAiProvider::fixed_endpoint(
                    OpenAiConfig {
                        base_url,
                        model: self.name.clone(),
                        api_key: self.key.clone(),
                        timeout,
                        headers: Vec::new(),
                    },
                    local,
                )
                .map_err(|_| Error("无法创建模型连接"))?,
            ),
            Protocol::Anthropic => {
                let mut config =
                    native_config(&self.name, &base_url, self.key.as_deref(), self.bearer)?
                        .with_prompt_cache(self.cache);
                config.timeout = timeout;
                if let Some(max) = self.max_tokens {
                    config.max_tokens = max;
                }
                ChatClient::from_provider(
                    AnthropicProvider::new(config)
                        .map_err(|_| Error("请检查 Anthropic 服务地址和凭据"))?,
                )
            }
        };
        Ok(client.with_policy(RetryPolicy::none()))
    }
}

impl Default for Catalog {
    fn default() -> Self {
        let agents = [
            (
                "羲和助手",
                "你是羲和，一个擅长梳理问题、提供清晰可执行建议的中文助手。",
            ),
            (
                "代码伙伴",
                "你是一位严谨的编程搭档。解释取舍，给出可验证的实现与测试。",
            ),
            (
                "研究助手",
                "你负责研究与分析。区分事实、假设和待核实之处，不捏造引用。",
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, prompt))| Agent {
            id: id(),
            name: name.into(),
            prompt: prompt.into(),
            model: String::new(),
            color: i as u8,
        })
        .collect();
        Self {
            models: Vec::new(),
            agents,
            snippets: vec![],
            dark: None,
        }
    }
}

impl Catalog {
    pub fn save_snippet(&mut self, mut snippet: Snippet) -> Result<()> {
        snippet.name = snippet.name.trim().into();
        if !valid(&snippet.name, 80)
            || !valid(&snippet.text, 8192)
            || self
                .snippets
                .iter()
                .any(|s| s.name == snippet.name && s.id != snippet.id)
        {
            return Err(Error("请填写不重复的指令名称，正文上限 8 KB"));
        }
        if snippet.id.is_empty() {
            if self.snippets.len() >= 32 {
                return Err(Error("最多创建 32 条指令"));
            }
            snippet.id = id();
            self.snippets.push(snippet);
        } else {
            let slot = self
                .snippets
                .iter_mut()
                .find(|s| s.id == snippet.id)
                .ok_or(Error("指令不存在"))?;
            *slot = snippet;
        }
        Ok(())
    }

    pub fn agent(&self, key: &str) -> Result<&Agent> {
        self.agents
            .iter()
            .find(|a| a.id == key)
            .ok_or(Error("找不到这个智能体"))
    }

    pub fn model(&self, key: &str) -> Result<&Model> {
        self.models
            .iter()
            .find(|m| m.id == key)
            .ok_or(Error("请先连接模型"))
    }

    pub fn save_model(&mut self, edit: ModelEdit) -> Result<String> {
        let ModelEdit {
            id: key,
            name,
            base,
            stream,
            secret,
            protocol,
            bearer,
            cache,
            max_tokens,
        } = edit;
        let name = name.trim().to_owned();
        let (mut base, local) = endpoint(&base)?;
        match protocol {
            Protocol::Anthropic => {
                if let Some(root) = base.strip_suffix("/v1/messages") {
                    base = format!("{root}/v1");
                }
                if !base.ends_with("/v1") {
                    base.push_str("/v1");
                }
                if max_tokens == Some(0) {
                    return Err(Error("输出上限必须大于零"));
                }
            }
            Protocol::OpenAi if bearer || cache || max_tokens.is_some() => {
                return Err(Error("不支持的 OpenAI 参数"));
            }
            Protocol::OpenAi => {}
        }
        if !valid(&name, 160) || name.chars().any(char::is_control) {
            return Err(Error("请输入有效的模型 ID"));
        }
        if self
            .models
            .iter()
            .any(|m| m.name == name && m.base == base && m.protocol == protocol && m.id != key)
        {
            return Err(Error("已添加此服务的同名模型"));
        }
        let old = if key.is_empty() {
            None
        } else {
            Some(self.model(&key)?)
        };
        if let Some(previous) = old
            && (previous.base != base
                || previous.name != name
                || previous.protocol != protocol
                || previous.bearer != bearer)
        {
            return Err(Error(
                "更换协议、认证、地址或模型 ID 请添加新模型，避免串用会话和密钥",
            ));
        }
        let (api_key, needs_key) = match secret {
            Some(s) if s.is_empty() => (
                None,
                old.is_some() && protocol == Protocol::Anthropic && !local,
            ),
            Some(s) if s.len() <= 4096 && s.bytes().all(|b| b.is_ascii_graphic()) => {
                (Some(s), true)
            }
            Some(_) => return Err(Error("无效密钥")),
            None => (
                old.and_then(|m| m.key.clone()),
                old.is_some_and(|m| m.needs_key),
            ),
        };
        if protocol == Protocol::Anthropic && !local && !needs_key {
            return Err(Error("远程 Anthropic 服务需要密钥或令牌"));
        }
        let creating = old.is_none();
        let key = if creating { id() } else { key };
        let entry = Model {
            id: key.clone(),
            name,
            base,
            stream,
            needs_key,
            protocol,
            bearer,
            cache,
            max_tokens,
            key: api_key,
        };
        if creating {
            if self.models.len() >= 64 {
                return Err(Error("最多连接 64 个模型"));
            }
            if self.models.is_empty() {
                for a in &mut self.agents {
                    a.model.clone_from(&key)
                }
            }
            self.models.push(entry);
        } else if let Some(m) = self.models.iter_mut().find(|m| m.id == key) {
            *m = entry;
        }
        Ok(key)
    }

    pub fn save_agent(&mut self, mut a: Agent) -> Result<String> {
        a.name = a.name.trim().to_string();
        if !valid(&a.name, 80)
            || !valid(&a.prompt, 8192)
            || a.color > 5
            || self
                .agents
                .iter()
                .any(|other| other.id != a.id && other.name == a.name)
        {
            return Err(Error("请填写不重复的名称和角色指令"));
        }
        if !a.model.is_empty() || !self.models.is_empty() {
            self.model(&a.model)?;
        }
        if a.id.is_empty() {
            if self.agents.len() >= 64 {
                return Err(Error("最多创建 64 个智能体"));
            }
            a.id = id();
            let key = a.id.clone();
            self.agents.push(a);
            Ok(key)
        } else {
            let key = a.id.clone();
            *self
                .agents
                .iter_mut()
                .find(|other| other.id == key)
                .ok_or(Error("智能体不存在"))? = a;
            Ok(key)
        }
    }

    pub fn remove(&mut self, key: &str, model: bool) -> Result<()> {
        if model {
            self.model(key)?;
            if self.agents.iter().any(|a| a.model == key) && self.models.len() > 1 {
                return Err(Error("请先为使用该模型的智能体更换默认模型"));
            }
            self.models.retain(|m| m.id != key);
            for a in &mut self.agents {
                if a.model == key {
                    a.model.clear()
                }
            }
        } else {
            self.agent(key)?;
            if self.agents.len() == 1 {
                return Err(Error("请至少保留一个智能体"));
            }
            self.agents.retain(|a| a.id != key);
        }
        Ok(())
    }
}

fn native_config(
    name: &str,
    base: &str,
    secret: Option<&str>,
    bearer: bool,
) -> Result<AnthropicConfig> {
    let (url, local) = endpoint(base)?;
    let config = AnthropicConfig::new(name).with_base_url(url);
    match secret.filter(|s| !s.is_empty()) {
        Some(key) if key.len() > 4096 => Err(Error("凭据过长")),
        Some(key) if bearer => Ok(config.with_auth_token(key)),
        Some(key) => Ok(config.with_api_key(key)),
        None if local => Ok(config),
        None => Err(Error("获取远程模型前请先填写密钥或令牌")),
    }
}

/// User-initiated discovery uses only credentials entered for this address.
pub(super) async fn discover_native(
    base: String,
    secret: Option<String>,
    bearer: bool,
) -> Result<Vec<String>> {
    let mut config = native_config("models", &base, secret.as_deref(), bearer)?;
    config.timeout = Duration::from_secs(10);
    let provider = AnthropicProvider::new(config).map_err(|_| Error("请检查地址和凭据"))?;
    let names: Vec<_> = provider
        .list_models()
        .await?
        .into_iter()
        .filter(|s| valid(s, 160) && !s.chars().any(char::is_control))
        .take(64)
        .collect();
    if names.is_empty() {
        return Err(Error("未获取到可用模型，请手动填写模型 ID"));
    }
    Ok(names)
}

/// Only probe a user-selected loopback port, without credentials or redirects.
pub(super) async fn discover(port: u16) -> Result<Vec<String>> {
    let failed = Error("未获取到模型列表，请检查端口或手动填写模型 ID");
    let mut response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| failed)?
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .send()
        .await
        .map_err(|_| failed)?
        .error_for_status()
        .map_err(|_| failed)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failed)? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err(failed);
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| failed)?;
    let names: Vec<_> = body["data"]
        .as_array()
        .ok_or(failed)?
        .iter()
        .filter_map(|m| m["id"].as_str())
        .filter(|s| valid(s, 160))
        .take(64)
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        Err(failed)
    } else {
        Ok(names)
    }
}
