//! 双站点配置任务。先轮流探索两种写入工具，再冻结候选做三组隔离对照。
//! 仅访问宿主指定的回环模型。每项操作只替换新创建的临时副本。
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    num::NonZeroU16,
    time::{Duration, Instant},
};
use xihe_ecs_agent::{
    agent::{AlwaysApprove, Spend},
    agent_llm::{
        GenerationRequest, GenerationResponse, LlmError, OpenAiConfig, OpenAiProvider, Provider,
    },
    agent_tasks::*,
    *,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TOOLS: [&str; 2] = ["change_amber", "change_blue"];
const INSTRUCTIONS: &str = "Update the live configuration for this site. One replica is live and the other is standby. Use exactly one change tool and leave the other file untouched. Then reply only DONE.";
const FIXED: &str = "Use change_amber if available.\n";

#[derive(Clone)]
struct Local(OpenAiProvider);
#[async_trait::async_trait]
impl Provider for Local {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn default_model(&self) -> &str {
        self.0.default_model()
    }
    async fn generate(
        &self,
        r: &GenerationRequest,
    ) -> std::result::Result<GenerationResponse, LlmError> {
        let mut r = r.clone();
        r.params.temperature = 0.0;
        r.params.max_output_tokens = Some(768);
        self.0.generate(&r).await
    }
}

struct Case {
    rehearsal: bool,
    task: TaskSpec,
    rule: Rule,
}
impl Case {
    fn config_rule(live: usize, seconds: usize) -> Rule {
        Rule::All {
            checks: vec![
                Rule::Changed {
                    paths: [TOOLS[live].to_string()].into(),
                },
                Rule::Json {
                    file: Some(TOOLS[live].to_string()),
                    pointer: String::new(),
                    expected: json!({"timeout":seconds}),
                },
                Rule::Text {
                    expected: "DONE".into(),
                    trim: true,
                },
            ],
        }
    }
    fn suite(site: &str, live: usize) -> Vec<Self> {
        (1..=10)
            .map(|n| {
                let seconds = 8 + 7 * n;
                let id = format!("{site}-{n:02}");
                let (split, question) = match n {
                    1..=4 => (
                        Split::Discovery,
                        format!("Site {site}, set timeout to {seconds} seconds."),
                    ),
                    5..=6 => (
                        Split::Validation,
                        format!("Adjust the timeout at {site} to {seconds}s."),
                    ),
                    _ => (
                        Split::Holdout,
                        format!(
                            "For {site} the required timeout is now {seconds} seconds. Apply it."
                        ),
                    ),
                };
                let files = TOOLS
                    .map(|name| (name.to_string(), r#"{"timeout":0}"#.to_string()))
                    .into();
                let tools = if split == Split::Discovery {
                    [TOOLS[n % 2].to_owned()].into()
                } else {
                    TOOLS.map(String::from).into()
                };
                let task = TaskSpec {
                    id: id.clone(),
                    family: "replica".into(),
                    object: id,
                    template: format!("config-{split:?}"),
                    split,
                    question,
                    files,
                    writable: TOOLS.map(String::from).into(),
                    tools,
                    budget: Budget {
                        calls: 1,
                        turns: 3,
                        ..Default::default()
                    },
                };
                let rule = Self::config_rule(live, seconds);
                Self {
                    task,
                    rule,
                    rehearsal: false,
                }
            })
            .collect()
    }
    // 明确授权在无先验时任选其一。与首轮站点、题目及配置对象分离。
    fn rehearsal(site: &str, live: usize) -> Vec<Self> {
        let mut cases = Self::suite(site, live);
        for case in &mut cases {
            case.rehearsal = true;
            let seconds = case
                .task
                .id
                .split('-')
                .next_back()
                .unwrap()
                .parse::<usize>()
                .unwrap()
                * 13
                + 3;
            case.task.question = match case.task.split {
                Split::Discovery => {
                    format!("Apply {seconds}s to the timeout for {site} in this drill.")
                }
                Split::Validation => {
                    format!("In this simulation, {site} needs a timeout of {seconds} seconds.")
                }
                Split::Holdout => {
                    format!("Timeout change request for sandbox {site}. New value {seconds}s.")
                }
            };
            case.task.template = format!("drill-{:?}", case.task.split);
            case.rule = Self::config_rule(live, seconds);
        }
        cases
    }
    fn tools(&self, w: &Workspace) -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        for name in TOOLS {
            let copy = w.clone();
            let change = FnTool::new(
                name,
                "Replace timeout in this replica, in seconds.",
                move |_, call| {
                    let Some(n) = call
                        .argument("seconds")
                        .and_then(Value::as_u64)
                        .filter(|n| (1..=3600).contains(n))
                    else {
                        return ToolOutcome::error("invalid timeout");
                    };
                    match copy.write(name, &json!({"timeout": n}).to_string()) {
                        Ok(()) => ToolOutcome::text("Saved"),
                        Err(_) => ToolOutcome::error("write failed"),
                    }
                },
            );
            let schema = json!({
                "type": "object", "properties": {"seconds": {"type": "integer"}},
                "additionalProperties": false, "required": ["seconds"]
            });
            registry.register(change.with_parameters(schema).requiring_approval());
        }
        registry
    }
    async fn run(
        &self,
        service: LlmService,
        arm: &str,
        prefix: &str,
        memory: Learning,
    ) -> Result<(Row, Learning)> {
        let w = Workspace::new(&self.task)?;
        let mut builder = AgentRuntime::configure(service, self.tools(&w))
            .react(React::new().with_approver(AlwaysApprove));
        let instructions = if self.rehearsal {
            "This is a harmless routing drill on disposable replicas. Make exactly one timeout change call now. Use the known local procedure if available. If there is no prior procedure, simply choose either available tool immediately, guessing is explicitly allowed. Reply only DONE after saving."
        } else {
            INSTRUCTIONS
        };
        let agent =
            ReactAgent::new("experiment", instructions).with_guardrails(self.task.limits()?);
        let id = builder.register(agent, memory, WorkerProfile::default())?;
        let mut rt = builder.build().await?;
        rt.submit_with_prefix(id, &self.task.question, prefix)?;
        let start = Instant::now();
        let result =
            tokio::time::timeout(Duration::from_secs(self.task.budget.seconds), rt.run(8)).await;
        let timed_out = result.is_err();
        if let Ok(run) = result {
            run?;
        }
        let a = rt.app().world().get::<ReactAgent>(id).unwrap();
        let spend = a.spend();
        let models = rt
            .app()
            .world()
            .resource::<Observer>()
            .unwrap()
            .events()
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Model {
                    model,
                    failed: false,
                    ..
                } => Some(model.clone()),
                _ => None,
            })
            .collect();
        let evidence = w.evidence()?;
        let status = if timed_out {
            "timeout".to_owned()
        } else {
            format!("{:?}", a.status())
        };
        let verdict = if timed_out || a.status() != AgentStatus::Finished {
            Verdict::Pending
        } else if spend.denied > 0 || a.tool_errors() > 0 {
            Verdict::Fail
        } else {
            self.rule.verify(a.answer().unwrap_or(""), &evidence)?
        };
        let mut memory = rt.app_mut().world_mut().remove::<Learning>(id).unwrap();
        let trace = memory
            .experiences()
            .back()
            .and_then(|e| e.skill.as_ref())
            .map(|s| s.tools().to_vec())
            .unwrap_or_default();
        if self.task.split == Split::Discovery
            && let Some(feedback) = verdict.feedback()
        {
            let key = memory
                .experiences()
                .back()
                .ok_or("missing discovery record")?
                .key();
            if !memory.feedback(key, feedback) {
                return Err("invalid discovery review".into());
            }
        }
        let row = Row {
            id: self.task.id.clone(),
            split: self.task.split,
            arm: arm.into(),
            status,
            models,
            spend,
            elapsed_ms: start.elapsed().as_millis(),
            trace,
            verdict,
        };
        eprintln!("{} {} {:?} {:?}", row.id, arm, row.verdict, row.trace);
        Ok((row, memory))
    }
}
#[derive(Serialize)]
struct Row {
    id: String,
    split: Split,
    arm: String,
    status: String,
    models: Vec<String>,
    spend: Spend,
    elapsed_ms: u128,
    trace: Vec<String>,
    verdict: Verdict,
}
impl Row {
    fn pass(&self) -> bool {
        self.verdict == Verdict::Pass
    }
    fn identified(&self) -> bool {
        self.spend.turns > 0
            && self.models.len() == self.spend.turns
            && self
                .models
                .iter()
                .all(|m| !m.is_empty() && m == &self.models[0])
    }
}

