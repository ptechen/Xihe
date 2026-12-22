//! 可选的进程内单实体控制。服务地址和模型只能由启动进程的宿主设置。
use serde::Deserialize;
use serde_json::{Value, json};
use xihe_ecs_agent::{
    AgentRuntime, AgentStatus, EchoTool, Entity, Feedback, Guardrails, Learning, LlmService,
    MockProvider, ReactAgent, ToolRegistry, WorkerProfile,
};

pub(super) struct Live {
    rt: tokio::runtime::Runtime,
    runtime: AgentRuntime,
    service: LlmService,
    id: Entity,
    sequence: u64,
    #[cfg(feature = "persist")]
    session_db: Option<String>,
    #[cfg(feature = "persist")]
    session_scope: String,
    limit: Option<std::num::NonZeroU32>,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Submit {
        question: String,
        #[serde(default)]
        prefix: String,
    },
    Run {
        frames: u64,
    },
    Status,
    #[cfg(feature = "persist")]
    Save {
        slot: String,
    },
    #[cfg(feature = "persist")]
    Restore {
        slot: String,
        sequence: u64,
    },
    Cancel {
        task: u64,
    },
    Feedback {
        task: u64,
        accepted: bool,
    },
    Rollback,
    Reset,
}
impl Live {
    pub(super) fn descriptor(&self) -> Value {
        let descriptor = json!({"name":"xihe_runtime","description":"Control the isolated agent of this stdio session. Submit a question, run 1-32 frames, query status, cancel or review by task number, roll back a strategy or reset the session. Only the host-selected model and echo tool are available.",
        "inputSchema":{"type":"object","properties":{"action":{"enum":["submit","run","status","cancel","feedback","rollback","reset"]},"question":{"type":"string","minLength":1,"maxLength":8192},"prefix":{"type":"string","maxLength":8191,"description":"Optional user message prefix for this task only. Combined with the question, at most 8192 characters."},"frames":{"type":"integer","minimum":1,"maximum":32},"task":{"type":"integer","minimum":1},"accepted":{"type":"boolean"}},"required":["action"],"additionalProperties":false}});
        #[cfg(feature = "persist")]
        if self.session_db.is_some() {
            let mut descriptor = descriptor;
            let props = &mut descriptor["inputSchema"]["properties"];
            props["action"]["enum"]
                .as_array_mut()
                .unwrap()
                .extend([json!("save"), json!("restore")]);
            props["slot"] = json!({"type":"string","pattern":"^[a-f0-9]{32}$"});
            props["sequence"] = json!({"type":"integer","minimum":0});
            return descriptor;
        }
        descriptor
    }
}
async fn create(
    service: LlmService,
    limit: Option<std::num::NonZeroU32>,
) -> Result<(AgentRuntime, Entity), String> {
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    let mut b = AgentRuntime::configure(service, tools);
    let guard = Guardrails::new()
        .with_turns(6)
        .with_tool_calls(4)
        .with_token_budget(16384)
        .with_time_limit(std::time::Duration::from_secs(60))
        .allow_tools(["echo"]);
    let mut agent = ReactAgent::new("session", "Answer the user concisely.").with_guardrails(guard);
    if let Some(n) = limit {
        agent = agent.with_output_limit(n);
    }
    let id = b
        .register(agent, Learning::new(), WorkerProfile::default())
        .map_err(|e| e.to_string())?;
    Ok((b.build().await.map_err(|e| e.to_string())?, id))
}
impl Live {
    pub(super) fn from_args() -> Result<Option<Self>, String> {
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        #[cfg(feature = "persist")]
        let (args, session_db) = match args.as_slice() {
            [rest @ .., flag, path]
                if !rest.is_empty() && flag == "--session-db" && !path.is_empty() =>
            {
                (rest.to_vec(), Some(path.clone()))
            }
            _ => (args, None),
        };
        let (args, limit) = match args.as_slice() {
            [rest @ .., flag, n]
                if flag == "--max-output-tokens"
                    && (matches!(rest, [mode] if mode == "--online")
                        || matches!(rest, [mode, _, _] if mode == "--local")) =>
            {
                let n = n
                    .parse::<std::num::NonZeroU32>()
                    .map_err(|_| "invalid output budget")?;
                (rest, Some(n))
            }
            _ => (args.as_slice(), None),
        };
        #[cfg(all(feature = "persist", feature = "openai"))]
        let mut session_scope = String::new();
        #[cfg(all(feature = "persist", not(feature = "openai")))]
        let session_scope = String::new();
        let service = match args {
            [] => return Ok(None),
            [flag] if flag == "--runtime-demo" => {
                LlmService::from_provider(MockProvider::echo("ok"))
            }
            #[cfg(feature = "openai")]
            [flag] if flag == "--online" => {
                use xihe_ecs_agent::agent_llm::{OpenAiConfig, OpenAiProvider};
                let config = OpenAiConfig::from_env().map_err(|_| "invalid online model config")?;
                let url = reqwest::Url::parse(&config.base_url).map_err(|_| "invalid endpoint")?;
                if url.scheme() != "https"
                    || url.host().is_none()
                    || url.port() == Some(0)
                    || config.base_url.contains(['@', '?', '#', '\\'])
                    || config
                        .base_url
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace())
                    || !super::valid(&config.model)
                {
                    return Err("expected a fixed HTTPS base URL and model".into());
                }
                #[cfg(feature = "persist")]
                {
                    use sha2::{Digest, Sha256};
                    let digest = Sha256::digest(format!("{}\0{}", config.base_url, config.model));
                    session_scope = format!("online-{digest:x}-");
                }
                let ca = std::env::var_os("XIHE_ONLINE_CA_FILE")
                    .map(std::fs::read)
                    .transpose()
                    .map_err(|_| "unreadable root certificate")?;
                LlmService::from_provider(
                    OpenAiProvider::fixed_endpoint_with_ca(config, false, ca.as_deref())
                        .map_err(|_| "invalid endpoint")?,
                )
            }
            #[cfg(feature = "openai")]
            [flag, port, model] if flag == "--local" && super::valid(model) => {
                use xihe_ecs_agent::agent_llm::{OpenAiConfig, OpenAiProvider};
                let port = port
                    .parse::<std::num::NonZeroU16>()
                    .map_err(|_| "invalid port")?;
                let url = format!("http://127.0.0.1:{port}/v1");
                let token = std::env::var("XIHE_LOCAL_TOKEN").unwrap_or_else(|_| "local".into());
                let config = OpenAiConfig::build(Some(&url), Some(&token), Some(model))
                    .map_err(|_| "invalid local model config")?;
                LlmService::from_provider(
                    OpenAiProvider::fixed_endpoint(config, true).map_err(|_| "invalid endpoint")?,
                )
            }
            _ => {
                return Err(
                    "expected --runtime-demo, --local PORT MODEL or --online (openai feature)"
                        .into(),
                );
            }
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (runtime, id) = rt.block_on(create(service.clone(), limit))?;
        Ok(Some(Self {
            rt,
            runtime,
            service,
            id,
            sequence: 0,
            #[cfg(feature = "persist")]
            session_db,
            #[cfg(feature = "persist")]
            session_scope,
            limit,
        }))
    }
    pub(super) fn call(&mut self, args: Value) -> Result<Value, String> {
        let action: Action = serde_json::from_value(args).map_err(|_| "invalid runtime action")?;
        let id = self.id;
        match action {
            Action::Submit { question, prefix }
                if question.chars().count() + prefix.chars().count() <= 8192 =>
            {
                let next = self
                    .sequence
                    .checked_add(1)
                    .ok_or("task sequence exhausted")?;
                self.runtime
                    .submit_with_prefix(id, &question, &prefix)
                    .map_err(|e| e.to_string())?;
                self.sequence = next;
            }
            Action::Run { frames } if (1..=32).contains(&frames) => {
                self.rt
                    .block_on(self.runtime.run(frames))
                    .map_err(|_| "run failed")?;
            }
            Action::Cancel { task } if task == self.sequence && self.runtime.cancel(id) => {
                self.rt
                    .block_on(self.runtime.run(1))
                    .map_err(|_| "cancel failed")?;
            }
            Action::Feedback { task, accepted }
                if task == self.sequence && self.status() == AgentStatus::Finished =>
            {
                let key = self
                    .learning()
                    .experiences()
                    .back()
                    .ok_or("no reviewable answer")?
                    .key();
                if !self.runtime.review(
                    id,
                    key,
                    if accepted {
                        Feedback::Accepted
                    } else {
                        Feedback::Rejected
                    },
                ) {
                    return Err("invalid or repeated feedback".into());
                }
            }
            Action::Rollback if self.runtime.rollback(id) => {}
            Action::Reset => {
                (self.runtime, self.id) =
                    self.rt.block_on(create(self.service.clone(), self.limit))?;
            }
            #[cfg(feature = "persist")]
            Action::Save { slot }
                if !self.status().is_open() || self.status() == AgentStatus::Idle =>
            {
                let checkpoint = self.checkpoint(&slot, self.sequence)?;
                self.rt
                    .block_on(checkpoint.save(self.runtime.app().world()))
                    .map_err(|_| "save failed")?;
                return Ok(json!({"sequence":self.sequence}));
            }
            #[cfg(feature = "persist")]
            Action::Restore { slot, sequence }
                if self.sequence == 0 && self.status() == AgentStatus::Idle =>
            {
                let checkpoint = self.checkpoint(&slot, sequence)?;
                let mut tools = ToolRegistry::new();
                tools.register(EchoTool);
                let mut runtime = self
                    .rt
                    .block_on(AgentRuntime::configure(self.service.clone(), tools).build())
                    .map_err(|_| "build failed")?;
                let ids = self
                    .rt
                    .block_on(checkpoint.restore(runtime.app_mut().world_mut()))
                    .map_err(|_| "restore failed")?;
                let restored = *ids.get("session").ok_or("invalid snapshot")?;
                if ids.len() != 1 || runtime.app().world().get::<Learning>(restored).is_none() {
                    return Err("invalid session".into());
                }
                self.runtime = runtime;
                self.id = restored;
                self.sequence = sequence;
            }
            Action::Status => {}
            _ => return Err("invalid task, state or limits".into()),
        }
        let l = self.learning();
        let a = self
            .runtime
            .app()
            .world()
            .get::<ReactAgent>(self.id)
            .unwrap();
        let clean = a.status() == AgentStatus::Finished
            && l.experiences()
                .back()
                .is_some_and(|e| e.finished && e.tool_errors == 0 && e.spend.denied == 0);
        Ok(json!({
            "clean":clean, "task":(a.status()!=AgentStatus::Idle).then_some(self.sequence),
            "status":a.status().as_str(), "answer":a.answer(), "learning":l.stats(),
            "revision":l.evolution().revision(),
            "candidate":l.evolution().candidate().map(|c|c.skill.tools()),
            "strategy":l.evolution().active().map(|s|s.skill.tools()),
            "usage":{"input_tokens":a.spend().input_tokens,"output_tokens":a.spend().output_tokens,
                     "turns":a.spend().turns}
        }))
    }
    #[cfg(feature = "persist")]
    fn checkpoint(
        &self,
        slot: &str,
        sequence: u64,
    ) -> Result<xihe_ecs_agent::SqliteCheckpoint, String> {
        let path = self
            .session_db
            .as_ref()
            .ok_or("session persistence disabled")?;
        if slot.len() != 32
            || !slot
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("invalid session slot".into());
        }
        xihe_ecs_agent::SqliteCheckpoint::open(
            path,
            format!(
                "mcp-{}{slot}-{sequence}-{:?}",
                self.session_scope, self.limit
            ),
        )
        .map_err(|_| "session storage unavailable".into())
    }
    fn status(&self) -> AgentStatus {
        self.runtime
            .app()
            .world()
            .get::<ReactAgent>(self.id)
            .unwrap()
            .status()
    }
    fn learning(&self) -> &Learning {
        self.runtime.app().world().get::<Learning>(self.id).unwrap()
    }
}
