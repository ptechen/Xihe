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

#[derive(Default)]
pub(crate) struct Toolbox {
    pub prompt: String,
    pub descriptors: Vec<ToolDescriptor>,
    pub(super) extras: connections::ExtraTools,
    handlers: HashMap<String, usize>,
    hosts: Vec<Host>,
    roots: HashMap<String, PathBuf>,
}

impl Toolbox {
    pub async fn load(
        market: &Market,
        addons: &[(Addon, Value)],
        agent: &str,
        text: &str,
    ) -> Result<Self> {
        let mut tools = Self::default();
        for (addon, config) in addons {
            let package = market.package(&addon.id)?;
            if !package.missing.is_empty() {
                return Err(format!(
                    "{} 缺少 {}",
                    package.id,
                    package.missing.join("、")
                ));
            }
            for skill in package.skills {
                let direct = text.split_whitespace().next() == Some(&format!("/{}", skill.name));
                if (skill.manual && !direct) || !skill.missing.is_empty() {
                    continue;
                }
                let name = skill.name;
                if tools.roots.insert(name.clone(), skill.root).is_some() {
                    return Err(format!("技能名称重复，{name}"));
                }
                tools.prompt.push_str(&format!("\n\n技能 /{name}（{}）。仅在适用时使用。可用 read_skill_file 读取本技能附带的文本资料。\n{}",skill.description,skill.instructions.replace("{baseDir}",".")));
                if tools.prompt.len() > 96000 {
                    return Err("启用的技能正文过长，请停用部分技能".into());
                }
            }
            if package.entries.is_empty() {
                continue;
            }
            let host = Host {
                node: market
                    .node
                    .clone()
                    .ok_or("工具插件需要 Node.js 24 或更高版本")?,
                dir: market.root.join("packages").join(&addon.id),
                options: json!({"id":package.id,"config":config,"entries":package.entries,"agent":agent,"sdk":market.sdk()}),
            };
            let descriptors: Vec<ToolDescriptor> = serde_json::from_value(host.call(None).await?)
                .map_err(|_| "无法读取插件工具定义")?;
            if descriptors.is_empty() && addon.skills.is_empty() {
                return Err(format!("{} 没有注册可用的 Agent 工具", package.id));
            }
            for tool in descriptors {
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
        if !tools.roots.is_empty() {
            tools.descriptors.push(
                ToolDescriptor::new(
                    "read_skill_file",
                    "按技能名和相对路径读取附带的文本参考资料",
                )
                .with_string_arg("skill", "技能名", true)
                .with_string_arg("path", "相对路径", true),
            );
        }
        Ok(tools)
    }
    pub async fn execute(&self, call: &ToolCall) -> Result<Value> {
        if call.name == "read_skill_file" {
            let name = call.arguments["skill"].as_str().ok_or("缺少技能名")?;
            let root = self.roots.get(name).ok_or("当前智能体未启用此技能")?;
            let file = call.arguments["path"].as_str().ok_or("缺少相对路径")?;
            if Path::new(file).is_absolute()
                || file.split('/').any(|s| s.starts_with('.') && s != ".")
            {
                return Err("仅可读取技能内的公开资料".into());
            }
            let path = inside(root, file)?;
            let meta = fs::metadata(&path).map_err(|_| "文件不存在")?;
            if !meta.is_file() || meta.len() > 65536 {
                return Err("参考文件过大或不是文本文件".into());
            }
            return fs::read_to_string(path)
                .map(Value::String)
                .map_err(|_| "无法读取参考文件".into());
        }
        if let Some(outcome) = self.extras.invoke(call).await {
            return outcome;
        }
        let index = self.handlers.get(&call.name).ok_or("工具未启用")?;
        self.hosts[*index].call(Some(call)).await
    }
}
