//! Observe outside the workspace lock. Only the digest and matching state survive.

use super::*;
use futures::{StreamExt, stream};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, time::Duration};

const LIMIT: usize = 1024 * 1024;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) enum Source<'a> {
    File(&'a Path),
    Web(reqwest::Url),
    Event,
}

pub(super) trait WatchCondition: Sized {
    fn event(&self) -> bool;
    fn location(&self) -> Result<Source<'_>>;
    fn validated(self) -> Result<Self>;
    async fn observe(&self) -> Result<(String, bool)>;
}

impl WatchCondition for Watch {
    fn event(&self) -> bool {
        self.source.starts_with("event:")
    }
    fn location(&self) -> Result<Source<'_>> {
        let raw = self.source.as_str();
        if raw.len() > 2048 || self.contains.len() > 512 || raw.chars().any(char::is_control) {
            return Err("监控参数无效".into());
        }
        if let Some(name) = raw.strip_prefix("event:") {
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                || !self.contains.is_empty()
            {
                return Err("事件名限 1–64 位字母、数字、下划线或连字符，不能设置关键词".into());
            }
            return Ok(Source::Event);
        }
        let path = Path::new(raw);
        if path.is_absolute() && !raw.starts_with(r"\\") && !raw.starts_with("//") {
            return Ok(Source::File(path));
        }
        if let Ok(url) = reqwest::Url::parse(raw)
            && (url.scheme() == "https"
                || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
        {
            return Ok(Source::Web(url));
        }
        Err("请填写本机文件绝对路径、无凭据的 HTTPS 地址或 event:名称".into())
    }
    fn validated(self) -> Result<Self> {
        let w = Self {
            source: self.source.trim().into(),
            contains: self.contains,
            ..Self::default()
        };
        w.location()?;
        Ok(w)
    }
    async fn observe(&self) -> Result<(String, bool)> {
        let failure = "监控读取失败";
        let large = "监控内容超过 1 MiB";
        let data = match self.location()? {
            Source::File(path) => {
                let path = path.to_owned();
                tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                        return Err("文件不存在或不是普通文件".into());
                    }
                    let file = fs::File::open(path).map_err(|_| failure)?;
                    let mut bytes = Vec::new();
                    file.take(LIMIT as u64 + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|_| failure)?;
                    Ok(bytes)
                })
                .await
                .map_err(|_| failure)??
            }
            Source::Web(url) => {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(8))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|_| failure)?;
                let mut response = client.get(url).send().await.map_err(|_| failure)?;
                if !response.status().is_success() {
                    return Err(format!("监控地址返回 {}", response.status().as_u16()));
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| failure)? {
                    if bytes.len() + chunk.len() > LIMIT {
                        return Err(large.into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                bytes
            }
            Source::Event => return Err("事件不能轮询".into()),
        };
        if data.len() > LIMIT {
            return Err(large.into());
        }
        let matched = self.contains.is_empty()
            || std::str::from_utf8(&data)
                .map_err(|_| "关键词匹配需要 UTF-8 文本")?
                .contains(&self.contains);
        Ok((digest(&data), matched))
    }
}

pub(super) trait ScheduleCondition {
    fn due(&self, now: u64) -> bool;
    fn observed(&mut self, result: Result<(String, bool)>, now: u64);
}

impl ScheduleCondition for Schedule {
    fn due(&self, now: u64) -> bool {
        self.enabled && self.next <= now && self.watch.as_ref().is_none_or(|w| w.ready)
    }
    fn observed(&mut self, result: Result<(String, bool)>, now: u64) {
        let Some(w) = &mut self.watch else { return };
        match result {
            Ok((digest, matched)) => {
                let previous = std::mem::replace(&mut w.digest, digest);
                w.failures = 0;
                w.ready = !previous.is_empty() && previous != w.digest && matched;
                self.status = if w.ready {
                    "变化已匹配，等待执行"
                } else if previous.is_empty() {
                    "已建立监控基线"
                } else {
                    "等待匹配变化"
                }
                .into();
                if w.ready {
                    return;
                }
            }
            Err(e) => {
                w.failures = w.failures.saturating_add(1);
                self.status = format!("{e} · {}/3", w.failures);
                if w.failures >= 3 {
                    self.enabled = false;
                    self.status = format!("已暂停 · {}", self.status);
                    return;
                }
            }
        }
        if let Some(calendar) = &self.calendar {
            match calendar.after(now) {
                Ok(next) => self.next = next,
                Err(e) => {
                    self.enabled = false;
                    self.status = format!("已暂停 · {e}")
                }
            }
        } else {
            self.next = now + 60 * u64::from(self.minutes.max(1))
        }
    }
}

