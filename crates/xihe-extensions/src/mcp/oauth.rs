//! Browser authorization for a pre-registered public client. No client secret or
//! authorization code crosses the UI boundary.
use super::*;
use config::Secrets;
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, PkceCodeChallenge, RedirectUrl, RefreshToken,
    Scope, TokenResponse, TokenUrl,
    basic::{BasicClient, BasicTokenResponse, BasicTokenType},
};
use reqwest::{Client, Url};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};

/// Only the original issuer's token endpoint may receive the refresh token.
/// A shared mutex serializes renewal when several jobs start together.
pub(super) struct Grant {
    http: Client,
    token_url: TokenUrl,
    resource: Url,
    id: ClientId,
    refresh: Option<RefreshToken>,
    current: BasicTokenResponse,
    issued: std::time::Instant,
}

impl Grant {
    pub(super) async fn bearer(&mut self) -> Result<String> {
        if self
            .current
            .expires_in()
            .is_some_and(|ttl| self.issued.elapsed() >= ttl)
        {
            let token = self.refresh.take().ok_or("OAuth 已过期，请重新授权")?;
            let client = BasicClient::new(self.id.clone()).set_token_uri(self.token_url.clone());
            let updated = client
                .exchange_refresh_token(&token)
                .add_extra_param("resource", self.resource.as_str())
                .request_async(&self.http)
                .await
                .map_err(|_| "令牌续期失败，请重新授权")?;
            if *updated.token_type() != BasicTokenType::Bearer {
                return Err("仅支持 Bearer 类型的令牌".into());
            }
            self.refresh = updated.refresh_token().cloned().or(Some(token));
            self.current = updated;
            self.issued = std::time::Instant::now();
        }
        Ok(format!("Bearer {}", self.current.access_token().secret()))
    }
}

struct Authorization {
    http: Client,
    resource: Url,
    issuer: String,
    authorize: AuthUrl,
    token: TokenUrl,
}

impl Authorization {
    async fn metadata(http: &Client, urls: Vec<Url>) -> Result<Value> {
        for url in urls {
            let Ok(mut response) = http.get(url).send().await else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            let mut body = vec![];
            while let Some(chunk) = response.chunk().await.map_err(|_| "无法读取授权信息")?
            {
                if body.len() + chunk.len() > 128000 {
                    return Err("授权信息过大".into());
                }
                body.extend_from_slice(&chunk);
            }
            if let Ok(v) = serde_json::from_slice(&body) {
                return Ok(v);
            }
        }
        Err("未找到 OAuth 服务元数据，请核对服务地址".into())
    }

