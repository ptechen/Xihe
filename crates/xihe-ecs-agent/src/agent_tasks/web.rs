use super::{Program, Workspace, invalid};
use crate::{
    Tool, ToolContext, ToolOutcome,
    agent_llm::{ToolCall, ToolDescriptor},
};
use reqwest::{Client, Url, redirect::Policy};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

fn endpoint(url: &str) -> io::Result<Url> {
    let u = Url::parse(url).map_err(|_| invalid("invalid URL"))?;
    if !(u.scheme() == "https" || u.scheme() == "http" && u.host_str() == Some("127.0.0.1"))
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
    {
        return Err(invalid("expected fixed HTTPS or loopback URL"));
    }
    Ok(u)
}

/// 仅访问宿主指定的受信站点，使用独立 Chromium 配置渲染 DOM。页面子资源仍需宿主网络隔离。
pub struct BrowserPage {
    program: Program,
    descriptor: ToolDescriptor,
    url: Url,
    workspace: Workspace,
}
impl BrowserPage {
    /// 模型选择站点别名，不接收 URL 或浏览器选项。
    pub fn new(
        chrome: impl AsRef<Path>,
        name: &str,
        url: &str,
        workspace: Workspace,
    ) -> io::Result<Self> {
        Ok(Self {
            program: Program::new(
                chrome,
                vec![
                    "--headless".into(),
                    "--disable-background-networking".into(),
                    "--no-first-run".into(),
                    "--no-default-browser-check".into(),
                    "--disable-extensions".into(),
                    "--disable-sync".into(),
                    "--use-mock-keychain".into(),
                    "--timeout=12000".into(),
                    "--dump-dom".into(),
                ],
                Duration::from_secs(30),
            )?,
            descriptor: ToolDescriptor::new(
                name,
                "Open the approved page in a new browser and return its DOM.",
            ),
            url: endpoint(url)?,
            workspace,
        })
    }
}
#[async_trait::async_trait]
impl Tool for BrowserPage {
    fn descriptor(&self) -> ToolDescriptor {
        self.descriptor.clone()
    }
    fn requires_approval(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, c: &ToolCall) -> ToolOutcome {
        if c.arguments != json!({}) {
            return ToolOutcome::refused("no arguments allowed");
        }
        self.workspace.invalidate(&self.descriptor.name);
        let Ok(dir) = tempfile::tempdir() else {
            return ToolOutcome::error("profile unavailable");
        };
        match self
            .program
            .output(&[
                format!("--user-data-dir={}", dir.path().display()),
                self.url.to_string(),
            ])
            .await
        {
            Ok((0, dom)) if !dom.trim().is_empty() && !dom.contains("chrome-error://") => {
                self.workspace.record(
                    &self.descriptor.name,
                    json!({"requested":self.url.as_str(),"dom":dom}),
                );
                ToolOutcome::text(dom)
            }
            _ => ToolOutcome::error("page unavailable"),
        }
    }
}

