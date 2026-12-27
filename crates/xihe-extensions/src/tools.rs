use super::*;
use serde_json::json;
use std::{collections::HashMap, process::Stdio};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xihe_ecs_agent::agent_llm::{ToolCall, ToolDescriptor};

struct Host {
    node: PathBuf,
    dir: PathBuf,
    options: Value,
}
impl Host {
    async fn call(&self, call: Option<&ToolCall>) -> Result<Value> {
        let mut input = self.options.clone();
        input["call"] = json!(call);
        let sdk = self.options["sdk"].as_str().map(Path::new);
        let mut child = Command::new("/usr/bin/sandbox-exec")
            .args(self.node.isolated(&self.dir, sdk)?)
            .env_clear()
            .current_dir(&self.dir)
            .env("HOME", &self.dir)
            .args(["--input-type=module", "--eval", include_str!("host.mjs")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "无法启动 Node.js 插件进程")?;
        let run = async {
            let mut stdin = child.stdin.take().ok_or("插件输入通道不可用")?;
            stdin
                .write_all(input.to_string().as_bytes())
                .await
                .map_err(|_| "无法向插件发送参数")?;
            drop(stdin);
            let mut payload = vec![];
            child
                .stdout
                .take()
                .ok_or("插件输出通道不可用")?
                .take(512 * 1024)
                .read_to_end(&mut payload)
                .await
                .map_err(|_| "插件结果读取失败")?;
            if payload.len() >= 512 * 1024 {
                return Err("插件输出超过 512 KB".into());
            }
            let v: Value = serde_json::from_slice(&payload)
                .map_err(|_| "无法载入插件，请检查 Node.js 版本与插件依赖")?;
            if let Some(error) = v["error"].as_str() {
                return Err(error.to_owned());
            }
            Ok(v["data"].clone())
        };
        tokio::time::timeout(Duration::from_secs(30), run)
            .await
            .map_err(|_| "插件执行超时")?
    }
}

#[derive(Clone, Copy)]
/// Host-provided collaboration operations, separate from package tools.
pub enum AgentTool {
    /// Host-managed file exchange using scoped IDs.
    Artifact,
    /// List accessible collaborators.
    List,
    /// Invite a collaborator.
    Delegate,
}

#[derive(Default)]
/// Tools bound to one execution, including the currently visible definitions.
pub struct Toolbox {
    /// Tools advertised to the model for this step.
    pub descriptors: Vec<ToolDescriptor>,
    // Registered model-facing names to built-ins. Plugins may already own e.g. "read".
    /// Registered name to built-in file operation.
    pub local_tools: HashMap<String, String>,
    /// Registered name to host collaboration operation.
    pub agent_tools: HashMap<String, AgentTool>,
    pub(super) extras: connections::ExtraTools,
    handlers: HashMap<String, usize>,
    hosts: Vec<Host>,
    pub(super) readers: xihe_ecs_agent::ToolRegistry,
    pub(super) scripts: HashMap<String, skills::FixedScript>,
}

/// Check that a proposed tool call matches the current inventory before requesting approval.
pub trait ToolSelection {
    /// Verify the advertised name and agreement between raw and parsed arguments.
    /// The host must still check permissions, grants and user approval.
    fn accepts_call(&self, call: &ToolCall) -> bool;
}

impl ToolSelection for Toolbox {
    fn accepts_call(&self, call: &ToolCall) -> bool {
        self.descriptors.iter().any(|t| t.name == call.name)
            && call.raw_arguments.as_ref().is_none_or(|raw| {
                serde_json::from_str::<Value>(raw).ok().as_ref() == Some(&call.arguments)
            })
    }
}

impl Toolbox {
    /// Load trusted package entry points and reject duplicate tool names.
    pub async fn load(market: &Market, addons: &[(Addon, Value)], agent: &str) -> Result<Self> {
        let mut tools = Self::default();
        for (addon, config) in addons {
            if !addon.executable
                || !addon.missing.is_empty()
                || (addon.restricted && addon.tools.is_empty())
            {
                continue;
            }
            let package = market.verified_plugin(addon)?;
            if package.entries.is_empty() {
                continue;
            }
            let host = Host {
                node: market
                    .node
                    .clone()
                    .ok_or("工具插件需要 Node.js 24 或更高版本")?,
                dir: market.root.join("packages").join(addon.version_id()),
                options: json!({"id":package.id,"config":config,"entries":package.entries,"agent":agent,"sdk":market.sdk()}),
            };
            let descriptors: Vec<ToolDescriptor> = serde_json::from_value(host.call(None).await?)
                .map_err(|_| "无法读取插件工具定义")?;
            if descriptors.is_empty() && addon.skills.is_empty() {
                return Err(format!("{} 没有注册可用的 Agent 工具", package.id));
            }
            for tool in descriptors {
                if addon.restricted && !addon.tools.contains(&tool.name) {
                    continue;
                }
                if tool.name == "read_skill_file"
                    || tools
                        .handlers
                        .insert(tool.name.clone(), tools.hosts.len())
                        .is_some()
                {
                    return Err(format!("工具名重复，{}", tool.name));
                }
                tools.descriptors.push(tool);
            }
            tools.hosts.push(host);
        }
        Ok(tools)
    }
    /// Dispatch an enabled tool after rejecting operations requiring explicit approval.
    pub async fn execute(&self, call: &ToolCall) -> Result<Value> {
        if self.scripts.contains_key(&call.name) {
            return Err("技能脚本需要单次审批".into());
        }
        if self.route(&call.name).is_some_and(|r| !r.automatic) {
            return Err("此 MCP 调用需要本次审批".into());
        }
        self.execute_approved(call).await
    }

    /// Dispatch an enabled tool after the host has verified the operation and obtained any required approval.
    pub async fn execute_approved(&self, call: &ToolCall) -> Result<Value> {
        if !self.accepts_call(call) {
            return Err("本轮未授权此工具".into());
        }
        if call.name == "read_skill_file" {
            let ctx = xihe_ecs_agent::ToolContext::new(xihe_ecs_agent::Entity::from_raw(0, 1));
            let result = self
                .readers
                .execute(&ctx, call)
                .await
                .map_err(|e| e.to_string())?;
            return if result.ok {
                Ok(result.payload)
            } else {
                Err(result.text)
            };
        }
        if let Some(script) = self.scripts.get(&call.name) {
            return Self::run_script(script, call).await;
        }
        if let Some(outcome) = self.extras.invoke(call).await {
            return outcome;
        }
        let index = self.handlers.get(&call.name).ok_or("工具未启用")?;
        self.hosts[*index].call(Some(call)).await
    }
}

#[test]
fn proposed_call_must_match_both_the_inventory_and_the_raw_payload() {
    let mut tools = Toolbox::default();
    let mut call = ToolCall::new("id", "echo", json!({"text":"hello"}));
    assert!(!tools.accepts_call(&call));
    tools.descriptors.push(ToolDescriptor::new("echo", "echo"));
    assert!(tools.accepts_call(&call));
    call.raw_arguments = Some(r#"{ "text": "hello" }"#.into());
    assert!(tools.accepts_call(&call));
    call.raw_arguments = Some("{}".into());
    assert!(!tools.accepts_call(&call));
    call.raw_arguments = Some("{".into());
    assert!(!tools.accepts_call(&call));
    call.raw_arguments = None;
    assert!(tools.accepts_call(&call));
}
