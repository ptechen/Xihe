//! Budget-aware compression of complete chat turns and tool outputs.
use super::{ChatMessage, GenerationRequest, LlmError, Role, ToolCall};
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

/// A message the host may shorten once optional history has been exhausted.
pub struct PromptCandidate<'a> {
    /// The current user message or a tool result. Preserve the user's task.
    pub message: &'a ChatMessage,
    /// The matching call in this batch, if known.
    pub call: Option<&'a ToolCall>,
    /// Results of the latest batch have not yet been seen by the model.
    pub latest: bool,
    /// Remaining token allowance for this message, including framing.
    pub budget: usize,
}

impl PromptCandidate<'_> {
    /// Default reduction for large tool results. Never excerpt a user message.
    pub fn excerpt(&self) -> Option<String> {
        let m = self.message;
        (m.role == Role::Tool && m.content.len() > 768).then(|| {
            json!({"excerpt":PromptWindow::excerpt(&m.content, 384),"truncated":true}).to_string()
        })
    }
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
        self.fit_with_compaction(request, budget, retry, |part| Ok(part.excerpt()))
    }

    /// Allow the host to replace attached evidence or tool results with a
    /// reference or a smaller page. Return `None` to keep a message intact.
    pub fn fit_with_compaction(
        &mut self,
        request: &mut GenerationRequest,
        budget: usize,
        retry: bool,
        mut compact: impl FnMut(PromptCandidate<'_>) -> Result<Option<String>, String>,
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
        // Match within a single batch. Providers can reuse call IDs in later rounds.
        let current = 1 + self.pairs * 2;
        let last_batch = request
            .messages
            .iter()
            .rposition(|m| m.role == Role::Assistant);
        let mut calls = &[][..];
        for (index, m) in request.messages.iter_mut().enumerate().skip(current) {
            if !retry && estimate <= budget {
                break;
            }
            if m.role == Role::Assistant {
                calls = &m.tool_calls;
                continue;
            }
            if m.role == Role::Tool || (index == current && m.role == Role::User) {
                let cost = m.estimate();
                let available = budget.saturating_sub(estimate - cost);
                let Some(content) = compact(PromptCandidate {
                    message: m,
                    call: calls
                        .iter()
                        .find(|call| Some(&call.id) == m.tool_call_id.as_ref()),
                    latest: last_batch.is_some_and(|last| index > last),
                    budget: if retry {
                        available.min(cost * 3 / 4)
                    } else {
                        available
                    },
                })?
                else {
                    continue;
                };
                m.content = content;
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
fn mandatory_results_do_not_block_compaction_of_other_calls_with_the_same_id() {
    let mut request = GenerationRequest::new("test")
        .with_system("policy")
        .with_user("task");
    for name in ["delegate", "lookup"] {
        request.messages.push(
            ChatMessage::assistant("").with_tool_calls(vec![ToolCall::new("0", name, json!({}))]),
        );
        request.messages.push(ChatMessage::tool_result(
            "0",
            json!({"value":"a".repeat(2048)}),
        ));
    }
    let saved = request.messages[3].clone();
    let budget = request.estimate() - 200;
    let usage = PromptWindow::default()
        .fit_with_compaction(&mut request, budget, false, |part| {
            if let Some(call) = part.call {
                assert_eq!(part.latest, call.name == "lookup");
                if call.name == "lookup" {
                    return Ok(part.excerpt());
                }
            }
            Ok(None)
        })
        .unwrap();
    assert_eq!(usage.compacted, 1);
    assert_eq!(request.messages[3], saved);
    assert!(request.messages[5].content.contains("truncated"));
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
