use super::*;
pub(super) fn model_name(request: &GenerationRequest, client: &ChatClient) -> String {
    if request.model.is_empty() {
        client.model().to_owned()
    } else {
        request.model.clone()
    }
}

impl Generation {
    /// 一次模型调用，加上它请求的工具轮。
    pub(super) async fn execute(
        mut self,
        permit: ModelPermit,
        progress: &mut Option<BatchProgress>,
    ) -> Outcome {
        let response = if let Some(call) = self.scripted.take() {
            Box::new(
                GenerationResponse::text("")
                    .with_model("xihe-workflow")
                    .with_tool_calls(vec![call]),
            )
        } else if let Some(sink) = &self.stream_sink {
            match self.client.stream(&self.request).await {
                Ok(mut stream) => {
                    let mut response = GenerationResponse {
                        model: model_name(&self.request, &self.client),
                        ..GenerationResponse::default()
                    };
                    while let Some(chunk) = stream.next().await {
                        match chunk {
                            Ok(chunk) => {
                                chunk.clone().append_to(&mut response);
                                if chunk.usage.is_some() {
                                    // 通道背压可能耗尽剩余时间。只保留已计费的用量，
                                    // 未完整转发的文本和工具调用不能进入对话或回放日志。
                                    let billed = GenerationResponse {
                                        model: response.model.clone(),
                                        usage: response.usage,
                                        ..GenerationResponse::default()
                                    };
                                    *progress = Some(BatchProgress::new(
                                        self.turn,
                                        Some(Box::new(billed)),
                                        0,
                                    ));
                                }
                                sink.send(chunk).await;
                            }
                            Err(error) => {
                                return Outcome::Failed {
                                    entity: self.entity,
                                    error: AgentError::provider(&error),
                                };
                            }
                        }
                    }
                    // 整轮由正常写回或后续工具批次负责记账。
                    *progress = None;
                    Box::new(response)
                }
                Err(error) => {
                    return Outcome::Failed {
                        entity: self.entity,
                        error: AgentError::provider(&error),
                    };
                }
            }
        } else {
            match self.client.generate(&self.request).await {
                Ok(response) => Box::new(response),
                Err(error) => {
                    return Outcome::Failed {
                        entity: self.entity,
                        error: AgentError::provider(&error),
                    };
                }
            }
        };
        drop(permit);
        let replay = crate::agent::ReplayProvider::source(self.client.provider().as_ref());
        let _recording = if let (None, Some(journal)) = (replay, &self.journal) {
            match journal.record_generation(
                &self.request,
                &response,
                self.entity,
                self.calls.task_id,
                self.guidance.take(),
            ) {
                Ok(recording) => recording,
                Err(error) => {
                    return Outcome::Failed {
                        entity: self.entity,
                        error,
                    };
                }
            }
        } else {
            None
        };
        // 截断的参数不能执行，只有用量可以进入账目。
        use crate::agent_llm::FinishReason;
        let failure = match response.finish_reason {
            Some(FinishReason::Length) => Some("model output truncated"),
            Some(FinishReason::ContentFilter) => Some("model output filtered"),
            Some(FinishReason::Aborted) => Some("model output aborted"),
            Some(FinishReason::ToolCalls) if response.tool_calls.is_empty() => {
                Some("missing tool calls")
            }
            _ if self.format.is_text()
                && response.tool_calls.is_empty()
                && response.content.trim().is_empty() =>
            {
                Some("empty model answer")
            }
            _ => None,
        };
        if let Some(reason) = failure {
            let billed = GenerationResponse {
                model: if response.model.is_empty() {
                    model_name(&self.request, &self.client)
                } else {
                    response.model
                },
                usage: response.usage,
                ..Default::default()
            };
            *progress = Some(BatchProgress::new(self.turn, Some(Box::new(billed)), 0));
            return Outcome::Failed {
                entity: self.entity,
                error: AgentError::output(reason, String::new()),
            };
        }
        if response.tool_calls.is_empty() {
            return self.settle(response);
        }
        if let Some(journal) = replay.or(self.journal.as_ref()) {
            match journal.begin_tools(&self.request, &response.tool_calls, replay.is_some()) {
                Ok(Some((results, refused))) => {
                    return Outcome::Acted {
                        reused: true,
                        entity: self.entity,
                        turn: self.turn,
                        response,
                        results,
                        refused,
                        parked: None,
                    };
                }
                Ok(None) => {}
                Err(error) => {
                    return Outcome::Failed {
                        entity: self.entity,
                        error,
                    };
                }
            }
        }
        let count = response.tool_calls.len();
        let batch = progress.insert(BatchProgress::new(self.turn, Some(response), count));
        let calls = &batch
            .response
            .as_ref()
            .expect("generation response")
            .tool_calls;
        let parked = match self
            .calls
            .run(self.turn, calls, None, &mut batch.outcomes)
            .await
        {
            Ok(parked) => parked,
            Err(error) => {
                return Outcome::Failed {
                    entity: self.entity,
                    error,
                };
            }
        };
        let mut batch = progress.take().expect("active tool batch");
        let response = batch.response.take().expect("generation response");
        let (results, refused) = batch.results(&response.tool_calls);
        if parked.is_none()
            && let Some(journal) = &self.journal
            && let Err(error) = journal.record_tools(&self.request, results.clone(), refused)
        {
            return Outcome::Failed {
                entity: self.entity,
                error,
            };
        }
        if let Some(parked) = &parked
            && let Some(journal) = &self.journal
            && let Some(correlation) = &self.request.correlation
        {
            journal.record_pending(
                approval_key(
                    &correlation.agent,
                    correlation.turn,
                    &parked.request.call.id,
                ),
                self.request.clone(),
                results.clone(),
                refused,
            );
        }
        Outcome::Acted {
            reused: false,
            entity: self.entity,
            turn: self.turn,
            response,
            results,
            refused,
            parked,
        }
    }