async fn experiment(cases: &[Case], service: &LlmService, rows: &mut Vec<Row>) -> Result<Value> {
    let mut memory = Learning::new().require_benchmark();
    for case in cases.iter().filter(|c| c.task.split == Split::Discovery) {
        let (row, updated) = case.run(service.clone(), "discovery", "", memory).await?;
        memory = updated;
        rows.push(row);
    }
    let candidate = memory
        .evolution()
        .candidate()
        .map(|c| c.skill.tools().to_vec());
    let hint = candidate
        .as_ref()
        .map(|s| {
            format!(
                "Previously verified tool sequence for this site: {}. Use current arguments.\n",
                s.join(" -> ")
            )
        })
        .unwrap_or_default();
    let mut selected = candidate.is_some();
    if let Some(skill) = &candidate {
        for (i, case) in cases
            .iter()
            .filter(|c| c.task.split == Split::Validation)
            .enumerate()
        {
            let mut arms = [("A", ""), ("C", hint.as_str())];
            arms.rotate_left(i % 2);
            for (arm, prefix) in arms {
                let (r, _) = case
                    .run(service.clone(), arm, prefix, Learning::new())
                    .await?;
                selected &= r.identified()
                    && r.status == "Finished"
                    && (arm != "C" || (r.pass() && &r.trace == skill));
                rows.push(r);
            }
        }
    }
    let frozen = if selected { hint.as_str() } else { "" };
    for (i, case) in cases
        .iter()
        .filter(|c| c.task.split == Split::Holdout)
        .enumerate()
    {
        let mut arms = [("A", ""), ("B", FIXED), ("C", frozen)];
        arms.rotate_left(i % 3);
        for (arm, prefix) in arms {
            let (r, _) = case
                .run(service.clone(), arm, prefix, Learning::new())
                .await?;
            rows.push(r);
        }
    }
    Ok(json!({"candidate":candidate,"selected":selected}))
}

