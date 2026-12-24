//! 共享并发池的独立 Agent 任务。可切换模拟模型和分布式推理节点，真实工作区。mixed 模式另测宿主命令和持久执行意图。
use serde_json::json;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use xihe_ecs_agent::{agent::AlwaysApprove, agent_llm::*, agent_tasks::*, *};
#[derive(Default)]
struct Gauge {
    active: AtomicUsize,
    peak: AtomicUsize,
}
impl Gauge {
    fn enter(&self) -> Slot<'_> {
        let n = self.active.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(n, Ordering::Relaxed);
        Slot(self)
    }
}
struct Slot<'a>(&'a Gauge);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}
struct Node {
    url: reqwest::Url,
    count: AtomicUsize,
    tokens: AtomicUsize,
}
struct CapacityModel {
    client: reqwest::Client,
    nodes: Vec<Node>,
    next: AtomicUsize,
    start: Instant,
    queue: Mutex<Vec<u128>>,
    models: Gauge,
}
#[async_trait::async_trait]
impl Provider for CapacityModel {
    fn id(&self) -> &str {
        if self.nodes.is_empty() {
            "simulated"
        } else {
            "inference-nodes"
        }
    }
    fn default_model(&self) -> &str {
        if self.nodes.is_empty() {
            "file-reader"
        } else {
            "Qwen2.5-0.5B-Instruct"
        }
    }
    async fn generate(&self, req: &GenerationRequest) -> Result<GenerationResponse, LlmError> {
        let _slot = self.models.enter();
        let last = req.messages.last().unwrap();
        if last.role != Role::Tool {
            self.queue
                .lock()
                .unwrap()
                .push(self.start.elapsed().as_micros());
        }
        if !self.nodes.is_empty() {
            let idx = self.next.fetch_add(1, Ordering::Relaxed) % self.nodes.len();
            let node = &self.nodes[idx];
            node.count.fetch_add(1, Ordering::Relaxed);
            let fail = |e: reqwest::Error| LlmError::Transport {
                message: e.to_string(),
            };
            let result = self
                .client
                .post(node.url.clone())
                .json(&json!({
                  "op": if last.role==Role::Tool {"copy"}else{"read"},
                  "value":last.content,
                }))
                .send()
                .await
                .map_err(fail)?
                .error_for_status()
                .map_err(fail)?
                .json::<serde_json::Value>()
                .await
                .map_err(fail)?;
            let symbol = result["symbol"].as_str().unwrap_or_default();
            if !matches!(symbol, "A" | "B") || result["model"] != self.default_model() {
                return Err(LlmError::Transport {
                    message: "unexpected node response".into(),
                });
            }
            node.tokens.fetch_add(
                result["tokens"].as_u64().unwrap_or(0) as usize,
                Ordering::Relaxed,
            );
            let reply = if last.role == Role::Tool {
                GenerationResponse::text(symbol)
            } else {
                GenerationResponse::text("").with_tool_calls(vec![ToolCall::new(
                    "1",
                    "read_file",
                    json!({"path":symbol}),
                )])
            };
            return Ok(reply.with_model(self.default_model()));
        }
        tokio::time::sleep(Duration::from_millis(8)).await;
        let reply = if last.role == Role::Tool {
            GenerationResponse::text(&last.content)
        } else {
            GenerationResponse::text("").with_tool_calls(vec![ToolCall::new(
                "1",
                "read_file",
                json!({"path":"ref"}),
            )])
        };
        Ok(reply.with_model("file-reader"))
    }
}
struct MeasuredRead(Arc<dyn Tool>, Arc<Gauge>);
#[async_trait::async_trait]
impl Tool for MeasuredRead {
    fn descriptor(&self) -> ToolDescriptor {
        self.0.descriptor()
    }
    fn readonly(&self) -> bool {
        true
    }
    async fn run(&self, ctx: &ToolContext, c: &ToolCall) -> ToolOutcome {
        let _slot = self.1.enter();
        tokio::time::sleep(Duration::from_millis(2)).await;
        self.0.run(ctx, c).await
    }
}
fn sample(i: usize) -> TaskSpec {
    serde_json::from_value(json!({"id":i.to_string(),"family":"load","object":i.to_string(),"template":"read","split":"holdout",
        "files":{"ref":format!("record-{i}")},"writable":["out"],"question":"Read ref","tools":["read_file","write_file","check"]})).unwrap()
}
fn percentiles(mut values: Vec<u128>) -> serde_json::Value {
    values.sort_unstable();
    let p = |n: usize| values[(values.len() * n).div_ceil(100) - 1];
    json!({"p95":p(95usize),"p99":p(99usize)})
}
async fn capacity(n: usize, endpoints: &[String]) {
    let real = !endpoints.is_empty();
    let nodes = endpoints
        .iter()
        .map(|address| {
            let url = reqwest::Url::parse(address).expect("invalid node URL");
            assert!(
                url.scheme() == "https"
                    || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))
            );
            Node {
                url,
                count: AtomicUsize::new(0),
                tokens: AtomicUsize::new(0),
            }
        })
        .collect();
    assert!((1..=10000).contains(&n));
    let pool = ExecutionPool::new(64, 64, 32);
    let gauge = Arc::new(Gauge::default());
    let mut lanes = Vec::new();
    for i in 0..n {
        let mut spec = sample(i);
        if real {
            let values = if i % 4 < 2 { ["B", "A"] } else { ["A", "B"] };
            spec.files = [
                ("A".into(), values[0].into()),
                ("B".into(), values[1].into()),
            ]
            .into();
        }
        let w = Workspace::new(&spec).unwrap();
        let mut tools = ToolRegistry::new();
        tools.register(MeasuredRead(
            w.tools().get("read_file").unwrap().clone(),
            gauge.clone(),
        ));
        let mut app = App::new();
        app.insert_resource(tools).insert_resource(pool.clone());
        app.add(ReactPlugin::new(4)).await.unwrap();
        app.add(LearningSystem::new()).await.unwrap();
        let id = app.world_mut().spawn_with((
            ReactAgent::new(format!("reader-{i}"), "").ask(if real {
                ["A", "B"][i % 2]
            } else {
                "read"
            }),
            Learning::new(),
        ));
        lanes.push((app, id));
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();
    let start = Instant::now();
    let sim = Arc::new(CapacityModel {
        client,
        nodes,
        next: AtomicUsize::new(0),
        start,
        models: Gauge::default(),
        queue: Mutex::new(Vec::new()),
    });
    let mut jobs = tokio::task::JoinSet::new();
    for (i, (mut app, id)) in lanes.into_iter().enumerate() {
        app.insert_resource(LlmService::from_dyn(sim.clone(), sim.default_model()));
        jobs.spawn(async move {
            app.run(5).await.unwrap();
            let end = start.elapsed().as_micros();
            let agent = app.world().get::<ReactAgent>(id).unwrap();
            let expected = if real {
                ["B", "A", "A", "B"][i % 4].to_owned()
            } else {
                format!("record-{i}")
            };
            let ok = agent.answer() == Some(expected.as_str())
                && agent.tool_errors() == 0
                && agent.spend().tool_calls == 1;
            (end, ok, agent.spend().tool_calls, app)
        });
    }
    let mut times = Vec::new();
    let mut passed = 0;
    let mut tool_calls = 0;
    let mut last = None;
    while let Some(res) = jobs.join_next().await {
        let (t, ok, calls, app) = res.unwrap();
        tool_calls += calls;
        times.push(t);
        passed += usize::from(ok);
        last = Some(app);
    }
    let wall = *times.iter().max().unwrap() as f64 / 1e6;
    let dir = tempfile::tempdir().unwrap();
    let cp = SqliteCheckpoint::open(dir.path().join("cp.db"), "one").unwrap();
    cp.save(last.unwrap().world()).await.unwrap();
    let mut app = App::new();
    let timer = Instant::now();
    let ids = cp.restore(app.world_mut()).await.unwrap();
    let restore_us = timer.elapsed().as_micros();
    assert_eq!(ids.len(), 1);
    let queue = sim.queue.lock().unwrap().clone();
    assert_eq!(queue.len(), n);
    let requests = if real {
        sim.next.load(Ordering::Relaxed)
    } else {
        2 * n
    };
    let nodes:Vec<_>=sim.nodes.iter().map(|node|json!({"requests":node.count.load(Ordering::Relaxed),"tokens":node.tokens.load(Ordering::Relaxed)})).collect();
    println!(
        "{}",
        json!({"active":n,"model":sim.default_model(),"nodes":nodes,"tool_calls":tool_calls,"success":passed,"errors":n-passed,"throughput_s":n as f64/wall,
        "first_model_us":percentiles(queue),"e2e_us":percentiles(times),"model_peak":sim.models.peak.load(Ordering::Relaxed),
        "tool_peak":gauge.peak.load(Ordering::Relaxed),"single_lane_restore_us":restore_us,
        "simulated_model_fraction":usize::from(!real),"real_file_fraction":1,"calls_per_success":(passed>0).then(||(requests+tool_calls) as f64/passed as f64)})
    );
    if !real {
        assert_eq!(passed, n);
    }
}
async fn mixed(seconds: u64, pause: u64) {
    let start = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("receipts.db");
    let mut tasks = 0;
    loop {
        let ledger = OperationLedger::open(&path, u32::MAX, 2).unwrap();
        let w = Workspace::new(&sample(tasks)).unwrap();
        let mut tools = w.tools();
        let cmd = Program::new(
            "/bin/sh",
            vec!["-c".into(), "printf healthy".into()],
            Duration::from_secs(5),
        )
        .unwrap();
        tools.register(HostCommand::new("check", "health", cmd, w.clone()));
        let key = format!("commit-{tasks}");
        ledger.protect(&mut tools, "write_file", &key).unwrap();
        let service = LlmService::from_provider(MockProvider::with_script([
            Reply::tool("read_file", json!({"path":"ref"})),
            Reply::tool("check", json!({})),
            Reply::tool("write_file", json!({"path":"out","text":"saved"})),
            Reply::text("ok"),
        ]));
        let mut b = AgentRuntime::configure(service, tools)
            .react(React::new().with_approver(AlwaysApprove));
        let id = b
            .register(
                ReactAgent::new("mixed", ""),
                Learning::new(),
                WorkerProfile::default(),
            )
            .unwrap();
        let mut rt = b.build().await.unwrap();
        rt.submit(id, "check").unwrap();
        rt.run(8).await.unwrap();
        assert_eq!(
            rt.app().world().get::<ReactAgent>(id).unwrap().answer(),
            Some("ok")
        );
        assert_eq!(w.read("out").unwrap(), "saved");
        assert_eq!(w.evidence().unwrap().receipts["check"]["stdout"], "healthy");
        assert!(matches!(
            ledger.status(&key).await.unwrap(),
            Some(OperationStatus::Completed(_))
        ));
        tasks += 1;
        if start.elapsed().as_secs() >= seconds {
            break;
        }
        if tasks % 60 == 0 {
            eprintln!("elapsed_s={} tasks={tasks}", start.elapsed().as_secs());
        }
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
    println!(
        "{}",
        json!({"elapsed_s":start.elapsed().as_secs_f64(),"mixed_tasks":tasks,"simulated_model_fraction":1,"real_tool_fraction":1})
    );
}
#[tokio::main]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [n] => capacity(n.parse().unwrap(), &[]).await,
        [mode, n, urls @ ..] if mode == "--real" && !urls.is_empty() => {
            capacity(n.parse().unwrap(), urls).await
        }
        [mode, s, p] if mode == "--mixed" => mixed(s.parse().unwrap(), p.parse().unwrap()).await,
        _ => panic!("expected N, --real N URL ... or --mixed SECONDS PAUSE_MS"),
    }
}
