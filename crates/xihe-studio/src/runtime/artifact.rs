//! The model sees metadata only. Grants originate from host-recorded outputs
//! or explicit handoffs, never from JSON returned by a tool or another model.
use super::{mcp::Invocation, *};
use crate::{
    artifacts::{ArtifactStorage, Store},
    extensions::AgentTool,
};
use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use serde::Deserialize;
use std::io::{self, Read};
use uuid::Uuid;
use xihe_ecs_agent::agent_llm::{PromptEstimate, ToolCall, ToolDescriptor};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    List,
    Publish {
        path: String,
        root: Option<String>,
    },
    Read {
        id: String,
        #[serde(default)]
        offset: u64,
    },
    Save {
        id: String,
        path: String,
    },
    Share {
        id: String,
    },
}

pub(super) trait ArtifactTools {
    fn register_artifacts(&mut self, files: bool);
}

impl ArtifactTools for Toolbox {
    fn register_artifacts(&mut self, files: bool) {
        let mut actions = vec!["list", "read", "share"];
        if files {
            actions.extend(["publish", "save"]);
        }
        let mut tool = ToolDescriptor::new("artifact",
            "list 列出本分支可用产物。read 按字节偏移分页读取文本或 JSON。share 把收到的产物交还上级。previous.result_ref 仅授予读取权限。不要在消息中传输二进制。")
            .with_argument("action", json!({"type":"string","enum":actions}), true)
            .with_string_arg("id","已获授权的产物 ID",false)
            .with_argument("offset",json!({"type":"integer","minimum":0}),false);
        if files {
            tool.description.push_str(
                "publish 发布工作区媒体。save 将授权产物复制到自己 workspace/ 的新文件。",
            );
            tool = tool
                .with_string_arg("path", "相对路径，默认仅限 workspace/ 内", false)
                .with_string_arg(
                    "root",
                    "仅 publish 可选，用 dir:1 等已授权目录交接外部工具生成的媒体",
                    false,
                );
        }
        while self.descriptors.iter().any(|d| d.name == tool.name) {
            tool.name.insert_str(0, "xihe_");
        }
        self.agent_tools
            .insert(tool.name.clone(), AgentTool::Artifact);
        self.descriptors.push(tool);
    }
}

pub(super) enum Reply {
    Inline(String),
    Stored(Artifact),
}

