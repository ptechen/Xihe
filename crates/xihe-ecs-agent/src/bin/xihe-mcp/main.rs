//! Xihe 的本地 MCP stdio 服务。隔离规划、模拟执行和读取宿主授权的数值监控。
mod live;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read, Write},
};
use xihe_ecs_agent::{GraphTask, ReactAgent, TaskGraph, WorkerProfile, World};

const MAX_FRAME: u64 = 256 * 1024;
const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const GUIDE: &str = "xihe://planning/guide";
const GUIDE_TEXT: &str = "Use xihe_validate_graph to check node dependencies. Use xihe_plan with a target and worker offers. xihe_simulate uses a mock worker and has no external effects.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    target: String,
    offers: Vec<Offer>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    worker: String,
    capability: String,
    cost: u32,
    #[serde(default)]
    needs: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Graph {
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    #[serde(default)]
    after: Vec<String>,
}

fn tools() -> Value {
    let name = json!({"type":"string","minLength":1,"maxLength":128});
    let dependencies = json!({"type":"array","items":name,"maxItems":64,"uniqueItems":true});
    let offer = json!({"type":"object","properties":{"worker":name,"capability":name,"cost":{"type":"integer","minimum":1,"maximum":4294967295u32},"needs":dependencies},"required":["worker","capability","cost"],"additionalProperties":false});
    let node = json!({"type":"object","properties":{"id":name,"after":dependencies},"required":["id"],"additionalProperties":false});
    json!({"tools":[
        {"name":"xihe_plan","description":"Choose workers and prerequisites in an isolated ECS world without executing tasks.","inputSchema":{"type":"object","properties":{"target":name,"offers":{"type":"array","items":offer,"minItems":1,"maxItems":256}},"required":["target","offers"],"additionalProperties":false}},
        {"name":"xihe_metrics","description":"Read numeric runtime metrics from the host-configured local directory.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
        {"name":"xihe_simulate","description":"Execute up to 32 nodes with an isolated mock worker. No external tools or model requests.","inputSchema":{"type":"object","properties":{"nodes":{"type":"array","items":node,"minItems":1,"maxItems":32}},"required":["nodes"],"additionalProperties":false}},
        {"name":"xihe_validate_graph","description":"Check task IDs, dependencies and cycles without executing tasks.","inputSchema":{"type":"object","properties":{"nodes":{"type":"array","items":node,"minItems":1,"maxItems":256}},"required":["nodes"],"additionalProperties":false}}
    ]})
}
fn valid(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 128 && !s.chars().any(char::is_control)
}
fn deps(names: &[String]) -> bool {
    names.len() <= 64
        && names.iter().all(|s| valid(s))
        && names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == names.len()
}

fn execute(tool: &str, args: Value) -> Result<Value, String> {
    let invalid = || "invalid tool input".to_owned();
    match tool {
        "xihe_plan" => {
            let Plan { target, offers } = serde_json::from_value(args).map_err(|_| invalid())?;
            if !valid(&target) || !(1..=256).contains(&offers.len()) {
                return Err(invalid());
            }
            let mut profiles = BTreeMap::<String, WorkerProfile>::new();
            let mut seen = std::collections::BTreeSet::new();
            for offer in &offers {
                if !valid(&offer.worker)
                    || !valid(&offer.capability)
                    || offer.cost == 0
                    || !deps(&offer.needs)
                    || !seen.insert((&offer.worker, &offer.capability))
                {
                    return Err(invalid());
                }
                let needs: Vec<_> = offer.needs.iter().map(String::as_str).collect();
                let profile = profiles.entry(offer.worker.clone()).or_default();
                *profile = std::mem::take(profile).offer(&offer.capability, offer.cost, &needs, "");
            }
            let mut world = World::new();
            for (name, profile) in profiles {
                world.spawn_with((ReactAgent::new(name, ""), profile));
            }
            let plan = TaskGraph::plan(&world, target, "", 0).map_err(|e| e.to_string())?;
            let mut steps = Vec::new();
            for capability in plan.order().map_err(|e| e.to_string())? {
                let worker = plan.worker(&capability).ok_or_else(invalid)?;
                let offer = offers
                    .iter()
                    .find(|o| o.capability == capability && o.worker == worker)
                    .ok_or_else(invalid)?;
                steps.push(json!({"target":capability,"worker":worker,"needs":offer.needs,"cost":offer.cost}));
            }
            Ok(json!({"steps":steps}))
        }
        "xihe_metrics" => {
            if args != json!({}) {
                return Err(invalid());
            }
            let dir = std::env::var_os("XIHE_METRICS_DIR").ok_or("metrics disabled")?;
            let input = std::fs::File::open(std::path::PathBuf::from(dir).join("xihe.json"))
                .map_err(|_| "metrics unavailable")?;
            let health: xihe_ecs_agent::RuntimeHealth =
                serde_json::from_reader(input.take(8192)).map_err(|_| "invalid metrics")?;
            serde_json::to_value(health).map_err(|_| invalid())
        }
        "xihe_simulate" | "xihe_validate_graph" => {
            let Graph { nodes } = serde_json::from_value(args).map_err(|_| invalid())?;
            if !(1..=256).contains(&nodes.len()) || (tool == "xihe_simulate" && nodes.len() > 32) {
                return Err(invalid());
            }
            let mut graph = TaskGraph::default();
            for n in &nodes {
                if !valid(&n.id) || !deps(&n.after) {
                    return Err(invalid());
                }
                let mut task = GraphTask::new(&n.id, "mock", "check");
                for d in &n.after {
                    task = task.after(d);
                }
                graph.add(task).map_err(|e| e.to_string())?;
            }
            let order = graph.order().map_err(|e| e.to_string())?;
            if tool == "xihe_simulate" {
                return tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .map_err(|e| e.to_string())?
                    .block_on(simulate(graph, order));
            }
            Ok(json!({"valid":true,"count":nodes.len(),"order":order}))
        }
        _ => Err("unknown tool".into()),
    }
}

#[derive(Default)]
enum Session {
    #[default]
    New,
    Negotiating {
        structured: bool,
    },
    Ready {
        structured: bool,
    },
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
impl Session {
    fn request(
        &mut self,
        v: &Value,
        live: &mut Option<live::Live>,
        #[cfg(feature = "cluster")] cluster: &Option<(
            tokio::runtime::Runtime,
            xihe_ecs_agent::agent_cluster::ClusterControl,
        )>,
    ) -> Option<Value> {
        let id = &v["id"];
        let Some(method) = v["method"].as_str().filter(|_| v["jsonrpc"] == "2.0") else {
            return Some(error(&Value::Null, -32600, "Invalid request"));
        };
        if v.get("id").is_none() {
            if method == "notifications/initialized"
                && let Self::Negotiating { structured } = self
            {
                *self = Self::Ready {
                    structured: *structured,
                }
            }
            return None;
        }
        if !id.is_string() && !id.is_i64() && !id.is_u64() {
            return Some(error(&Value::Null, -32600, "Invalid request ID"));
        }
        let p = &v["params"];
        let revision = &p["_meta"]["io.modelcontextprotocol/protocolVersion"];
        let modern = revision == MODERN;
        if !revision.is_null() && !modern {
            let mut e = error(id, -32022, "Unsupported protocol version");
            e["error"]["data"] = json!({"requested":revision,"supported":[MODERN]});
            return Some(e);
        }
        let capabilities = || json!({"tools":{"listChanged":false},"resources":{},"prompts":{}});
        let info = || json!({"name":"xihe","version":env!("CARGO_PKG_VERSION")});
        let mut result = match method {
            "server/discover" if modern => json!({"supportedVersions":[MODERN],
                "capabilities":capabilities(),"_meta":{"io.modelcontextprotocol/serverInfo":info()}}),
            "initialize" if !modern && matches!(self, Self::New) => {
                if !p["protocolVersion"].is_string()
                    || !p["clientInfo"].is_object()
                    || !p["capabilities"].is_object()
                {
                    return Some(error(id, -32602, "Invalid parameters"));
                }
                let version = p["protocolVersion"]
                    .as_str()
                    .filter(|v| LEGACY.contains(v))
                    .unwrap_or(LEGACY[0]);
                *self = Self::Negotiating {
                    structured: version >= "2025-06-18",
                };
                json!({"protocolVersion":version,"capabilities":capabilities(),"serverInfo":info()})
            }
            "ping" => json!({}),
            _ if !modern && !matches!(self, Self::Ready { .. }) => {
                return Some(error(id, -32002, "Not initialized"));
            }
            "resources/list" => {
                json!({"resources":[{"name":"Planning guide","uri":GUIDE,"mimeType":"text/plain"}]})
            }
            "resources/read" if p["uri"] == GUIDE => {
                json!({"contents":[{"uri":GUIDE,"mimeType":"text/plain","text":GUIDE_TEXT}]})
            }
            "resources/read" => return Some(error(id, -32002, "Resource not found")),
            "prompts/list" => {
                json!({"prompts":[{"name":"plan_task","description":"Draft a task graph for a goal.","arguments":[{"name":"goal","required":true}]}]})
            }
            "prompts/get" if p["name"] == "plan_task" => {
                let Some(goal) = p["arguments"]["goal"].as_str().filter(|s| valid(s)) else {
                    return Some(error(id, -32602, "Invalid goal"));
                };
                json!({"messages":[{"role":"user","content":{"type":"text","text":format!("Draft a dependency graph for {goal}. Check it using xihe_validate_graph.")}}]})
            }
            "prompts/get" => return Some(error(id, -32602, "Unknown prompt")),
            "tools/list" => {
                let mut list = tools();
                #[cfg(feature = "cluster")]
                if let Some((_, c)) = cluster {
                    list["tools"].as_array_mut().unwrap().push(c.descriptor());
                }
                if let Some(runtime) = live.as_ref() {
                    list["tools"]
                        .as_array_mut()
                        .unwrap()
                        .push(runtime.descriptor());
                }
                list
            }
            "tools/call" => {
                let args = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let response = match (p["name"].as_str(), live.as_mut()) {
                    #[cfg(feature = "cluster")]
                    (Some("xihe_cluster"), _) if cluster.is_some() => {
                        let (rt, c) = cluster.as_ref().unwrap();
                        serde_json::from_value(args)
                            .map_err(|_| "invalid cluster action".to_owned())
                            .and_then(|action| {
                                rt.block_on(c.execute(action)).map_err(|e| e.to_string())
                            })
                    }
                    (Some("xihe_runtime"), Some(l)) => l.call(args),
                    (
                        Some(
                            name @ ("xihe_plan"
                            | "xihe_validate_graph"
                            | "xihe_metrics"
                            | "xihe_simulate"),
                        ),
                        _,
                    ) => execute(name, args),
                    _ => return Some(error(id, -32602, "Unknown tool")),
                };
                match response {
                    Ok(v) => {
                        let text = v.to_string();
                        let mut out =
                            json!({"content":[{"type":"text","text":text}],"isError":false});
                        // Retain the text fallback without doubling large frames.
                        if (modern || matches!(self, Self::Ready { structured: true }))
                            && v.is_object()
                            && out.to_string().len() + text.len() + id.to_string().len() + 128
                                < MAX_FRAME as usize
                        {
                            out["structuredContent"] = v;
                        }
                        out
                    }
                    Err(e) => json!({"content":[{"type":"text","text":e}],"isError":true}),
                }
            }
            _ => return Some(error(id, -32601, "Method not found")),
        };
        if modern {
            result["resultType"] = json!("complete");
        }
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
}
fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut session = Session::default();
    #[cfg(feature = "cluster")]
    let cluster = {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.as_slice() {
            [flag, path, cap, extra @ ..] if flag == "--cluster" || flag == "--remote-cluster" => {
                use xihe_ecs_agent::agent_cluster::ClusterControl;
                let mut c = if flag == "--remote-cluster" {
                    ClusterControl::remote_config(path, cap)
                } else {
                    ClusterControl::local(path, cap)
                }
                .map_err(io::Error::other)?;
                for option in extra {
                    c = match option.as_str() {
                        "--allow-cancel" => c.allow_cancel(),
                        "--allow-retry" => c.allow_retry(),
                        "--allow-monitor" => c.allow_monitor(),
                        "--allow-submit" => c.allow_submit(),
                        "--allow-manage" => c.allow_management(),
                        _ => return Err(io::Error::other("invalid cluster options")),
                    };
                }
                Some((
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?,
                    c,
                ))
            }
            _ => None,
        }
    };
    #[cfg(feature = "cluster")]
    let use_cluster = cluster.is_some();
    #[cfg(not(feature = "cluster"))]
    let use_cluster = false;
    let mut live = if use_cluster {
        None
    } else {
        live::Live::from_args().map_err(io::Error::other)?
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = input
            .by_ref()
            .take(MAX_FRAME + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        let response = if n as u64 > MAX_FRAME {
            if !line.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            Some(error(&Value::Null, -32600, "Message too large"))
        } else {
            match serde_json::from_slice(&line) {
                Ok(v) => session.request(
                    &v,
                    &mut live,
                    #[cfg(feature = "cluster")]
                    &cluster,
                ),
                Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
            }
        };
        if let Some(v) = response {
            writeln!(out, "{v}")?;
            out.flush()?;
        }
    }
}

async fn simulate(graph: TaskGraph, order: Vec<String>) -> Result<Value, String> {
    use xihe_ecs_agent::{
        App, GraphDriver, LlmService, MockProvider, ReactPlugin, SystemSpec, TaskState,
    };
    let mut app = App::new();
    let model = MockProvider::echo("ok");
    app.world_mut().spawn_with((ReactAgent::new("mock", ""),));
    app.insert_resource(graph)
        .insert_resource(LlmService::from_provider(model.clone()))
        .add_system(SystemSpec::new("graph", GraphDriver));
    app.add(ReactPlugin::new(2))
        .await
        .map_err(|e| e.to_string())?;
    app.run(128).await.map_err(|e| e.to_string())?;
    let graph = app.world().resource::<TaskGraph>().ok_or("missing graph")?;
    let completed = order
        .iter()
        .filter(|id| matches!(graph.state(id), Some(TaskState::Finished(_))))
        .count();
    if completed != order.len() {
        return Err("simulation did not finish".into());
    }
    Ok(json!({"completed":completed,"order":order,"mock_calls":model.call_count()}))
}