    async fn discover(server: &McpServer) -> Result<Self> {
        server.check()?;
        if server.client_id.trim().is_empty() || server.url.is_empty() {
            return Err("需要远程服务和已注册的 clientId".into());
        }
        let resource = Url::parse(&server.url).map_err(|_| "服务地址无效")?;
        let http = Client::builder()
            .timeout(LIMIT)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| "无法创建授权客户端")?;
        let at = |url: &Url, path: &str| {
            let mut addr = url.clone();
            addr.set_path(path);
            addr
        };
        let path = resource.path().trim_end_matches('/');
        let meta = Self::metadata(
            &http,
            vec![
                at(
                    &resource,
                    &format!("/.well-known/oauth-protected-resource{path}"),
                ),
                at(&resource, "/.well-known/oauth-protected-resource"),
            ],
        )
        .await?;
        if meta["resource"]
            .as_str()
            .and_then(|s| Url::parse(s).ok())
            .as_ref()
            != Some(&resource)
        {
            return Err("授权信息与 MCP 资源地址不符".into());
        }
        let checked = |v: &Value| -> Result<Url> {
            let url = v
                .as_str()
                .and_then(|s| Url::parse(s).ok())
                .ok_or("OAuth 端点缺失")?;
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            if !(url.scheme() == "https"
                || local && resource.scheme() == "http" && url.scheme() == "http")
                || url.fragment().is_some()
                || url.query().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || (resource.scheme() == "https" && local)
            {
                return Err("OAuth 地址不受支持".into());
            }
            Ok(url)
        };
        let issuer = checked(&meta["authorization_servers"][0])?;
        let path = issuer.path().trim_end_matches('/');
        let provider = Self::metadata(
            &http,
            vec![
                at(
                    &issuer,
                    &format!("/.well-known/oauth-authorization-server{path}"),
                ),
                at(&issuer, &format!("/.well-known/openid-configuration{path}")),
                at(&issuer, &format!("{path}/.well-known/openid-configuration")),
            ],
        )
        .await?;
        if provider["issuer"] != meta["authorization_servers"][0]
            || !provider["code_challenge_methods_supported"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "S256"))
        {
            return Err("OAuth 颁发者不匹配或缺少 PKCE S256".into());
        }
        let authorize = AuthUrl::from_url(checked(&provider["authorization_endpoint"])?);
        let token = TokenUrl::from_url(checked(&provider["token_endpoint"])?);
        Ok(Self {
            http,
            resource,
            authorize,
            token,
            issuer: provider["issuer"].as_str().unwrap().into(),
        })
    }

    async fn callback(
        listener: &TcpListener,
        state: &CsrfToken,
        issuer: &str,
    ) -> Result<AuthorizationCode> {
        let expected = listener.local_addr().map_err(|_| "回调不可用")?.to_string();
        loop {
            let (mut stream, _) = listener.accept().await.map_err(|_| "授权回调中断")?;
            let mut line = String::new();
            let mut reader = BufReader::new((&mut stream).take(8192));
            if !matches!(
                timeout(Duration::from_secs(3), reader.read_line(&mut line)).await,
                Ok(Ok(_))
            ) || !line.ends_with('\n')
            {
                continue;
            }
            let Some(path) = line
                .strip_prefix("GET ")
                .and_then(|l| l.split_whitespace().next())
                .filter(|p| p.starts_with("/callback?"))
            else {
                continue;
            };
            let Ok(url) = Url::parse(&format!("http://{expected}{path}")) else {
                continue;
            };
            let field = |key: &str| {
                let mut vs = url.query_pairs().filter(|(k, _)| k == key);
                let (_, v) = vs.next()?;
                vs.next().is_none().then(|| v.into_owned())
            };
            if field("state").map(CsrfToken::new).as_ref() != Some(state)
                || field("iss").is_some_and(|s| s != issuer)
            {
                continue;
            }
            let code = field("code").filter(|v| !v.is_empty() && field("error").is_none());
            let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nReturn to Xihe to view the authorization result.").await;
            return code
                .map(AuthorizationCode::new)
                .ok_or_else(|| "未获授权".into());
        }
    }

    async fn exchange<F: FnOnce(Url) -> Result<()>>(
        self,
        s: &McpServer,
        open: F,
    ) -> Result<Secrets> {
        let listener = TcpListener::bind(("127.0.0.1", s.port))
            .await
            .map_err(|_| "无法监听本机回调端口")?;
        let redirect = format!(
            "http://{}/callback",
            listener.local_addr().map_err(|_| "回调端口不可用")?
        );
        let client = BasicClient::new(ClientId::new(s.client_id.clone()))
            .set_auth_uri(self.authorize)
            .set_token_uri(self.token.clone())
            .set_redirect_uri(RedirectUrl::new(redirect).map_err(|_| "回调地址无效")?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state) = client
            .authorize_url(CsrfToken::new_random)
            .add_scopes(
                s.scope
                    .split_whitespace()
                    .map(|scope| Scope::new(scope.to_string())),
            )
            .add_extra_param("resource", self.resource.as_str())
            .set_pkce_challenge(challenge)
            .url();
        open(url)?;
        let code = Self::callback(&listener, &state, &self.issuer).await?;
        let token = client
            .exchange_code(code)
            .set_pkce_verifier(verifier)
            .add_extra_param("resource", self.resource.as_str())
            .request_async(&self.http)
            .await
            .map_err(|_| "OAuth 换取凭据失败，请核对 clientId、回调端口及权限")?;
        if *token.token_type() != BasicTokenType::Bearer {
            return Err("仅支持 Bearer 类型的令牌".into());
        }
        let grant = Grant {
            http: self.http,
            token_url: self.token,
            resource: self.resource,
            id: ClientId::new(s.client_id.clone()),
            refresh: token.refresh_token().cloned(),
            current: token,
            issued: std::time::Instant::now(),
        };
        Ok(Secrets {
            grant: Some(Arc::new(tokio::sync::Mutex::new(grant))),
            ..Default::default()
        })
    }
}