/// A newly requested page must stay contiguous. Measure the serialized result
/// (including JSON escapes) and advance by the UTF-8 bytes actually delivered.
pub(super) fn fit_page(call: &ToolCall, content: &str, budget: usize) -> Result<Option<String>> {
    let page: Value = serde_json::from_str(content).map_err(|e| e.to_string())?;
    let Some(text) = page["text"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let offset = call.arguments["offset"].as_u64().unwrap_or_default();
    let prefix = |end: usize| {
        let end = text.floor_char_boundary(end);
        ChatMessage::tool_result(
            &call.id,
            json!({
                "id":page["id"], "text":&text[..end], "next_offset":offset + end as u64
            }),
        )
    };
    // Leave at least one complete character while later results in the same
    // batch still have a chance to shrink. The window checks the final total.
    let mut low = text.ceil_char_boundary(1);
    let mut high = text.len() - 1;
    if low > high {
        return Ok(None);
    }
    while low < high {
        let middle = (low + high).div_ceil(2);
        if prefix(middle).estimate() <= budget {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    Ok(Some(prefix(low).content))
}

// Dropping an async job does not cancel spawn_blocking. Stop the next read
// and let the staging file clean itself up if the branch goes away.
struct Transfer<R> {
    input: R,
    active: std::sync::Weak<()>,
}

impl<R: Read> Read for Transfer<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.active.strong_count() == 0 {
            return Err(io::Error::other("产物传输已取消"));
        }
        self.input.read(buf)
    }
}

impl Job {
    fn stored_result(&self, item: &Artifact) -> Result<Value> {
        let (_, mut file) = self
            .store
            .as_ref()
            .ok_or("产物存储不可用")?
            .open(&item.id)?;
        if item.mime == "application/json" {
            return serde_json::from_reader(file).map_err(|e| e.to_string());
        }
        let mut body = String::new();
        file.read_to_string(&mut body).map_err(|e| e.to_string())?;
        Ok(Value::String(body))
    }

    pub(super) fn inline_result(&self, output: &mut Value, item: &Artifact) -> Result<()> {
        let field = if item.mime == "application/json" {
            "result"
        } else {
            "reply"
        };
        output
            .as_object_mut()
            .ok_or("无效的协作结果")?
            .remove("result_ref");
        output[field] = self.stored_result(item)?;
        Ok(())
    }

    // Sequential reviewers have no tools. Give them actual evidence or fail
    // the review rather than asking them to approve an unread reference.
    pub(super) fn review_evidence(&self, source: &Consultation) -> Result<Value> {
        if let Some(item) = &source.result_ref {
            return self.stored_result(item);
        }
        Ok(source.result().unwrap_or_else(|| json!(source.reply)))
    }

    fn record_artifact(&self, item: &Artifact) {
        let mut turn = self.tool_log.turn.lock().unwrap();
        let items = match self.tool_log.branch {
            Some(index) => &mut turn.consulted[index].artifacts,
            None => &mut turn.artifacts,
        };
        if !items.iter().any(|a| a.id == item.id) {
            items.push(item.clone());
        }
    }

    fn visible_artifacts(&self) -> Vec<Artifact> {
        let turn = self.tool_log.turn.lock().unwrap();
        let own = match self.tool_log.branch {
            Some(index) => &turn.consulted[index].artifacts,
            None => &turn.artifacts,
        };
        let reports = turn
            .consulted
            .iter()
            .filter(|b| b.parent == self.tool_log.branch && b.status == BranchStatus::Completed)
            .flat_map(|b| b.artifacts.iter().chain(&b.result_ref));
        let mut seen = std::collections::HashSet::new();
        self.inputs
            .iter()
            .chain(own)
            .chain(reports)
            .filter(|item| seen.insert(&item.id))
            .cloned()
            .collect()
    }

    pub(super) fn granted(&self, id: &str) -> Result<Artifact> {
        self.visible_artifacts()
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| "当前分支未获授权使用此产物".into())
    }

    pub(super) async fn invoke_artifact(&self, call: &ToolCall) -> Result<Value> {
        if !self.allow_artifacts
            || self.mode == PermissionMode::Plan
            || self.agent.scene != Scene::Standard
        {
            return Err("本轮未启用产物工具".into());
        }
        let store = self.store.clone().ok_or("产物存储不可用")?;
        let action =
            serde_json::from_value(call.arguments.clone()).map_err(|_| "请核对产物操作与参数")?;
        let lifetime = Arc::new(());
        let active = Arc::downgrade(&lifetime);
        match action {
            Action::List => Ok(json!({"artifacts":self.visible_artifacts()})),
            Action::Share { id } => {
                let item = self.granted(&id)?;
                self.record_artifact(&item);
                Ok(json!({"artifact":item}))
            }
            Action::Read { id, offset } => {
                if self.previous_result.as_ref().is_none_or(|a| a.id != id) {
                    self.granted(&id)?;
                }
                tokio::task::spawn_blocking(move || store.text(&id, offset))
                    .await
                    .map_err(|e| e.to_string())?
            }
            Action::Publish { path, root } => {
                let files = self
                    .file_tools
                    .as_ref()
                    .ok_or("未授权工作空间文件")?
                    .artifact_files(root.as_deref())?;
                let item = tokio::task::spawn_blocking(move || {
                    let name = path.rsplit('/').next().unwrap_or_default();
                    if Store::media_extension(Store::mime(name)).is_none() {
                        return Err("请指定受支持的图片、音频或视频文件".to_string());
                    }
                    let source = files.artifact_source(&path).map_err(|e| e.to_string())?;
                    store.put(
                        name,
                        Transfer {
                            input: source,
                            active,
                        },
                    )
                })
                .await
                .map_err(|e| e.to_string())??;
                self.record_artifact(&item);
                Ok(json!({"artifact":item}))
            }
            Action::Save { id, path } => {
                let item = self.granted(&id)?;
                if Store::mime(&path) != item.mime {
                    return Err("保存文件的扩展名必须与产物类型一致".into());
                }
                let files = self
                    .file_tools
                    .as_ref()
                    .ok_or("未授权工作空间文件")?
                    .artifact_files(None)?;
                tokio::task::spawn_blocking(move || {
                    let (_, data) = store.open(&id)?;
                    let size = files
                        .save_artifact(
                            &path,
                            Transfer {
                                input: data,
                                active,
                            },
                        )
                        .map_err(|e| e.to_string())?;
                    Ok(json!({"id":id,"path":path,"size":size}))
                })
                .await
                .map_err(|e| e.to_string())?
            }
        }
    }

    /// Keep the entire validated result, including text that used to be truncated.
    pub(super) fn branch_reply(&self, peer: &Advisor, reply: String) -> Result<Reply> {
        let (name, text) = match &peer.output_schema {
            Some(schema) => ("result.json", schema.validate(&reply)?),
            None => ("result.txt", reply),
        };
        if self.artifact_reader
            && text.len() > 64 * 1024
            && let Some(store) = &self.store
        {
            return store.put(name, text.as_bytes()).map(Reply::Stored);
        }
        Ok(Reply::Inline(text))
    }

    pub(super) fn compact_output(&mut self, value: Value) -> Result<Value> {
        if self.store.is_none() {
            if value.to_string().len() > 96_000 {
                return Err("工具输出超过 96 KB".into());
            }
            return Ok(value);
        }
        // Calls without a reader need the actual payload. The request's
        // context window checks whether it will fit.
        if !self.artifact_reader {
            return Ok(value);
        }
        let encoded = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        if encoded.len() <= 96_000 {
            return Ok(value);
        }
        self.store_output(&value, &encoded)
    }

    pub(super) fn store_output(&mut self, value: &Value, encoded: &[u8]) -> Result<Value> {
        let store = self.store.as_ref().ok_or("产物存储不可用")?;
        let failed = value.get("error").is_some() || value["isError"] == true;
        let (name, bytes) = match value.as_str() {
            Some(text) => ("output.txt", text.as_bytes()),
            None => ("output.json", encoded),
        };
        let item = store.put(name, bytes)?;
        if self.tool_log.branch.is_some() {
            // An intermediate tool response belongs to this job only. An
            // explicit share is required to add it to the branch's deliveries.
            self.inputs.push(item.clone());
        } else {
            self.record_artifact(&item);
        }
        Ok(
            json!({"isError":failed,"result_ref":item,"hint":"完整结果已保存。用 artifact 的 read 操作分页读取，或通过 artifact_ids 交给同伴。"}),
        )
    }

    pub(super) fn output(&mut self, result: Result<Value>) -> Invocation {
        Invocation::executed(result.and_then(|value| self.compact_output(value)))
    }

    pub(super) fn extract_media(&self, value: &mut Value) {
        let Some(store) = &self.store else {
            use crate::extensions::CollectMedia;
            self.progress.lock().unwrap().media.collect_media(value);
            return;
        };
        let mut items = vec![];
        store.extract(value, &mut items);
        for item in &items {
            self.record_artifact(item);
        }
    }
}

