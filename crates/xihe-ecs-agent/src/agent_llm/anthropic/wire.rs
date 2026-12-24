//! Stateless mapping between Xihe turns and Messages API content blocks.
use super::{AnthropicConfig, VERSION};
use crate::agent_llm::{
    FinishReason, GenerationParams, GenerationRequest, GenerationResponse, LlmError, Role,
    TokenUsage, ToolCall, ToolChoice,
};
use serde_json::{Value, json};
use std::collections::HashSet;

pub(super) fn encode(
    request: &GenerationRequest,
    config: &AnthropicConfig,
    stream: bool,
) -> Result<Value, LlmError> {
    let model = if request.model.is_empty() {
        &config.model
    } else {
        &request.model
    };
    let mut system = Vec::new();
    let mut messages = Vec::new();
    let mut pending = HashSet::new();
    let mut results = Vec::new();
    for message in &request.messages {
        if message.role == Role::System {
            if !message.content.is_empty() {
                system.push(message.content.as_str());
            }
            continue;
        }
        // All results of a parallel tool round belong in the next single user message.
        if message.role == Role::Tool {
            let id = message
                .tool_call_id
                .as_deref()
                .ok_or_else(|| LlmError::config("missing tool result id"))?;
            if !pending.remove(id) {
                return Err(LlmError::config("tool result without matching tool_use"));
            }
            results.push(json!({"type":"tool_result","tool_use_id":id,"content":message.content}));
            if pending.is_empty() {
                messages.push(json!({"role":"user","content":results}));
                results.clear();
            }
            continue;
        }
        if !pending.is_empty() {
            return Err(LlmError::config("missing tool results"));
        }
        let mut blocks = Vec::new();
        if !message.content.is_empty() {
            blocks.push(json!({"type":"text","text":message.content}));
        }
        for call in &message.tool_calls {
            if message.role != Role::Assistant
                || call.id.is_empty()
                || !pending.insert(call.id.as_str())
                || !call.arguments.is_object()
            {
                return Err(LlmError::config("invalid assistant tool_use block"));
            }
            blocks.push(
                json!({"type":"tool_use","id":call.id,"name":call.name,"input":call.arguments}),
            );
        }
        if !blocks.is_empty() {
            messages.push(json!({"role":message.role,"content":blocks}));
        }
    }
    if !pending.is_empty() || messages.is_empty() {
        return Err(LlmError::config("expected complete conversation"));
    }
    let params = &request.params;
    let mut body = json!({"model":model,"max_tokens":params.max_output_tokens.unwrap_or(config.max_tokens),"stream":stream,"messages":messages});
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if !params.stop.is_empty() {
        body["stop_sequences"] = json!(params.stop);
    }
    // Recent versions reject sampling overrides, including a default temperature.
    if config.version == VERSION {
        if let Some(p) = params.top_p {
            body["top_p"] = json!(p);
        } else if params.temperature != GenerationParams::default().temperature {
            body["temperature"] = json!(params.temperature);
        }
    }
    if config.prompt_cache {
        body["cache_control"] = json!({"type":"ephemeral"});
    }
    if !request.tools.is_empty() {
        body["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name":t.name, "description":t.description, "input_schema":t.parameters
                    })
                })
                .collect(),
        );
        body["tool_choice"] = match &request.tool_choice {
            ToolChoice::Auto => json!({"type":"auto"}),
            ToolChoice::None => json!({"type":"none"}),
            ToolChoice::Required => json!({"type":"any"}),
            ToolChoice::Only(name) if request.tools.iter().any(|t| &t.name == name) => {
                json!({"type":"tool","name":name})
            }
            ToolChoice::Only(_) => return Err(LlmError::config("unknown required tool")),
        };
    } else if matches!(
        request.tool_choice,
        ToolChoice::Required | ToolChoice::Only(_)
    ) {
        return Err(LlmError::config("tool choice requires tools"));
    }
    if let Some(extra) = params.extensions.as_object() {
        for (name, value) in extra {
            if matches!(
                name.as_str(),
                "model" | "stream" | "system" | "messages" | "tools" | "tool_choice" | "max_tokens"
            ) {
                return Err(LlmError::config(
                    "cannot override core Messages fields via extensions",
                ));
            }
            body[name] = value.clone();
        }
    }
    Ok(body)
}

