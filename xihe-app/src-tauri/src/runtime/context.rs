use super::*;
use xihe_ecs_agent::agent_llm::{LlmError, Role};

/// The prefix is system + complete past Q/A pairs. The current question and
/// every assistant/tool association are mandatory, including on overflow retry.
#[derive(Default)]
pub(super) struct Window {
    pairs: usize,
    removed: usize,
    compacted: usize,
}

trait Estimate {
    fn estimate(&self) -> usize;
}

fn overhead(message: &ChatMessage) -> usize {
    message
        .content
        .bytes()
        .filter(|b| !b.is_ascii())
        .count()
        .div_ceil(6)
        + message.tool_call_id.as_ref().map_or(0, |id| id.len())
        + 4
}

impl Estimate for ChatMessage {
    fn estimate(&self) -> usize {
        self.tokens() + overhead(self)
    }
}

impl Estimate for GenerationRequest {
    fn estimate(&self) -> usize {
        // The shared estimator uses UTF-8 bytes / 4. Allow extra room for
        // multilingual text, message framing and provider-specific tool schemas.
        self.estimated_prompt_tokens()
            + 32
            + self.tools.len() * 12
            + self.messages.iter().map(overhead).sum::<usize>()
    }
}

/// Snapshot just the usable text while the room is locked. Older turns may
/// carry large media attachments that should never enter the model job.
#[derive(Default)]
pub(crate) struct History {
    messages: Vec<ChatMessage>,
    removed: usize,
}

impl History {
    pub fn select(model: &Model, history: &[Turn]) -> Self {
        let mut selected = Self::default();
        let mut bytes = 0;
        for t in history.iter().rev().filter(|t| {
            t.error.is_empty()
                && t.model == model.id
                && !matches!(
                    t.trace.first(),
                    Some(RunEvent::Started {
                        scene: Scene::Isolated,
                        ..
                    })
                )
        }) {
            if bytes >= model.window() as usize * 4 {
                selected.removed += 1;
                continue;
            }
            bytes += t.question.len() + t.answer.len() + 8;
            selected.messages.push(ChatMessage::assistant(&t.answer));
            selected.messages.push(ChatMessage::user(&t.question));
        }
        selected.messages.reverse();
        selected
    }

    pub(super) fn attach(&self, request: &mut GenerationRequest) -> Window {
        request.messages.extend_from_slice(&self.messages);
        Window {
            pairs: self.messages.len() / 2,
            removed: self.removed,
            compacted: 0,
        }
    }
}

impl Window {
    fn excerpt(text: &str, bytes: usize) -> String {
        let start = text.floor_char_boundary(bytes / 2);
        let end = text.ceil_char_boundary(text.len() - bytes / 2);
        format!("{}\n…〔已省略中段〕…\n{}", &text[..start], &text[end..])
    }

    pub fn fit(
        &mut self,
        request: &mut GenerationRequest,
        model: &Model,
        retry: bool,
    ) -> Result<RunEvent> {
        let budget = model.window().saturating_sub(model.reserve()) as usize;
        if model.output_tokens > 0 || model.context_tokens > 0 {
            request.params.max_output_tokens = Some(model.reserve());
        }
        let mut estimate = request.estimate();
        let before = estimate;
        let mut drop_pairs = 0;
        for pair in request.messages[1..1 + self.pairs * 2]
            .as_chunks_mut::<2>()
            .0
        {
            if !retry && estimate <= budget {
                break;
            }
            for message in pair.iter_mut() {
                if !retry && message.content.len() > 800 {
                    let cost = message.estimate();
                    message.content = Self::excerpt(&message.content, 512);
                    estimate = estimate - cost + message.estimate();
                    self.compacted += 1;
                }
            }
            if !retry && estimate <= budget {
                break;
            }
            estimate = estimate.saturating_sub(pair.iter().map(ChatMessage::estimate).sum());
            drop_pairs += 1;
        }
        request.messages.drain(1..1 + drop_pairs * 2);
        self.pairs -= drop_pairs;
        self.removed += drop_pairs;
        estimate = request.estimate();
        // Compact only the content. Keep the tool result and its ID together.
        for m in &mut request.messages {
            if !retry && estimate <= budget {
                break;
            }
            if m.role == Role::Tool && m.content.len() > 768 {
                let cost = m.estimate();
                m.content =
                    json!({"excerpt":Self::excerpt(&m.content, 384),"truncated":true}).to_string();
                self.compacted += 1;
                estimate = estimate - cost + m.estimate();
            }
        }
        if estimate > budget || (retry && estimate >= before) {
            return Err(format!(
                "上下文不足，当前输入约 {estimate} token，可用 {budget}。请缩短资料或核对模型窗口。"
            ));
        }
        Ok(RunEvent::Request {
            estimated: estimate,
            budget,
            removed: self.removed,
            compacted: self.compacted,
        })
    }

