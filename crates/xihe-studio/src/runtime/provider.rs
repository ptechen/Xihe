//! Streaming and buffered requests share overflow retries, budget charging and fallback rules.
use super::*;
use futures::StreamExt;
use xihe_ecs_agent::agent_llm::{
    ChatClient, GenerationResponse, LlmError, PromptWindow, StreamBox,
};

pub(super) struct ProviderRound {
    pub client: ChatClient,
    pub streaming: bool,
}

enum Reply {
    Complete(GenerationResponse),
    Stream(StreamBox),
}

impl ProviderRound {
    async fn send(&self, request: &GenerationRequest) -> std::result::Result<Reply, LlmError> {
        if self.streaming {
            self.client.stream(request).await.map(Reply::Stream)
        } else {
            self.client.generate(request).await.map(Reply::Complete)
        }
    }

    pub(super) async fn next(
        &self,
        job: &mut Job,
        steps: &mut Steps,
        tools: &Toolbox,
        window: &mut context::Window,
        request: &mut GenerationRequest,
        fallback: Option<&str>,
    ) -> Result<Option<GenerationResponse>> {
        job.prepare_request(steps, tools, window, request, false)?;
        let reply = match self.send(request).await {
            Err(error) if PromptWindow::overflow(&error) => {
                job.prepare_request(steps, tools, window, request, true)?;
                self.send(request).await.map_err(describe)?
            }
            Err(error) if error.is_retryable() => {
                let Some(text) = fallback else {
                    return Err(describe(error));
                };
                job.use_fallback(text).await?;
                return Ok(None);
            }
            result => result.map_err(describe)?,
        };
        // Once a stream has started never replay a partially consumed response.
        match reply {
            Reply::Complete(result) => Ok(Some(result)),
            Reply::Stream(stream) => job.collect_stream(stream, request).await.map(Some),
        }
    }
}

impl Job {
    fn prepare_request(
        &mut self,
        steps: &mut Steps,
        tools: &Toolbox,
        window: &mut context::Window,
        request: &mut GenerationRequest,
        retry: bool,
    ) -> Result<()> {
        if retry {
            self.trace(RunEvent::Overflow);
        }
        steps.budget.start_round(tools, request)?;
        let event = window.fit_for_job(self, tools, request, retry)?;
        self.trace(event);
        Ok(())
    }

    async fn use_fallback(&mut self, text: &str) -> Result<()> {
        let (model, key) = self.fallback.take().ok_or("备用模型不可用")?;
        let req = GenerationRequest::new(&model.name)
            .with_user(text)
            .with_max_tokens(model.reserve());
        let result = model.client(key)?.generate(&req).await.map_err(describe)?;
        check_finish(result.finish_reason, false)?;
        if result.content.trim().is_empty() || result.calls_tools() {
            return Err("备用模型未返回有效文本".into());
        }
        self.learning = None;
        self.trace(RunEvent::Response {
            input: result.usage.prompt_tokens,
            output: result.usage.completion_tokens,
        });
        let mut turn = self.progress.lock().unwrap();
        turn.model = model.id;
        turn.answer = result.content;
        turn.mcp_log
            .push(format!("已改用备用模型 · {}", model.name));
        Ok(())
    }

    async fn collect_stream(
        &self,
        mut stream: StreamBox,
        request: &GenerationRequest,
    ) -> Result<GenerationResponse> {
        let mut result = GenerationResponse::default();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(describe)?;
            if let Some(usage) = &chunk.usage {
                result.usage.accumulate(usage);
            }
            self.progress.lock().unwrap().answer.push_str(&chunk.text);
            result.content.push_str(&chunk.text);
            if !chunk.tool_calls.is_empty() && request.tools.is_empty() {
                return Err("纯文本对话收到意外的工具调用".into());
            }
            result.tool_calls.extend(chunk.tool_calls);
            check_finish(chunk.finish_reason, result.calls_tools())?;
            if let Some(reason) = chunk.finish_reason {
                result.finish_reason = Some(reason);
            }
        }
        if result.calls_tools() {
            self.progress.lock().unwrap().answer.clear();
        } else if result.content.trim().is_empty() {
            return Err("模型没有返回文本，请检查流式设置".into());
        }

        Ok(result)
    }
}