impl Workspace {
    pub(super) fn start_watches(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(10));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let Some(ws) = weak.upgrade() else { break };
                if let Err(e) = ws.observe_due().await {
                    eprintln!("监控检查失败 {e}")
                }
            }
        });
    }

    pub(super) async fn observe_due(&self) -> Result<()> {
        let pending = {
            let s = self.lock()?;
            let now = jobs::now();
            s.saved
                .data
                .desks
                .iter()
                .flat_map(|d| &d.schedules)
                .filter(|t| t.enabled && t.next <= now && !s.running.contains_key(&t.last_room))
                .filter_map(|t| {
                    t.watch
                        .as_ref()
                        .filter(|w| !w.ready && !w.event())
                        .map(|w| (t.id.clone(), t.next, w.clone()))
                })
                .take(16)
                .collect::<Vec<_>>()
        };
        if pending.is_empty() {
            return Ok(());
        }
        let mut checks = stream::iter(pending)
            .map(|(id, next, w)| async move {
                let result = w.observe().await;
                (id, next, w, result)
            })
            .buffer_unordered(4);
        while let Some((id, next, w, result)) = checks.next().await {
            let mut s = self.lock()?;
            let mut data = s.saved.data.configuration();
            if let Some(t) = data
                .desks
                .iter_mut()
                .flat_map(|d| &mut d.schedules)
                .find(|t| t.enabled && t.id == id && t.next == next && t.watch.as_ref() == Some(&w))
            {
                t.observed(result, jobs::now());
                self.commit_configuration(&mut s, data)?
            }
        }
        Ok(())
    }

    pub(super) fn trigger(&self, route: &str, event: &str, name: &str) -> Result<String> {
        if !route.starts_with("hook:") || event.is_empty() || event.len() > 128 {
            return Err("事件无效".into());
        }
        let mut s = self.lock()?;
        let (agent, model): (String, String) =
            self.mail()?.granted_pair(xihe_sqlite::params![route])?;
        let mut data = s.saved.data.configuration();
        let source = format!("event:{name}");
        let task = data
            .desk_mut(&agent, &model)
            .schedules
            .iter_mut()
            .find(|t| t.enabled && t.watch.as_ref().is_some_and(|w| w.source == source))
            .ok_or("事件未订阅")?;
        let w = task.watch.as_mut().ok_or("事件未订阅")?;
        let id = digest(event.as_bytes());
        if w.seen.contains(&id) {
            return Ok("重复事件已忽略".into());
        }
        if w.ready {
            return Err("已有待处理事件，请稍后重试".into());
        }
        w.seen.insert(0, id);
        w.seen.truncate(64);
        w.ready = true;
        task.status = "已收到事件，等待执行".into();
        self.commit_configuration(&mut s, data)?;
        Ok("事件已接收".into())
    }
}

#[tokio::test]
async fn http_watch_checks_content_and_rejects_redirects() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let w = Watch {
        source: format!("http://{}/", listener.local_addr().unwrap()),
        contains: "ok".into(),
        ..Default::default()
    };
    let server = tokio::spawn(async move {
        for status in ["200 OK", "302 Found"] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            assert!(stream.read(&mut buf).await.unwrap() > 0);
            stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nLocation: /other\r\nConnection: close\r\n\r\nok").as_bytes()).await.unwrap()
        }
    });
    assert_eq!(w.observe().await.unwrap(), (digest(b"ok"), true));
    assert!(w.observe().await.unwrap_err().contains("302"));
    server.await.unwrap();
}
