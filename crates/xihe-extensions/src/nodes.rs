//! Only a user-selected SSH alias and a fixed remote command ever reach ssh.
//! Model data crosses the channel as a bounded JSON request on stdin.
use super::*;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xihe_ecs_agent::agent_llm::{ToolCall, ToolDescriptor};

#[derive(Default)]
pub(super) struct Nodes(Vec<String>);
impl Nodes {
    pub fn register(&mut self, aliases: &[String]) -> Result<ToolDescriptor> {
        if aliases.len() > 8
            || aliases.iter().any(|s| {
                s.is_empty()
                    || s.len() > 64
                    || s.starts_with('-')
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return Err("最多八个 SSH 别名，只能使用字母、数字、点、短横线和下划线".into());
        }
        self.0 = aliases.to_vec();
        Ok(ToolDescriptor::new("device_node","查询已配对设备状态、读取节点共享便笺，或把问题交给节点的本机模型。只发送必要内容。")
            .with_parameters(json!({"type":"object","properties":{
                "node":{"type":"string","enum":aliases},"action":{"type":"string","enum":["status","note","ask"]},
                "question":{"type":"string","maxLength":4000}
            },"required":["node","action"],"additionalProperties":false})))
    }
    pub(super) fn is_read(&self, call: &ToolCall) -> bool {
        matches!(call.arguments["action"].as_str(), Some("status" | "note"))
            && self.payload(call).is_ok()
    }

    fn payload<'a>(&self, call: &'a ToolCall) -> Result<(&'a str, String)> {
        let node = call.arguments["node"].as_str().ok_or("缺少设备")?;
        let action = call.arguments["action"].as_str().ok_or("缺少动作")?;
        let question = call.arguments["question"].as_str().unwrap_or("").trim();
        if !self.0.iter().any(|s| s == node)
            || !matches!(action, "status" | "note" | "ask")
            || (action == "ask" && (question.is_empty() || question.chars().count() > 4000))
        {
            return Err("设备或操作未经授权".into());
        }
        Ok((
            node,
            json!({"action":action,"question":if action=="ask"{question}else{""}}).to_string(),
        ))
    }
    pub async fn invoke(&self, call: &ToolCall) -> Result<Value> {
        let (alias, payload) = self.payload(call)?;
        let run = async {
            let mut child = Command::new("/usr/bin/ssh")
                .args([
                    "-T",
                    "-oBatchMode=yes",
                    "-oConnectTimeout=7",
                    "-oClearAllForwardings=yes",
                    "-oForwardAgent=no",
                    "-oForwardX11=no",
                    "-oStrictHostKeyChecking=yes",
                    "-oPermitLocalCommand=no",
                    "-oControlMaster=no",
                    "-oControlPath=none",
                    "--",
                    alias,
                    "python3 -I ~/.xihe/xihe-node.py",
                ])
                .env_clear()
                .env("HOME", env::var_os("HOME").unwrap_or_default())
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let mut input = child
                .stdin
                .take()
                .ok_or_else(|| std::io::Error::other("stdin"))?;
            input.write_all(payload.as_bytes()).await?;
            drop(input);
            let mut bytes = Vec::new();
            child
                .stdout
                .take()
                .ok_or_else(|| std::io::Error::other("stdout"))?
                .take(65537)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() > 65536 || !child.wait().await?.success() {
                return Err(std::io::Error::other("节点执行失败"));
            }
            serde_json::from_slice::<Value>(&bytes).map_err(std::io::Error::other)
        };
        let value = tokio::time::timeout(Duration::from_secs(70), run)
            .await
            .map_err(|_| "节点等待超时")?
            .map_err(|_| "请核对 SSH 主机密钥、免交互登录与节点脚本")?;
        if value.get("result").is_none() {
            return Err("节点拒绝请求或服务未配置".into());
        }
        Ok(json!({"node":alias,"untrusted_result":value["result"]}))
    }
}

#[test]
fn nodes_only_use_exact_aliases() {
    let mut nodes = Nodes::default();
    assert!(nodes.register(&["-oOption=test".into()]).is_err());
    nodes.register(&["phone".into()]).unwrap();
    for node in ["other", "phone test", "phone"] {
        let call = ToolCall::new(
            "1",
            "device_node",
            json!({"node":node,"action":"status","question":"private"}),
        );
        let result = nodes.payload(&call);
        assert_eq!(result.is_ok(), node == "phone");
        if let Ok((_, body)) = result {
            assert!(!body.contains("private"))
        }
    }
}
