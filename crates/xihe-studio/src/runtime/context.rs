use super::*;
use xihe_ecs_agent::agent_llm::PromptWindow;

#[derive(Default)]
pub(super) struct Window(PromptWindow);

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
        Window(PromptWindow::new(self.messages.len() / 2, self.removed))
    }
}

impl Window {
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
        let usage = self.0.fit(request, budget, retry)?;
        Ok(RunEvent::Request {
            estimated: usage.estimated,
            budget: usage.budget,
            removed: usage.removed,
            compacted: usage.compacted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xihe_ecs_agent::agent_llm::{LlmError, PromptEstimate, ToolCall, ToolDescriptor};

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
        assert!(PromptWindow::overflow(&LlmError::api(
            400,
            "context_length_exceeded"
        )));
        assert!(!PromptWindow::overflow(&LlmError::api(
            400,
            "invalid schema"
        )));
        assert!(!PromptWindow::overflow(&LlmError::api(
            500,
            "prompt is too long"
        )));
    }
}