#[derive(Default)]
pub(super) struct Usage {
    counts: [u64; 4],
}
impl Usage {
    // message_delta reports cumulative output and may omit the initial input counts.
    pub fn update(&mut self, usage: &Value) -> Result<(), LlmError> {
        for (count, key) in self.counts.iter_mut().zip([
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
            "output_tokens",
        ]) {
            if !usage[key].is_null() {
                *count = usage[key]
                    .as_u64()
                    .ok_or_else(|| LlmError::decode("invalid Anthropic usage"))?;
            }
        }
        Ok(())
    }

    pub fn total(&self) -> Result<TokenUsage, LlmError> {
        let [input, write, read, output] = self.counts;
        let total = self
            .counts
            .iter()
            .try_fold(0u64, |a, b| a.checked_add(*b))
            .ok_or_else(|| LlmError::decode("invalid Anthropic token count"))?;
        Ok(TokenUsage {
            prompt_tokens: input + write + read,
            completion_tokens: output,
            total_tokens: total,
        })
    }
}

pub(super) fn required<'a>(value: &'a Value, name: &str) -> Result<&'a str, LlmError> {
    value[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LlmError::decode(format!("missing {name}")))
}

pub(super) fn tool(block: &Value) -> Result<ToolCall, LlmError> {
    if !block["input"].is_object() {
        return Err(LlmError::decode("expected an object for tool input"));
    }
    Ok(ToolCall::new(
        required(block, "id")?,
        required(block, "name")?,
        block["input"].clone(),
    ))
}

pub(super) fn reason(value: &Value) -> Result<FinishReason, LlmError> {
    Ok(match required(value, "stop_reason")? {
        "end_turn" | "stop_sequence" => FinishReason::Stop,
        "tool_use" => FinishReason::ToolCalls,
        "max_tokens" | "model_context_window_exceeded" => FinishReason::Length,
        "refusal" => FinishReason::ContentFilter,
        _ => return Err(LlmError::decode("unsupported Anthropic stop reason")),
    })
}

pub(super) fn check_calls(reason: FinishReason, calls: &[ToolCall]) -> Result<(), LlmError> {
    let mut ids = HashSet::new();
    if (reason == FinishReason::ToolCalls) == calls.is_empty()
        || calls.iter().any(|c| !ids.insert(&c.id))
    {
        return Err(LlmError::decode(
            "inconsistent or incomplete Anthropic tool calls",
        ));
    }
    Ok(())
}

pub(super) fn api_error(event: &Value) -> LlmError {
    let status = match event["error"]["type"].as_str() {
        Some("authentication_error" | "permission_error") => 401,
        Some("rate_limit_error") => 429,
        Some("overloaded_error") => 529,
        Some("api_error") => 500,
        Some("not_found_error") => 404,
        _ => 400,
    };
    super::error_from_status(status, "Anthropic message error".into(), None)
}

pub(super) fn decode(value: Value) -> Result<GenerationResponse, LlmError> {
    if value["type"] == "error" {
        return Err(api_error(&value));
    }
    let mut usage = Usage::default();
    usage.update(&value["usage"])?;
    let finish = reason(&value)?;
    let mut response = GenerationResponse {
        model: required(&value, "model")?.into(),
        usage: usage.total()?,
        finish_reason: Some(finish),
        ..Default::default()
    };
    for block in value["content"]
        .as_array()
        .ok_or_else(|| LlmError::decode("missing Anthropic content"))?
    {
        match required(block, "type")? {
            "text" => response.content.push_str(
                block["text"]
                    .as_str()
                    .ok_or_else(|| LlmError::decode("missing text"))?,
            ),
            "tool_use" => response.tool_calls.push(tool(block)?),
            // Internal reasoning and opaque future blocks are not user-visible text.
            _ => {}
        }
    }
    check_calls(finish, &response.tool_calls)?;
    response.raw = Some(value);
    Ok(response)
}