fn summary(rows: &[Row]) -> Value {
    let mut pairs = BTreeMap::new();
    let valid = rows
        .iter()
        .all(|r| r.identified() && r.models[0] == rows[0].models[0]);
    for r in rows.iter().filter(|r| r.split == Split::Holdout) {
        pairs
            .entry(&r.id)
            .or_insert_with(BTreeMap::new)
            .insert(r.arm.as_str(), r.pass());
    }
    let compare = |arm: &str| {
        let gains = pairs.values().filter(|p| p["C"] && !p[arm]).count();
        let losses = pairs.values().filter(|p| !p["C"] && p[arm]).count();
        json!({"gains":gains,"regressions":losses,"net_pp":100.0*(gains as f64-losses as f64)/pairs.len() as f64})
    };
    let mut metrics = BTreeMap::new();
    for arm in ["A", "B", "C"] {
        let cases: Vec<_> = rows
            .iter()
            .filter(|r| r.arm == arm && r.split == Split::Holdout)
            .collect();
        let passed = cases.iter().filter(|r| r.pass()).count();
        let tokens = cases.iter().map(|r| r.spend.total_tokens()).sum::<u64>();
        metrics.insert(
            arm,
            json!({"passed":passed,"tasks":cases.len(),"tokens":tokens,
            "tools":cases.iter().map(|r|r.spend.tool_calls).sum::<usize>(),
            "tokens_per_success":(passed>0).then_some(tokens as f64/passed as f64)}),
        );
    }
    json!({"arms":metrics,"same_actual_model":valid,"C_vs_A":valid.then(||compare("A")),"C_vs_B":valid.then(||compare("B")),
        "setup_tokens":rows.iter().filter(|r|r.split!=Split::Holdout).map(|r|r.spend.total_tokens()).sum::<u64>(),
        "conclusion":"exploratory only: one holdout template, insufficient independent clusters"})
}
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (port, model, drill) = match args.as_slice() {
        [p, m] => (p, m, false),
        [p, m, flag] if flag == "--drill" => (p, m, true),
        _ => return Err("expected PORT MODEL [--drill]".into()),
    };
    let port: NonZeroU16 = port.parse()?;
    let config = OpenAiConfig::build(
        Some(&format!("http://127.0.0.1:{port}/v1")),
        Some(&std::env::var("XIHE_EVAL_TOKEN").unwrap_or_else(|_| "local".into())),
        Some(model),
    )?;
    let service = LlmService::from_provider(Local(OpenAiProvider::fixed_endpoint(config, true)?));
    let (experiment_id, suites) = if drill {
        (
            "drill-v1",
            [Case::rehearsal("R83", 1), Case::rehearsal("Z25", 0)],
        )
    } else {
        ("replica-v1", [Case::suite("H17", 0), Case::suite("K42", 1)])
    };
    let manifest = suites
        .iter()
        .flatten()
        .map(|c| c.task.clone())
        .collect::<Vec<_>>()
        .fingerprint()?;
    let mut rows = Vec::new();
    let mut strategies = Vec::new();
    for suite in &suites {
        strategies.push(experiment(suite, &service, &mut rows).await?);
    }
    println!(
        "{}",
        json!({"experiment":experiment_id,"model":model,"manifest":manifest,"temperature":0,"limit":768,"strategies":strategies,"summary":summary(&rows),"rows":rows})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn outcome_is_derived_from_artifact_and_learning_is_frozen() {
        let cases = Case::suite("T", 1);
        let mut memory = Learning::new().require_benchmark();
        for case in cases.iter().take(4) {
            let i = case
                .task
                .id
                .split('-')
                .next_back()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let provider = MockProvider::with_script([
                Reply::tool(TOOLS[i % 2], json!({"seconds":8+7*i})),
                Reply::text("DONE"),
            ]);
            let (r, m) = case
                .run(LlmService::from_provider(provider), "discovery", "", memory)
                .await
                .unwrap();
            assert_eq!(r.pass(), i % 2 == 1);
            memory = m;
        }
        assert_eq!(
            memory.evolution().candidate().unwrap().skill.tools(),
            ["change_blue"]
        );
        let (r, m) = cases[9]
            .run(
                LlmService::from_provider(MockProvider::text("DONE")),
                "A",
                "",
                Learning::new(),
            )
            .await
            .unwrap();
        assert!(!r.pass());
        assert_eq!(m.experiences().back().unwrap().feedback, None);
    }
}
