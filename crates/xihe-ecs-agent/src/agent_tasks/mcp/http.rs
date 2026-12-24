use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Client, Method, Response, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use transport::{Events, Frame};

/// 固定的 Streamable HTTP 服务。禁止跳转、隐式重试和 URL 中的凭据。
#[derive(Clone)]
pub struct McpHttp {
    url: Url,
    headers: HeaderMap,
    limit: Duration,
}

impl McpHttp {
    /// 仅允许 HTTPS 或回环 HTTP。
    pub fn new(endpoint: &str, limit: Duration) -> io::Result<Self> {
        let url = Url::parse(endpoint).map_err(|_| invalid("invalid MCP URL"))?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if url.host().is_none()
            || url.fragment().is_some()
            || url.query().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !(url.scheme() == "https" || local && url.scheme() == "http")
            || limit.is_zero()
            || limit > Duration::from_secs(300)
        {
            return Err(invalid(
                "expected HTTPS or loopback MCP endpoint without credentials",
            ));
        }
        Ok(Self {
            url,
            headers: HeaderMap::new(),
            limit,
        })
    }

    /// 设置认证或服务专属请求头。禁止覆写协议、路由和消息边界。
    pub fn with_header(mut self, name: &str, value: &str) -> io::Result<Self> {
        let key = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid("invalid header"))?;
        if !matches!(key.as_str(), "authorization" | "api-key") && !key.as_str().starts_with("x-")
            || key.as_str().starts_with("x-forwarded")
            || self.headers.contains_key(&key)
            || self.headers.len() >= 32
            || value.len() > 8192
        {
            return Err(invalid("invalid MCP credential header"));
        }
        let mut v = HeaderValue::from_str(value).map_err(|_| invalid("invalid MCP credential"))?;
        v.set_sensitive(true);
        self.headers.insert(key, v);
        Ok(self)
    }
    pub(super) fn limit(&self) -> Duration {
        self.limit
    }
}

#[derive(Clone, Default)]
struct Parameters(BTreeMap<String, (Vec<String>, String)>);

impl Parameters {
    fn scan(&mut self, schema: &Value, path: &mut Vec<String>, reachable: bool) -> Option<()> {
        match schema {
            Value::Object(fields) => {
                for (key, v) in fields {
                    match key.as_str() {
                        "properties" if reachable && v.is_object() => {
                            for (name, property) in v.as_object()? {
                                path.push(name.clone());
                                self.scan(property, path, true)?;
                                path.pop();
                            }
                        }
                        "x-mcp-header" => {
                            let name = v.as_str()?.to_ascii_lowercase();
                            let kind = schema["type"].as_str()?;
                            if !reachable
                                || path.is_empty()
                                || name.is_empty()
                                || name.len() > 128
                                || HeaderName::from_bytes(name.as_bytes()).is_err()
                                || !matches!(kind, "string" | "boolean" | "integer")
                                || self
                                    .0
                                    .insert(name, (path.clone(), kind.to_string()))
                                    .is_some()
                            {
                                return None;
                            }
                        }
                        _ => self.scan(v, path, false)?,
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.scan(item, path, false)?;
                }
            }
            _ => {}
        }
        Some(())
    }

    fn encode(name: &str) -> String {
        if name.trim() != name
            || name.starts_with("=?base64?")
            || !name.bytes().all(|b| (32..=126).contains(&b))
        {
            format!("=?base64?{}?=", STANDARD.encode(name))
        } else {
            name.to_string()
        }
    }

    fn headers(&self, args: &Value) -> io::Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        for (key, (path, kind)) in &self.0 {
            let Some(value) = path.iter().try_fold(args, |v, k| v.get(k)) else {
                continue;
            };
            let text = match kind.as_str() {
                "string" if value.is_string() => Self::encode(value.as_str().unwrap()),
                "boolean" if value.is_boolean() => value.to_string(),
                "integer"
                    if value
                        .as_i64()
                        .is_some_and(|i| i.unsigned_abs() <= 9_007_199_254_740_991) =>
                {
                    value.to_string()
                }
                _ => return Err(invalid("invalid MCP header parameter")),
            };
            let name = HeaderName::from_bytes(format!("Mcp-Param-{key}").as_bytes())
                .map_err(|_| invalid("invalid MCP parameter header"))?;
            let mut value =
                HeaderValue::from_str(&text).map_err(|_| invalid("invalid MCP header value"))?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        Ok(headers)
    }
}

#[derive(Clone)]
struct Endpoint {
    client: Client,
    url: Url,
    session: Option<HeaderValue>,
    version: String,
    parameters: BTreeMap<String, Parameters>,
}

impl Endpoint {
    fn request(&self, method: Method) -> reqwest::RequestBuilder {
        let mut r = self.client.request(method, self.url.clone());
        if let Some(id) = &self.session {
            r = r.header("Mcp-Session-Id", id.clone());
        }
        if !self.version.is_empty() {
            r = r.header("MCP-Protocol-Version", &self.version);
        }
        r
    }

