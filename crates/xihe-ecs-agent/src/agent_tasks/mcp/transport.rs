use super::*;
use std::{
    process::Stdio,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin},
    sync::{mpsc, watch},
    task::JoinHandle,
};

/// 由服务主动上报的当前请求进度。消息是外部数据。
#[derive(Clone, Debug, Default)]
pub struct McpProgress {
    /// 已完成的量。
    pub progress: f64,
    /// 总量，服务可省略。
    pub total: Option<f64>,
    /// 可选进度说明。
    pub message: String,
}

pub(super) struct Events {
    pub changed: AtomicBool,
    pub token: AtomicU64,
    pub progress: watch::Sender<McpProgress>,
}

pub(super) enum Frame {
    Reply(Value),
    Respond(Value),
    Notification,
}

impl Events {
    // Both transports accept interleaved server requests, even when IDs overlap.
    pub fn receive(&self, v: Value) -> io::Result<Frame> {
        if v["jsonrpc"] != "2.0" {
            return Err(invalid("invalid JSON-RPC version"));
        }
        let Some(method) = v["method"].as_str() else {
            return Ok(Frame::Reply(v));
        };
        if let Some(id) = v.get("id") {
            if !id.is_string() && !id.is_number() {
                return Err(invalid("invalid server request id"));
            }
            return Ok(Frame::Respond(if method == "ping" {
                json!({"jsonrpc":"2.0","id":id,"result":{}})
            } else {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not supported"}})
            }));
        }
        let p = &v["params"];
        match method {
            "notifications/tools/list_changed"
            | "notifications/prompts/list_changed"
            | "notifications/resources/list_changed" => self.changed.store(true, Ordering::Release),
            "notifications/progress"
                if p["progressToken"] != 0
                    && p["progressToken"] == self.token.load(Ordering::Acquire) =>
            {
                if let Some(progress) = p["progress"].as_f64() {
                    self.progress.send_replace(McpProgress {
                        progress,
                        total: p["total"].as_f64(),
                        message: p["message"]
                            .as_str()
                            .unwrap_or("")
                            .chars()
                            .take(240)
                            .collect(),
                    });
                }
            }
            _ => {}
        }
        Ok(Frame::Notification)
    }
}

pub(super) struct StdioSession {
    input: Arc<Mutex<ChildStdin>>,
    replies: mpsc::Receiver<io::Result<Value>>,
    reader: JoinHandle<()>,
    _child: Child,
    _dir: tempfile::TempDir,
}
impl Drop for StdioSession {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl StdioSession {
    pub fn closed(&self) -> bool {
        self.reader.is_finished()
    }

    pub fn start(program: &Program, events: Arc<Events>) -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut child = program.command(dir.path()).stdin(Stdio::piped()).spawn()?;
        let input = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::channel(1);
        let writer = input.clone();
        // The reader stays live between calls, so idle pings do not wait on the model.
        let reader = tokio::spawn(async move {
            let read = async {
                let mut line = Vec::new();
                loop {
                    line.clear();
                    (&mut output)
                        .take(MAX as u64)
                        .read_until(b'\n', &mut line)
                        .await?;
                    if line.last() != Some(&b'\n') {
                        return Err(invalid("incomplete or oversized MCP response"));
                    }
                    match events.receive(serde_json::from_slice(&line)?)? {
                        Frame::Respond(msg) => Self::write(&writer, &msg).await?,
                        Frame::Notification => {}
                        Frame::Reply(v) => {
                            if tx.send(Ok(v)).await.is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
            };
            if let Err(e) = read.await {
                let _ = tx.send(Err(e)).await;
            }
        });
        Ok(Self {
            input,
            replies,
            reader,
            _child: child,
            _dir: dir,
        })
    }

    async fn write(input: &Mutex<ChildStdin>, message: &Value) -> io::Result<()> {
        let mut data = serde_json::to_vec(message)?;
        if data.len() >= MAX {
            return Err(invalid("MCP request too large"));
        }
        data.push(b'\n');
        let mut writer = input.lock().await;
        writer.write_all(&data).await?;
        writer.flush().await
    }

    pub async fn exchange(&mut self, message: &Value) -> io::Result<Value> {
        Self::write(&self.input, message).await?;
        if message.get("id").is_none() {
            return Ok(Value::Null);
        }
        self.replies
            .recv()
            .await
            .ok_or_else(|| invalid("MCP disconnected"))?
    }
}
