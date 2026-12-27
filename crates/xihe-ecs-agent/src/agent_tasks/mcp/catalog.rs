use super::*;
use serde::{Deserialize, Serialize};

/// 授权范围。资源按 URI 精确绑定，提示模板按名称绑定。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum McpKind {
    /// tools/call
    #[default]
    Tool,
    /// resources/read
    Resource,
    /// prompts/get
    Prompt,
}

/// 发现的单个目录项。保留原始定义，用于重连时核对输出约束等元数据。
#[derive(Clone, Debug, PartialEq)]
pub struct McpItem {
    /// 远端方法。
    pub kind: McpKind,
    /// 资源名称使用 URI，其他项目沿用服务端名称。
    pub descriptor: ToolDescriptor,
    /// 完整的服务端定义。
    pub definition: Value,
}

impl McpItem {
    fn parse(kind: McpKind, d: &Value) -> io::Result<Self> {
        let key = if kind == McpKind::Resource {
            "uri"
        } else {
            "name"
        };
        let name = d[key]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 2048)
            .ok_or_else(|| invalid("missing MCP item name"))?;
        let description = d["description"]
            .as_str()
            .or_else(|| {
                (kind != McpKind::Tool)
                    .then(|| d["name"].as_str())
                    .flatten()
            })
            .unwrap_or("MCP tool");
        let mut descriptor = ToolDescriptor::new(name, description);
        match kind {
            McpKind::Tool => {
                if d["inputSchema"]["type"] != "object" {
                    return Err(invalid("invalid MCP tool schema"));
                }
                descriptor = descriptor.with_parameters(d["inputSchema"].clone());
            }
            McpKind::Prompt => {
                for arg in d["arguments"].as_array().into_iter().flatten() {
                    let key = arg["name"]
                        .as_str()
                        .ok_or_else(|| invalid("missing prompt argument name"))?;
                    descriptor = descriptor.with_string_arg(
                        key,
                        arg["description"].as_str().unwrap_or(key),
                        arg["required"] == true,
                    );
                }
            }
            McpKind::Resource => {}
        }
        Ok(Self {
            kind,
            descriptor,
            definition: d.clone(),
        })
    }

    pub(super) fn request(&self, args: &Value) -> io::Result<(&'static str, Value)> {
        let name = &self.descriptor.name;
        match self.kind {
            McpKind::Tool => Ok(("tools/call", json!({"name":name,"arguments":args}))),
            McpKind::Prompt => Ok(("prompts/get", json!({"name":name,"arguments":args}))),
            McpKind::Resource if args == &json!({}) => Ok(("resources/read", json!({"uri":name}))),
            _ => Err(invalid("unexpected resource arguments")),
        }
    }

    pub(super) fn outcome(&self, reply: Value) -> io::Result<ToolOutcome> {
        let blocks = match self.kind {
            McpKind::Tool => reply["content"].as_array().cloned().unwrap_or_default(),
            McpKind::Resource => reply["contents"]
                .as_array()
                .ok_or_else(|| invalid("missing resource contents"))?
                .iter()
                .map(|r| json!({"type":"resource","resource":r}))
                .collect(),
            McpKind::Prompt => reply["messages"]
                .as_array()
                .ok_or_else(|| invalid("missing prompt messages"))?
                .iter()
                .map(|m| m["content"].clone())
                .collect(),
        };
        let structured = reply.get("structuredContent");
        if reply.get("isError").is_some_and(|v| !v.is_boolean())
            || (blocks.is_empty() && structured.is_none() && !reply["content"].is_array())
            || (self.kind == McpKind::Tool && reply.get("content").is_some_and(|v| !v.is_array()))
        {
            return Err(invalid("invalid MCP result"));
        }
        let mut parts = Vec::new();
        let mut mixed = false;
        for block in &blocks {
            let label = match block["type"].as_str() {
                Some("text") => block["text"]
                    .as_str()
                    .ok_or_else(|| invalid("missing MCP text"))?
                    .to_owned(),
                Some("image" | "audio" | "video")
                    if block["data"].is_string() && block["mimeType"].is_string() =>
                {
                    format!("[{}]", block["mimeType"].as_str().unwrap())
                }
                Some("resource_link") if block["uri"].is_string() => {
                    format!("[{}]", block["uri"].as_str().unwrap())
                }
                Some("resource") if block["resource"].is_object() => block["resource"]["text"]
                    .as_str()
                    .or_else(|| block["resource"]["uri"].as_str())
                    .unwrap_or("[resource]")
                    .to_string(),
                _ => return Err(invalid("unsupported MCP content")),
            };
            mixed |= block["type"] != "text";
            parts.push(label);
        }
        let mut text = parts.join("\n");
        if text.is_empty()
            && let Some(value) = structured
        {
            text = value.to_string();
        }
        if reply["isError"] == true {
            return Ok(ToolOutcome::error(text));
        }
        let payload = match self.kind {
            McpKind::Resource | McpKind::Prompt => reply,
            McpKind::Tool if mixed => reply,
            _ => structured.cloned().unwrap_or_else(|| json!(text)),
        };
        Ok(ToolOutcome::ok(payload, text))
    }
}

impl Session {
    pub(super) async fn catalog(&mut self) -> io::Result<Catalog> {
        let mut catalog = Catalog::new();
        let mut bytes = 0;
        for (field, method, kind) in [
            ("tools", "tools/list", McpKind::Tool),
            ("resources", "resources/list", McpKind::Resource),
            ("prompts", "prompts/list", McpKind::Prompt),
        ] {
            if !self.capabilities[field].is_object() {
                continue;
            }
            let mut params = json!({});
            for page_index in 0..16 {
                let page = self.request(method, params).await?;
                bytes += page.to_string().len();
                if bytes > 4 * MAX {
                    return Err(invalid("MCP catalog too large"));
                }
                for d in page[field]
                    .as_array()
                    .ok_or_else(|| invalid("missing MCP list"))?
                {
                    let item = McpItem::parse(kind, d)?;
                    if self.version == MODERN
                        && kind == McpKind::Tool
                        && let Wire::Http(h) = &mut self.wire
                        && !h.accept_tool(&item.descriptor)
                    {
                        continue;
                    }
                    if catalog.len() >= 256
                        || catalog
                            .insert((kind, item.descriptor.name.clone()), item)
                            .is_some()
                    {
                        return Err(invalid("too many or duplicate MCP entries"));
                    }
                }
                if page["nextCursor"].is_null() {
                    break;
                }
                if page_index == 15 {
                    return Err(invalid("too many MCP pages"));
                }
                params = json!({"cursor":page["nextCursor"].as_str().ok_or_else(||invalid("invalid MCP cursor"))?});
            }
        }
        Ok(catalog)
    }
}