impl Store {
    // Parse only explicit media blocks. Never fetch a URL or resolve a local
    // path supplied by a plugin, an MCP server or a model.
    fn extract(&self, value: &mut Value, items: &mut Vec<Artifact>) {
        match value {
            Value::Object(fields) => {
                if let Some((mime, key, encoded)) = crate::extensions::take_media(fields) {
                    if let Some(ext) = Self::media_extension(&mime) {
                        let input = DecoderReader::new(encoded.as_bytes(), &STANDARD);
                        let name = format!("media-{}.{}", Uuid::new_v4(), ext);
                        match self.put(&name, input) {
                            Ok(item) => {
                                fields.insert("artifact".into(), json!(item));
                                items.push(item);
                            }
                            Err(_) => {
                                // Preserve text and other deliveries in a mixed response.
                                fields.insert(
                                    key.into(),
                                    json!("媒体解码或保存失败，已跳过二进制数据"),
                                );
                            }
                        }
                    } else {
                        fields.insert(key.into(), json!("不支持的媒体类型，已跳过二进制数据"));
                    }
                }
                for child in fields.values_mut() {
                    self.extract(child, items);
                }
            }
            Value::Array(values) => {
                for child in values {
                    self.extract(child, items);
                }
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::io::Read;

    #[test]
    fn only_binary_fields_are_replaced_in_mixed_plugin_output() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), "one");
        let data = json!([
            {"mimeType":"text/plain","data":"plain text data"},
            {"mimeType":"application/json","data":"{\"count\":4}"}
        ]);
        let mut output = json!({
            "details":data,
            "screenshot":{"mimeType":"image/jpeg","data":"AQ=="},
            "unsupported":{"type":"audio","mimeType":"audio/unknown","data":"Ag=="},
            "resource":{"mimeType":"application/octet-stream","blob":"Aw=="},
            "structuredContent":{"mimeType":"application/octet-stream","data":"AAECAwQFBg=="}
        });
        let mut items = Vec::new();
        store.extract(&mut output, &mut items);
        assert_eq!(output["details"], data);
        assert_eq!(items.len(), 1);
        assert_eq!(output["screenshot"]["artifact"]["id"], items[0].id);
        assert!(!output.to_string().contains("=="));
    }