    async fn post(&self, msg: &Value) -> io::Result<Response> {
        let bytes = serde_json::to_vec(msg)?;
        if bytes.len() >= MAX {
            return Err(invalid("MCP request too large"));
        }
        let mut r = self
            .request(Method::POST)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if self.version == MODERN {
            r = r.header("Mcp-Method", msg["method"].as_str().unwrap_or_default());
            let p = &msg["params"];
            if let Some(name) = p["name"].as_str().or_else(|| p["uri"].as_str()) {
                r = r.header("Mcp-Name", Parameters::encode(name));
                if msg["method"] == "tools/call"
                    && let Some(fields) = self.parameters.get(name)
                {
                    r = r.headers(fields.headers(&p["arguments"])?);
                }
            }
        }
        let response = r
            .body(bytes)
            .send()
            .await
            .map_err(|_| invalid("MCP HTTP connection failed"))?;
        if !response.status().is_success() {
            return Err(invalid(&format!("MCP HTTP {}", response.status().as_u16())));
        }
        Ok(response)
    }

    // SSE records may cross arbitrary HTTP chunks. Bound each record, including comments.
    async fn stream(&self, mut response: Response, events: &Events) -> io::Result<Value> {
        let mut line = Vec::new();
        let mut data = Vec::new();
        let mut cr = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| invalid("MCP stream interrupted"))?
        {
            for b in chunk {
                let skip = cr && b == b'\n';
                cr = b == b'\r';
                if skip {
                    continue;
                }
                if line.len() + data.len() >= MAX {
                    return Err(invalid("MCP event too large"));
                }
                if !matches!(b, b'\n' | b'\r') {
                    line.push(b);
                    continue;
                }
                if let Some(raw) = line.strip_prefix(b"data:") {
                    data.extend_from_slice(raw.strip_prefix(b" ").unwrap_or(raw));
                    data.push(b'\n');
                } else if line.is_empty() && !data.is_empty() {
                    if !data.iter().all(u8::is_ascii_whitespace) {
                        match events.receive(serde_json::from_slice(&data)?)? {
                            Frame::Reply(v) => return Ok(v),
                            Frame::Respond(v) => {
                                self.post(&v).await?;
                            }
                            Frame::Notification => {}
                        }
                    }
                    data.clear();
                }
                line.clear();
            }
        }
        Err(invalid("MCP stream ended before response"))
    }
}

pub(super) struct HttpSession {
    endpoint: Endpoint,
    listener: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for HttpSession {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
        if self.endpoint.session.is_some()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let request = self
                .endpoint
                .request(Method::DELETE)
                .timeout(Duration::from_secs(2));
            rt.spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}

impl HttpSession {
    pub fn accept_tool(&mut self, d: &ToolDescriptor) -> bool {
        let mut params = Parameters::default();
        if params.scan(&d.parameters, &mut Vec::new(), true).is_none() {
            return false;
        }
        self.endpoint.parameters.insert(d.name.clone(), params);
        true
    }

    pub fn new(config: &McpHttp) -> io::Result<Self> {
        let client = Client::builder()
            .default_headers(config.headers.clone())
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(config.limit)
            .build()
            .map_err(|_| invalid("MCP HTTP setup failed"))?;
        Ok(Self {
            endpoint: Endpoint {
                client,
                url: config.url.clone(),
                session: None,
                version: String::new(),
                parameters: BTreeMap::new(),
            },
            listener: None,
        })
    }

    pub async fn exchange(
        &mut self,
        message: &Value,
        version: &str,
        events: &Arc<Events>,
    ) -> io::Result<Value> {
        let ep = &mut self.endpoint;
        ep.version = version.to_string();
        let mut response = ep.post(message).await?;
        if message["method"] == "initialize"
            && let Some(id) = response.headers().get("Mcp-Session-Id")
        {
            if id.is_empty() || id.len() > 1024 || !id.as_bytes().iter().all(u8::is_ascii_graphic) {
                return Err(invalid("bad MCP session ID"));
            }
            ep.session = Some(id.clone());
        }
        if message.get("id").is_none() {
            if ep.session.is_some() && message["method"] == "notifications/initialized" {
                let ep = ep.clone();
                let events = events.clone();
                self.listener = Some(tokio::spawn(async move {
                    if let Ok(r) = ep
                        .request(Method::GET)
                        .header("Accept", "text/event-stream")
                        .send()
                        .await
                        && r.status().is_success()
                    {
                        let _ = ep.stream(r, &events).await;
                    }
                }));
            }
            return Ok(Value::Null);
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|x| x.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if mime.eq_ignore_ascii_case("text/event-stream") {
            return ep.stream(response, events).await;
        }
        if !mime.eq_ignore_ascii_case("application/json") {
            return Err(invalid("unsupported MCP HTTP response"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| invalid("MCP HTTP read failed"))?
        {
            if bytes.len() + chunk.len() >= MAX {
                return Err(invalid("MCP frame too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
}
