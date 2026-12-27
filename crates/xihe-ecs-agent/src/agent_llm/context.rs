//! Budget-aware compression of complete chat turns and tool outputs.
use super::{ChatMessage, GenerationRequest, LlmError, Role};
use serde_json::json;

/// Prompt cost and cumulative reductions for one generation window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptUsage {
    /// Estimated tokens after fitting.
    pub estimated: usize,
    /// Available input tokens after reserving output.
    pub budget: usize,
    /// Number of complete historical exchanges removed.
    pub removed: usize,
    /// Number of shortened messages.
    pub compacted: usize,
}

/// The prefix is system + complete past Q/A pairs. The current question and
/// every assistant/tool association are mandatory, including on overflow retry.
#[derive(Default)]
pub struct PromptWindow {
    pairs: usize,
    removed: usize,
    compacted: usize,
}

/// Conservative token estimate including framing and multilingual overhead.
pub trait PromptEstimate {
    /// Estimate the total prompt cost.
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

impl PromptEstimate for ChatMessage {
    fn estimate(&self) -> usize {
        self.tokens() + overhead(self)
    }
}

impl PromptEstimate for GenerationRequest {
    fn estimate(&self) -> usize {
        // The shared estimator uses UTF-8 bytes / 4. Allow extra room for
        // multilingual text, message framing and provider-specific tool schemas.
        self.estimated_prompt_tokens()
            + 32
            + self.tools.len() * 12
            + self.messages.iter().map(overhead).sum::<usize>()
    }
}

impl PromptWindow {
    /// Track the first `pairs` user/assistant exchanges following the system message.
    /// Include exchanges already omitted by the host in `removed`.
    pub fn new(pairs: usize, removed: usize) -> Self {
        Self {
            pairs,
            removed,
            compacted: 0,
        }
    }

    fn excerpt(text: &str, bytes: usize) -> String {
        let mut start = bytes / 2;
        let mut end = text.len() - start;
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        while !text.is_char_boundary(end) {
            end += 1;
        }
        format!("{}\n…〔已省略中段〕…\n{}", &text[..start], &text[end..])
    }

    /// Reduce only optional context. Reject malformed history or an oversized
    /// mandatory prompt. On overflow retry, require a strictly smaller prompt.
    pub fn fit(
        &mut self,
        request: &mut GenerationRequest,
        budget: usize,
        retry: bool,
    ) -> Result<PromptUsage, String> {
        let end = self.pairs.saturating_mul(2).saturating_add(1);
        if !matches!(request.messages.first(), Some(m) if m.role == Role::System)
            || end >= request.messages.len()
            || request.messages[1..end]
                .as_chunks::<2>()
                .0
                .iter()
                .any(|pair| {
                    pair[0].role != Role::User
                        || pair[1].role != Role::Assistant
                        || pair
                            .iter()
                            .any(|m| !m.tool_calls.is_empty() || m.tool_call_id.is_some())
                })
        {
            return Err("历史上下文必须由完整的问答组成".into());
        }
        let mut estimate = request.estimate();
        let before = estimate;
        let mut drop_pairs = 0;
        for pair in request.messages[1..end].as_chunks_mut::<2>().0 {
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
        Ok(PromptUsage {
            estimated: estimate,
            budget,
            removed: self.removed,
            compacted: self.compacted,
        })
    }

    /// Identify provider errors that justify one smaller prompt retry.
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

#[test]
fn invalid_prefix_cannot_remove_the_active_question() {
    let mut request = GenerationRequest::new("test")
        .with_system("policy")
        .with_user("question");
    let saved = request.messages.clone();
    for count in [1, usize::MAX] {
        assert!(
            PromptWindow::new(count, 0)
                .fit(&mut request, 10, false)
                .is_err()
        );
        assert_eq!(request.messages, saved);
    }
}
