use super::*;
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    task::AbortHandle,
};

const MAX: usize = 4 * 1024 * 1024;
pub(super) struct Worker {
    id: Uuid,
    decisions: mpsc::Sender<bool>,
    job: Option<AbortHandle>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.abort();
        }
    }
}
impl Worker {
    // Release the slot without cancelling the exchange that is closing this child.
    fn finish(mut self) {
        self.job.take();
    }

    pub(super) fn send(&self, pass: bool) -> Result<()> {
        self.decisions.try_send(pass)?;
        Ok(())
    }
}

struct Run {
    owner: Weak<Mutex<Host>>,
    key: String,
    id: Uuid,
    auto: bool,
    decisions: mpsc::Receiver<bool>,
    pending: Option<(String, Value, bool)>,
}

impl Run {
    fn update<T>(&self, change: impl FnOnce(&mut Host) -> Result<T>) -> Result<T> {
        let owner = self.owner.upgrade().ok_or("desk closed")?;
        let mut host = owner.lock().map_err(|_| "desk unavailable")?;
        if host.workers.get(&self.key).is_none_or(|w| w.id != self.id) {
            return Err("stale worker".into());
        }
        change(&mut host)
    }

    async fn exchange(&mut self, child: &mut Child, bytes: Vec<u8>) -> Result<()> {
        let mut input = child.stdin.take().ok_or("worker input")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("worker output")?);
        input.write_all(&bytes).await?;
        loop {
            let mut line = vec![];
            (&mut output)
                .take(MAX as u64)
                .read_until(b'\n', &mut line)
                .await?;
            if line.last() != Some(&b'\n') {
                return Err("missing worker response".into());
            }
            let message: Value = serde_json::from_slice(&line)?;
            if let Some((state, expected, pass)) = self.pending.take() {
                // Only answer the identical, restored prompt. Never approve a later operation.
                if message["state"] != state
                    || [
                        "tool",
                        "arguments",
                        "network",
                        "answer",
                        "artifact",
                        "clean",
                        "assessment",
                    ]
                    .iter()
                    .any(|k| message.get(*k) != expected.get(*k))
                {
                    return Err("restored decision mismatch".into());
                }
                input
                    .write_all(if pass { b"true\n" } else { b"false\n" })
                    .await?;
                continue;
            }
            let state = self.update(|host| host.receive(&self.key, self.auto, message))?;
            match state.as_str() {
                "progress" => continue,
                "parked" => {
                    // A null decision closes a saved prompt without approving or rejecting it.
                    input.write_all(b"null\n").await?;
                    return Ok(());
                }
                "approval" | "review" => {
                    let approved = self.decisions.recv().await.ok_or("cancelled")?;
                    input
                        .write_all(if approved { b"true\n" } else { b"false\n" })
                        .await?;
                }
                _ => return Ok(()),
            }
        }
    }
    async fn run(mut self, mut child: Child, bytes: Vec<u8>) {
        let result = tokio::time::timeout(WORKER_TIMEOUT, self.exchange(&mut child, bytes)).await;
        if matches!(result, Ok(Ok(()))) {
            // Let the worker drop its temporary workspace before kill_on_drop takes over.
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        } else {
            let _ = self.update(|host| host.interrupt(&self.key));
        }
    }
}