    /// 把一个文本回答变成已完成的任务、一个修复轮，或一次失败。
    fn settle(self, response: Box<GenerationResponse>) -> Outcome {
        let content = response.content.clone();
        if self.format.is_text() {
            return Outcome::Answered {
                entity: self.entity,
                turn: self.turn,
                response,
                parsed: None,
            };
        }
        match self.format.parse(&content) {
            Ok(Some(value)) => Outcome::Answered {
                entity: self.entity,
                turn: self.turn,
                response,
                parsed: Some(value),
            },
            Ok(None) if self.repairs_left > 0 => Outcome::Repaired {
                entity: self.entity,
                turn: self.turn,
                response,
                repair: "The answer was empty. Reply again with only the JSON value.".to_string(),
            },
            Ok(None) => Outcome::Failed {
                entity: self.entity,
                error: AgentError::output("the answer was empty", content),
            },
            Err(error) if self.repairs_left > 0 => Outcome::Repaired {
                entity: self.entity,
                turn: self.turn,
                response,
                repair: self.format.repair(&error).content,
            },
            Err(error) => Outcome::Failed {
                entity: self.entity,
                error,
            },
        }
    }
}

impl Resume {
    /// 运行（或拒绝）挂起的调用，然后继续其后的任何事。
    ///
    /// 当录制日志挂起了此审批时，整轮——已在手的结果加上决定
    /// 所产出的——被记入原请求之下，因此回放反馈它，
    /// 无需再次询问人或重新运行已批准的工具。
    pub(super) async fn execute(mut self, progress: &mut Option<BatchProgress>) -> Outcome {
        // 检查点恢复后可能先收到批准，再安装工具。此时只能绑定当前实现并重新挂起。
        // 回放只消费录制结果，不需要本地工具。
        if self.replay.is_none() && self.decision.is_approved() && self.pending.tool().is_none() {
            self.pending.bind_if_missing(Some(&self.calls.registry));
            if self.pending.tool().is_some() {
                return Outcome::Observed {
                    entity: self.entity,
                    turn: self.turn,
                    results: Vec::new(),
                    refused: 0,
                    parked: Some(self.pending),
                };
            }
        }
        let request = &self.pending.request;
        let turn = request.turn as usize;
        let mut batch = vec![request.call.clone()];
        batch.extend_from_slice(&request.remaining);
        if let Some((source, pending)) = self.replay {
            return match pending.replay(&source, &batch, &self.decision) {
                Some((results, refused)) => Outcome::Observed {
                    entity: self.entity,
                    turn: self.turn,
                    results,
                    refused,
                    parked: None,
                },
                None => Outcome::Failed {
                    entity: self.entity,
                    error: AgentError::config("missing or mismatched approval results for replay"),
                },
            };
        }
        let current = progress.insert(BatchProgress::new(self.turn, None, batch.len()));
        let parked = match self
            .calls
            .run(
                turn,
                &batch,
                Some((&self.pending, &self.decision)),
                &mut current.outcomes,
            )
            .await
        {
            Ok(parked) => parked,
            Err(error) => {
                return Outcome::Failed {
                    entity: self.entity,
                    error,
                };
            }
        };

        let (results, refused) = progress.take().expect("active tool batch").results(&batch);
        Outcome::Observed {
            entity: self.entity,
            turn: self.turn,
            results,
            refused,
            parked,
        }
    }
}
