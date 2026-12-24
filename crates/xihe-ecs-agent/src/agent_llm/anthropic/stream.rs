//! Incremental SSE framing and Messages event state. No background reader survives cancellation.
use super::{transport, wire};
use crate::agent_llm::{FinishReason, LlmError, StreamBox, StreamChunk, ToolCall};
use reqwest::Response;
use serde_json::Value;
use std::time::Duration;

const MAX_EVENT: usize = 1024 * 1024;

enum Block {
    Text,
    Tool { start: Value, json: String },
    Other,
}

#[derive(Default)]
struct Decoder {
    started: bool,
    index: u64,
    block: Option<Block>,
    calls: Vec<ToolCall>,
    usage: wire::Usage,
    finish: Option<FinishReason>,
}

impl Decoder {
    fn push(&mut self, event: Value) -> Result<Option<StreamChunk>, LlmError> {
        let invalid = || LlmError::decode("invalid Anthropic event sequence");
        let mut out = StreamChunk::default();
        let kind = wire::required(&event, "type")?;
        if kind.starts_with("content_block_")
            && (!self.started
                || self.finish.is_some()
                || event["index"].as_u64() != Some(self.index))
        {
            return Err(invalid());
        }
        match kind {
            "error" => return Err(wire::api_error(&event)),
            "message_start" => {
                if self.started {
                    return Err(invalid());
                }
                self.started = true;
                let message = &event["message"];
                self.usage.update(&message["usage"])?;
                out.model = Some(wire::required(message, "model")?.into());
            }
            "content_block_start" => {
                if self.block.is_some() {
                    return Err(invalid());
                }
                let start = &event["content_block"];
                self.block = Some(match wire::required(start, "type")? {
                    "text" => {
                        out.text = start["text"].as_str().unwrap_or_default().to_owned();
                        Block::Text
                    }
                    "tool_use" => Block::Tool {
                        start: start.clone(),
                        json: String::new(),
                    },
                    _ => Block::Other,
                });
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                let block = self.block.as_mut().ok_or_else(invalid)?;
                match (block, wire::required(delta, "type")?) {
                    (Block::Text, "text_delta") => {
                        out.text = delta["text"].as_str().ok_or_else(invalid)?.into()
                    }
                    (Block::Tool { json, .. }, "input_json_delta") => {
                        let part = delta["partial_json"].as_str().ok_or_else(invalid)?;
                        if part.len() + json.len() > MAX_EVENT {
                            return Err(LlmError::decode("Anthropic tool input too large"));
                        }
                        json.push_str(part);
                    }
                    (_, "input_json_delta" | "text_delta") => return Err(invalid()),
                    _ => {}
                }
            }
            "content_block_stop" => {
                if event["incomplete"] == true {
                    return Err(invalid());
                }
                if let Block::Tool { mut start, json } = self.block.take().ok_or_else(invalid)? {
                    if !json.is_empty() {
                        start["input"] = serde_json::from_str(&json).map_err(LlmError::decode)?;
                    }
                    self.calls.push(wire::tool(&start)?);
                }
                self.index += 1;
            }
            "message_delta" => {
                if !self.started || self.block.is_some() {
                    return Err(invalid());
                }
                self.usage.update(&event["usage"])?;
                if !event["delta"]["stop_reason"].is_null() {
                    if self.finish.is_some() {
                        return Err(invalid());
                    }
                    self.finish = Some(wire::reason(&event["delta"])?);
                }
            }
            "message_stop" => {
                let finish = self.finish.ok_or_else(invalid)?;
                // A partial tool input must never reach a runtime, even if the upstream
                // connection dies after one of several parallel blocks has completed.
                wire::check_calls(finish, &self.calls)?;
                out.finish_reason = Some(finish);
                out.usage = Some(self.usage.total()?);
                out.tool_calls = std::mem::take(&mut self.calls);
            }
            _ => return Ok(None),
        }
        Ok((out.is_last() || out.model.is_some() || !out.text.is_empty()).then_some(out))
    }
}

struct Reader {
    response: Response,
    timeout: Duration,
    pending: Vec<u8>,
    cursor: usize,
    data: Vec<u8>,
    decoder: Decoder,
    done: bool,
}

impl Reader {
    async fn next(&mut self) -> Result<Option<StreamChunk>, LlmError> {
        if self.done {
            return Ok(None);
        }
        loop {
            let bytes = &self.pending[self.cursor..];
            if let Some(pos) = bytes.iter().position(|b| *b == b'\n') {
                let line = bytes[..pos].strip_suffix(b"\r").unwrap_or(&bytes[..pos]);
                if let Some(data) = line.strip_prefix(b"data:") {
                    if data.len() + self.data.len() > MAX_EVENT {
                        return Err(LlmError::decode("Anthropic SSE event too large"));
                    }
                    self.data.extend_from_slice(data);
                    self.data.push(b'\n');
                }
                self.cursor += pos + 1;
                if line.is_empty() && !self.data.is_empty() {
                    let event = serde_json::from_slice(&self.data).map_err(LlmError::decode)?;
                    self.data.clear();
                    if let Some(chunk) = self.decoder.push(event)? {
                        self.done = chunk.is_last();
                        return Ok(Some(chunk));
                    }
                }
            } else {
                self.pending.drain(..self.cursor);
                self.cursor = 0;
                if self.pending.len() > MAX_EVENT {
                    return Err(LlmError::decode("Anthropic SSE line too large"));
                }
                let next = self
                    .response
                    .chunk()
                    .await
                    .map_err(|e| transport(e, self.timeout))?
                    .ok_or_else(|| {
                        LlmError::decode("Anthropic stream ended before message_stop")
                    })?;
                self.pending.extend_from_slice(&next);
            }
        }
    }
}

pub(super) fn messages(response: Response, timeout: Duration) -> StreamBox {
    let reader = Reader {
        response,
        timeout,
        pending: Vec::new(),
        cursor: 0,
        data: Vec::new(),
        decoder: Decoder::default(),
        done: false,
    };
    Box::pin(futures::stream::try_unfold(
        reader,
        |mut state| async move { Ok(state.next().await?.map(|chunk| (chunk, state))) },
    ))
}