    pub fn overflow(error: &LlmError) -> bool {
        let LlmError::Api {
            status: 400 | 413 | 422,
            message,
            ..
        } = error.root()
        else {
            return false;
        };
        let message = message.to_lowercase();
        [
            "context_length_exceeded",
            "maximum context length",
            "context window exceeded",
            "prompt is too long",
            "上下文长度超限",
        ]
        .iter()
        .any(|marker| message.contains(marker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xihe_ecs_agent::agent_llm::{ToolCall, ToolDescriptor};

    #[test]
    fn fits_multilingual_history_and_tool_results_without_splitting_calls() {
        let model = Model {
            id: "m".into(),
            context_tokens: 2048,
            output_tokens: 512,
            ..Default::default()
        };
        let mut request = GenerationRequest::new("test").with_system("system");
        let history = History::select(
            &model,
            &[
                Turn {
                    model: "other".into(),
                    answer: "foreign".into(),
                    ..Default::default()
                },
                Turn {
                    model: "m".into(),
                    answer: "failed".into(),
                    error: "timeout".into(),
                    ..Default::default()
                },
                Turn {
                    model: "m".into(),
                    question: "开头".into(),
                    answer: "中".repeat(2400) + "结尾",
                    ..Default::default()
                },
            ],
        );
        let mut window = history.attach(&mut request);
        request = request
            .with_user("preserve")
            .with_tool(ToolDescriptor::new("read", "read the notes"));
        let event = window.fit(&mut request, &model, false).unwrap();
        assert!(matches!(event, RunEvent::Request { compacted: 1, .. }));
        assert_eq!(request.messages.len(), 4);
        assert!(request.messages[2].content.ends_with("结尾"));
        assert_eq!(request.params.max_output_tokens, Some(512));
        request.messages.push(
            ChatMessage::assistant("").with_tool_calls(vec![ToolCall::new("t", "read", json!({}))]),
        );
        request
            .messages
            .push(ChatMessage::tool_result("t", json!("文".repeat(3000))));
        window.fit(&mut request, &model, false).unwrap();
        assert_eq!(request.messages.len(), 4);
        assert_eq!(request.messages[1].content, "preserve");
        assert_eq!(request.messages[2].tool_calls[0].id, "t");
        assert_eq!(request.messages[3].tool_call_id.as_deref(), Some("t"));
        assert!(request.messages[3].content.contains("truncated"));
        assert!(request.estimate() <= 1536);
    }

    #[test]
    fn mandatory_input_and_tool_definitions_cannot_be_silently_cut() {
        let model = Model {
            context_tokens: 1024,
            ..Default::default()
        };
        let mut request = GenerationRequest::new("m")
            .with_system("policy")
            .with_user("task")
            .with_tool(ToolDescriptor::new("lookup", "x".repeat(6000)));
        let saved = request.messages.clone();
        assert!(Window::default().fit(&mut request, &model, false).is_err());
        assert_eq!(request.messages, saved);
        assert!(Window::overflow(&LlmError::api(
            400,
            "context_length_exceeded"
        )));
        assert!(!Window::overflow(&LlmError::api(400, "invalid schema")));
        assert!(!Window::overflow(&LlmError::api(500, "prompt is too long")));
    }
}