    #[test]
    fn invalid_media_does_not_discard_text_or_other_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), "one");
        let mut output = json!({"content":[
            {"mimeType":"image/png","data":"AQ=="},
            {"mimeType":"audio/wav","data":"!invalid"},
            {"type":"text","text":"useful"},
            {"mimeType":"video/mp4","blob":"Ag=="}
        ]});
        let mut items = Vec::new();
        store.extract(&mut output, &mut items);
        assert_eq!(items.len(), 2);
        assert_eq!(output["content"][0]["artifact"]["id"], items[0].id);
        assert_eq!(output["content"][3]["artifact"]["id"], items[1].id);
        assert_eq!(output["content"][2]["text"], "useful");
        assert!(
            output["content"][1]["data"]
                .as_str()
                .unwrap()
                .contains("失败")
        );
        assert!(!output.to_string().contains("!invalid"));
        assert!(!output.to_string().contains("=="));
    }

    #[test]
    fn media_is_extracted_without_legacy_count_or_aggregate_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), "one");
        let raw = vec![37; 66000];
        let encoded = STANDARD.encode(&raw);
        let mut blocks = json!([{"type":"resource_link","uri":"file:///untrusted.mp4"}]);
        for i in 0..12 {
            let mime = ["image/jpeg", "audio/wav", "video/mp4"][i % 3];
            blocks
                .as_array_mut()
                .unwrap()
                .push(json!({"mimeType":mime,"blob":encoded}));
        }
        let mut items = Vec::new();
        store.extract(&mut blocks, &mut items);
        assert_eq!(items.len(), 12);
        assert!(blocks.to_string().len() < 8000);
        assert_eq!(blocks[0]["uri"], "file:///untrusted.mp4");
        for item in items {
            let (_, mut file) = store.open(&item.id).unwrap();
            let mut actual = Vec::new();
            file.read_to_end(&mut actual).unwrap();
            assert_eq!(actual, raw);
            assert!(Store::new(dir.path(), "two").open(&item.id).is_err());
        }
    }
}