/// 带固定来源、可配置查询参数的 JSON 搜索服务。
pub struct WebSearch {
    url: Url,
    key: String,
    client: Client,
    workspace: Workspace,
}
impl WebSearch {
    /// 例如 crates.io 的搜索端点及 q 参数。
    pub fn new(url: &str, key: &str, workspace: Workspace) -> io::Result<Self> {
        let url = endpoint(url)?;
        if key.is_empty() || url.query_pairs().any(|(k, _)| k == key) {
            return Err(invalid("invalid query key"));
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent("xihe-local-evaluation/0.1")
            .build()
            .map_err(io::Error::other)?;
        Ok(Self {
            url,
            key: key.to_owned(),
            client,
            workspace,
        })
    }
    async fn search(&self, query: &str) -> Option<Value> {
        let mut url = self.url.clone();
        url.query_pairs_mut().append_pair(&self.key, query);
        let mut response = self.client.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if data.len() + chunk.len() > 262144 {
                return None;
            }
            data.extend(chunk);
        }
        serde_json::from_slice(&data).ok()
    }
}
#[async_trait::async_trait]
impl Tool for WebSearch {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor::new("web_search", "Search the approved public JSON index.")
            .with_required_string("query", "Public terms only")
    }
    fn requires_approval(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, c: &ToolCall) -> ToolOutcome {
        let Some(query) = c
            .string_argument("query")
            .filter(|s| !s.trim().is_empty() && s.len() <= 512)
        else {
            return ToolOutcome::refused("invalid query");
        };
        self.workspace.invalidate("web_search");
        let Some(v) = self.search(query).await else {
            return ToolOutcome::error("search failed");
        };
        self.workspace
            .record("web_search", json!({"query":query,"result":v}));
        ToolOutcome::ok(v.clone(), v.to_string())
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recipe {
    module: std::path::PathBuf,
    chrome: std::path::PathBuf,
    url: String,
    #[serde(default)]
    pages: Vec<String>,
    actions: Vec<Action>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    op: String,
    selector: String,
}
pub(super) struct InteractivePage {
    program: Program,
    descriptor: ToolDescriptor,
    request: Value,
    fill: bool,
    workspace: Workspace,
}
impl Recipe {
    #[cfg(feature = "openai")]
    pub(super) fn approval_target(&self) -> Value {
        json!({"url":self.url,"actions":self.actions})
    }

    pub(super) fn bind(
        &self,
        name: &str,
        node: &Path,
        workspace: Workspace,
    ) -> io::Result<InteractivePage> {
        let origin = endpoint(&self.url)?.origin();
        if !self.module.is_absolute()
            || !self.chrome.is_absolute()
            || !self.chrome.is_file()
            || self.actions.len() > 12
            || self.pages.len() > 32
            || self
                .pages
                .iter()
                .any(|url| !endpoint(url).is_ok_and(|u| u.origin() == origin))
            || self.actions.iter().any(|a| {
                a.selector.is_empty()
                    || a.selector.len() > 256
                    || !matches!(a.op.as_str(), "read" | "click" | "fill" | "follow" | "wait")
            })
            || !self.actions.iter().any(|a| a.op == "read")
        {
            return Err(invalid("invalid browser recipe"));
        }
        let fill = self.actions.iter().any(|a| a.op == "fill");
        let mut descriptor = ToolDescriptor::new(
            name,
            "Run the approved browser steps and return the selected text.",
        );
        if fill {
            descriptor =
                descriptor.with_required_string("value", "Public input for the approved form");
        }
        let program = Program::new(
            node,
            vec!["-e".into(), BROWSER_SCRIPT.into()],
            Duration::from_secs(30),
        )?;
        Ok(InteractivePage {
            program,
            descriptor,
            request: serde_json::to_value(self)?,
            fill,
            workspace,
        })
    }
}
#[async_trait::async_trait]
impl Tool for InteractivePage {
    fn descriptor(&self) -> ToolDescriptor {
        self.descriptor.clone()
    }
    fn requires_approval(&self) -> bool {
        true
    }
    async fn run(&self, _: &ToolContext, c: &ToolCall) -> ToolOutcome {
        let mut request = self.request.clone();
        if self.fill {
            let Some(value) = c
                .string_argument("value")
                .filter(|s| !s.is_empty() && s.len() <= 512)
            else {
                return ToolOutcome::refused("invalid input");
            };
            if c.arguments != json!({"value":value}) {
                return ToolOutcome::refused("invalid arguments");
            }
            request["value"] = json!(value);
        } else if c.arguments != json!({}) {
            return ToolOutcome::refused("no arguments allowed");
        }
        self.workspace.invalidate(&c.name);
        let bytes = serde_json::to_vec(&request).expect("JSON object");
        let Ok((0, text)) = self.program.output_with_input(&[], Some(&bytes)).await else {
            return ToolOutcome::error("browser action failed");
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return ToolOutcome::error("invalid browser result");
        };
        self.workspace.record(&c.name, value.clone());
        ToolOutcome::ok(value, text)
    }
}

/// Shared Node entry point for host-approved browser recipes.
/// Callers must validate the selected browser, page and steps before executing.
pub const BROWSER_SCRIPT: &str = include_str!("browser.cjs");