impl Market {
    /// Authorize a server through the user-initiated browser flow.
    pub async fn authorize_mcp(&self, mut s: McpServer) -> Result<McpServer> {
        let credentials = timeout(Duration::from_secs(180), async {
            Authorization::discover(&s)
                .await?
                .exchange(&s, |url| {
                    let mut cmd = if cfg!(target_os = "macos") {
                        Command::new("/usr/bin/open")
                    } else if cfg!(target_os = "windows") {
                        let mut c = Command::new("rundll32.exe");
                        c.arg("url.dll,FileProtocolHandler");
                        c
                    } else {
                        Command::new("xdg-open")
                    };
                    cmd.arg(url.as_str())
                        .spawn()
                        .map_err(|_| "无法打开系统浏览器")?;
                    Ok(())
                })
                .await
        })
        .await
        .map_err(|_| "浏览器授权已超时")??;
        self.mcp.put(&mut s, credentials)?;
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn browser_flow_binds_state_redirect_pkce_and_resource_without_live_credentials() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let service = McpServer {
            name: "test".into(),
            client_id: "public".into(),
            scope: "read".into(),
            url: format!("{origin}/mcp"),
            ..Default::default()
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let auth = tokio::spawn(async move {
            for path in [
                "/.well-known/oauth-protected-resource/mcp",
                "/.well-known/oauth-authorization-server",
                "/token",
                "/token",
            ] {
                let (conn, _) = server.accept().await.unwrap();
                let mut reader = BufReader::new(conn);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut head).await.unwrap() > 0);
                }
                assert!(head.lines().next().unwrap().contains(path));
                let body=if path=="/token"{
                    let len=head.lines().find_map(|l|l.to_lowercase().strip_prefix("content-length: ").and_then(|s|s.parse::<usize>().ok())).unwrap();
                    let mut data=vec![0;len];
                    reader.read_exact(&mut data).await.unwrap();
                    let form: BTreeMap<_,_>=reqwest::Url::parse(&format!("http://localhost/?{}",String::from_utf8(data).unwrap())).unwrap().query_pairs().into_owned().collect();
                    assert_eq!(form["resource"],format!("{origin}/mcp"));
                    assert_eq!(form["client_id"],"public");
                    if form["grant_type"]=="refresh_token" {
                        assert_eq!(form["refresh_token"],"renew");
                        json!({"token_type":"Bearer","access_token":"refreshed","expires_in":3600})
                    }else{
                        assert_eq!(form["code"],"correct");
                        assert!(!form["code_verifier"].is_empty());
                        json!({"token_type":"Bearer","access_token":"fixture-only","refresh_token":"renew","expires_in":0})
                    }
                } else if path.ends_with("/mcp") {
                    json!({"resource":format!("{origin}/mcp"),"authorization_servers":[origin]})
                } else {
                    json!({"issuer":origin,"code_challenge_methods_supported":["S256"],
                        "authorization_endpoint":format!("{origin}/authorize"),"token_endpoint":format!("{origin}/token")})
                }.to_string();
                reader.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        let authorization = Authorization::discover(&service).await.unwrap();
        let flow = authorization.exchange(&service, |url| {
            tx.send(url).unwrap();
            Ok(())
        });
        let browser = async {
            let url = rx.await.unwrap();
            let args: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(args["code_challenge_method"], "S256");
            assert_eq!(args["resource"], service.url);
            assert_eq!(args["scope"], "read");
            let callback = Url::parse(&args["redirect_uri"]).unwrap();
            assert_eq!(callback.path(), "/callback");
            for (state, code) in [("wrong", "bad"), (args["state"].as_str(), "correct")] {
                let mut sock = TcpStream::connect(("127.0.0.1", callback.port().unwrap()))
                    .await
                    .unwrap();
                sock.write_all(format!("GET /callback?code={code}&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes()).await.unwrap();
            }
        };
        let (result, ()) = timeout(Duration::from_secs(4), async {
            tokio::join!(flow, browser)
        })
        .await
        .unwrap();
        let grant = result.unwrap().grant.unwrap();
        for _ in 0..2 {
            assert_eq!(
                grant.lock().await.bearer().await.unwrap(),
                "Bearer refreshed"
            );
        }
        auth.await.unwrap();
    }
}
