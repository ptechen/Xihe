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
        self,
        permit: ModelPermit,
        progress: &mut Option<BatchProgress>,
    ) -> Outcome {
        let response = if let Some(sink) = &self.stream_sink {
            match self.client.stream(&self.request).await {
                Ok(mut stream) => {
                    let mut response = GenerationResponse {
                        model: model_name(&self.request, &self.client),
                        ..GenerationResponse::default()
                    };
                    while let Some(chunk) = stream.next().await {
                        match chunk {
                            Ok(chunk) => {
                                sink.send(chunk.clone()).await;
                                chunk.append_to(&mut response);
                            }
                            Err(error) => {
                                return Outcome::Failed {
                                    entity: self.entity,
                                    error: AgentError::provider(&error),
                                };
                            }
                        }
                    }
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
        if replay.is_none()
            && let Some(journal) = &self.journal
            && let Err(error) = journal.record(&self.request, response.as_ref())
        {
            return Outcome::Failed {
                entity: self.entity,
                error,
            };
        }
        if response.tool_calls.is_empty() {
            return self.settle(response);
        }
        if let Some(journal) = replay.or(self.journal.as_ref()) {
            match journal.begin_tools(&self.request, &response.tool_calls, replay.is_some()) {
                Ok(Some((results, refused))) => {
                    return Outcome::Acted {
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
                approval_key(&correlation.agent, correlation.turn, &parked.call.id),
                self.request.clone(),
                results.clone(),
                refused,
            );
        }
        Outcome::Acted {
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
    pub(super) async fn execute(self, progress: &mut Option<BatchProgress>) -> Outcome {
        let session = &self.correlation_name;
        let turn = self.request.turn as usize;
        let mut batch = vec![self.request.call.clone()];
        batch.extend_from_slice(&self.request.remaining);
        let current = progress.insert(BatchProgress::new(self.turn, None, batch.len()));
        let parked = match self
            .calls
            .run(
                turn,
                &batch,
                Some((&self.request, &self.decision)),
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
        // 等待工具名额时任务仍可能被取消。直到结果就绪才取走挂起记录。
        if let Some(journal) = &self.journal
            && let Some((request, mut done, base_refused)) =
                journal.take_pending(&approval_key(session, turn, &self.request.call.id))
        {
            done.extend(results.clone());
            let total_refused = base_refused + refused;
            match &parked {
                Some(parked) => journal.record_pending(
                    approval_key(session, turn, &parked.call.id),
                    request,
                    done,
                    total_refused,
                ),
                None => {
                    if let Err(error) = journal.record_tools(&request, done, total_refused) {
                        return Outcome::Failed {
                            entity: self.entity,
                            error,
                        };
                    }
                }
            }
        }
        Outcome::Observed {
            entity: self.entity,
            turn: self.turn,
            results,
            refused,
            parked,
        }
    }
}