impl Host {
    pub(super) fn launch(&mut self, key: &str, auto: bool, data: Value) -> Result<()> {
        self.launch_decision(key, auto, data, None)
    }
    pub(super) fn launch_decision(
        &mut self,
        key: &str,
        auto: bool,
        mut data: Value,
        pending: Option<(String, Value, bool)>,
    ) -> Result<()> {
        if self.args[0] == "--xihe-worker" {
            data["connection"] = self.connection.clone().ok_or("locked connection")?;
        }
        let mut bytes = serde_json::to_vec(&data)?;
        bytes.push(b'\n');
        if bytes.len() > MAX || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return self.interrupt(key);
        }
        let mut cmd = Command::new(&self.binary);
        cmd.args(&self.args)
            .env_clear()
            .env("XIHE_DESK_STORE", self.store.join(format!("{key}.db")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for name in ["XIHE_LOCAL_TOKEN", "SYSTEMROOT"] {
            if name == "XIHE_LOCAL_TOKEN" && self.connection.is_some() {
                continue;
            }
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        let Ok(child) = cmd.spawn() else {
            return self.interrupt(key);
        };
        let (tx, decisions) = mpsc::channel(1);
        let id = Uuid::new_v4();
        let run = Run {
            owner: self.owner.clone(),
            key: key.into(),
            id,
            auto,
            pending,
            decisions,
        };
        let job = tokio::spawn(run.run(child, bytes)).abort_handle();
        self.workers.insert(
            key.into(),
            Worker {
                id,
                decisions: tx,
                job: Some(job),
            },
        );
        Ok(())
    }

    pub(super) fn interrupt(&mut self, key: &str) -> Result<()> {
        self.workers.remove(key);
        let saved: bool = self.db.query_row(
            "SELECT checkpoint IS NOT NULL FROM inputs WHERE task=?",
            [key],
            |r| r.get(0),
        )?;
        if saved {
            Self::set(&self.db, key, "suspended", &self.row(key)?.detail)
        } else {
            Self::set(&self.db, key, "interrupted", &json!({}))
        }
    }

    fn receive(&mut self, key: &str, auto: bool, mut message: Value) -> Result<String> {
        let fields = message.as_object_mut().ok_or("invalid worker message")?;
        let state = fields
            .remove("state")
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or("missing state")?;
        let tx = self.db.unchecked_transaction()?;
        match state.as_str() {
            "progress" | "approval" | "review" => {
                let cp = fields
                    .remove("checkpoint")
                    .filter(Value::is_object)
                    .ok_or("missing checkpoint")?;
                tx.execute(
                    "UPDATE inputs SET checkpoint=? WHERE task=?",
                    params![cp.to_string(), key],
                )?;
                if state == "review" {
                    quality::grade(&tx, key, &mut message)?
                }
                if state != "progress" {
                    Self::set(&tx, key, &state, &message)?;
                }
            }
            "accepted" | "rejected" => {
                if let Some(flow) = fields.get("flow").filter(|v| !v.is_null()) {
                    tx.execute(
                        "INSERT INTO training(task,scope,flow) SELECT task,scope,? FROM inputs WHERE task=?",
                        params![flow.to_string(),key],
                    )?;
                }
                tx.execute(
                    "UPDATE inputs SET source='',checkpoint=NULL,history='[]' WHERE task=?",
                    [key],
                )?;
                Self::set(&tx, key, &state, &self.row(key)?.detail)?;
            }
            "failed" | "cancelled" => {
                tx.execute("UPDATE inputs SET checkpoint=NULL WHERE task=?", [key])?;
                Self::set(
                    &tx,
                    key,
                    if state == "failed" {
                        "interrupted"
                    } else {
                        "cancelled"
                    },
                    &message,
                )?;
            }
            _ => return Err("invalid worker state".into()),
        }
        tx.commit()?;
        // Studio checkpoints include the pending tool/answer. Release the process
        // and concurrency slot while the user is away, before any new tool runs.
        let park =
            self.connection.is_some() && !auto && matches!(state.as_str(), "approval" | "review");
        if park || !matches!(state.as_str(), "progress" | "approval" | "review") {
            if let Some(worker) = self.workers.remove(key) {
                worker.finish();
            }
            return Ok(if park { "parked".into() } else { state });
        }
        if auto
            && state == "review"
            && let Some(verdict @ ("pass" | "fail")) = message["assessment"]["verdict"].as_str()
        {
            let accept = verdict == "pass"
                && message["clean"] == true
                && message["check"]["passed"] != false;
            self.task(
                "verifier",
                Request {
                    event: key.into(),
                    key: key.into(),
                    revision: Some(self.row(key)?.revision),
                    action: if accept { "accept" } else { "reject" }.into(),
                    ..Default::default()
                },
            )?;
        }
        Ok(state)
    }
}
