//! 仅监听回环地址的任务宿主。认证令牌只在启动时输出一次。
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use xihe_ecs_agent::agent_host::{Result, desk::*};
mod channels;

type HttpResult = std::result::Result<Json<Value>, StatusCode>;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const DENIED: StatusCode = StatusCode::FORBIDDEN;

fn matches_secret(expected: &str, actual: &str) -> bool {
    !expected.is_empty() && bool::from(expected.as_bytes().ct_eq(actual.as_bytes()))
}

struct Owners(Vec<(String, Desk)>);
impl Owners {
    fn owner(&self, headers: &HeaderMap) -> std::result::Result<&Desk, StatusCode> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .ok_or(DENIED)?;
        self.0
            .iter()
            .find(|(key, _)| matches_secret(key, token))
            .map(|(_, owner)| owner)
            .ok_or(DENIED)
    }
}

async fn list(State(owners): State<Arc<Owners>>, headers: HeaderMap) -> HttpResult {
    owners
        .owner(&headers)?
        .snapshot()
        .map(Json)
        .map_err(|_| BAD)
}
async fn handle(
    State(owners): State<Arc<Owners>>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> HttpResult {
    let desk = owners.owner(&headers)?;
    desk.handle(Channel::Web, serde_json::from_value(data).map_err(|_| BAD)?)
        .map(Json)
        .map_err(|_| BAD)
}

async fn protect(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'"
            .parse()
            .unwrap(),
    );
    response
}

struct Options {
    db: PathBuf,
    binary: PathBuf,
    mode: Mode,
    port: u16,
    recover: bool,
    profiles: Option<Value>,
    accounts: BTreeMap<String, Value>,
}
impl Options {
    fn parse(args: Vec<String>) -> Result<Self> {
        let mut args = args.into_iter();
        let mut db = None;
        let mut binary =
            env::current_exe()?.with_file_name(format!("xihe-task{}", env::consts::EXE_SUFFIX));
        let mut mode = None;
        let mut port = 0;
        let mut recover = false;
        let mut profiles = None;
        let mut accounts = BTreeMap::new();
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or("missing argument");
            match arg.as_str() {
                "--db" => db = Some(PathBuf::from(value()?)),
                "--binary" => binary = PathBuf::from(value()?),
                "--port" => port = value()?.parse()?,
                "--profiles" => profiles = Some(serde_json::from_slice(&fs::read(value()?)?)?),
                "--accounts" => accounts = serde_json::from_slice(&fs::read(value()?)?)?,
                "--demo" if mode.is_none() => mode = Some(Mode::Demo),
                "--local" if mode.is_none() => {
                    mode = Some(Mode::Local(value()?.parse()?, value()?))
                }
                "--recover" => recover = true,
                _ => return Err("unexpected option, use --help".into()),
            }
        }
        Ok(Self {
            db: db.ok_or("missing --db")?,
            binary,
            mode: mode.ok_or("expected --demo or --local PORT MODEL")?,
            port,
            recover,
            profiles,
            accounts,
        })
    }
    fn owners(&self) -> Result<Owners> {
        let mut token = [0; 32];
        use ring::rand::{SecureRandom, SystemRandom};
        SystemRandom::new()
            .fill(&mut token)
            .map_err(|_| "token generation failed")?;
        let secret = format!(
            "{:032x}{:032x}",
            u128::from_be_bytes(token[..16].try_into()?),
            u128::from_be_bytes(token[16..].try_into()?)
        );
        let mut configs = vec![(secret, self.db.clone(), self.profiles.clone())];
        for (name, profiles) in &self.accounts {
            if !name.strip_prefix("XIHE_DESK_").is_some_and(|key| {
                (1..=64).contains(&key.len())
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            }) {
                return Err("invalid account name".into());
            }
            let secret = env::var(name)?;
            if secret.len() < 32
                || !secret.bytes().all(|c| c.is_ascii_graphic())
                || configs.iter().any(|(s, _, _)| s == &secret)
            {
                return Err("weak or duplicate account token".into());
            }
            let mut path = self.db.as_os_str().to_owned();
            path.push(format!(".{name}"));
            configs.push((secret, path.into(), Some(profiles.clone())));
        }
        let mut owners = vec![];
        for (token, path, profiles) in configs {
            owners.push((
                token,
                Desk::open(&path, &self.binary, self.mode.clone(), profiles)?,
            ));
        }
        Ok(Owners(owners))
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [flag, source, store, dest] = args.as_slice()
        && flag == "--install"
        && store == "--store"
    {
        println!("{}", install_skill(source.as_ref(), dest.as_ref())?);
        return Ok(());
    }
    if args == ["--help"] {
        println!(
            "xihe-desk --db FILE (--demo | --local PORT MODEL) [--profiles FILE] [--accounts FILE] [--binary FILE] [--port PORT] [--recover]\nxihe-desk --install SKILL_DIR --store DIR"
        );
        return Ok(());
    }
    let options = Options::parse(args)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", options.port)).await?;
    let owners = Arc::new(options.owners()?);
    if options.recover {
        for (_, desk) in &owners.0 {
            desk.recover()?;
        }
    }
    let app = Router::new()
        .route("/tasks", get(list).post(handle))
        .route("/telegram", post(channels::telegram))
        .route("/feishu", post(channels::feishu))
        .layer(DefaultBodyLimit::max(512 * 1024))
        .layer(middleware::from_fn(protect))
        .with_state(owners.clone());
    println!("http://{}/#{}", listener.local_addr()?, owners.0[0].0);
    std::io::stdout().flush()?;
    let clock = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Ok(time) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
                continue;
            };
            for (_, desk) in &owners.0 {
                if desk.tick(time.as_secs()).is_err() {
                    eprintln!("task scheduler unavailable");
                }
            }
        }
    });
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    clock.abort();
    Ok(())
}
