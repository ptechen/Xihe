use super::*;
use crate::evolution::ToolTraining;
use std::path::Path;

impl State {
    pub(super) fn model(&self, id: &str) -> Result<&Model> {
        self.saved
            .data
            .models
            .iter()
            .find(|m| m.id == id)
            .ok_or_else(|| "未找到模型".into())
    }

    pub(super) fn worker(&mut self, root: &Path, id: &str) -> Result<Option<Arc<Worker>>> {
        let Some(config) = self.saved.data.evolution.get(id).filter(|c| c.enabled) else {
            return Ok(None);
        };
        let path = self.model(id)?.evolution_path(root)?;
        Ok(Some(
            self.workers
                .entry(id.into())
                .or_insert_with(|| Worker::new(path, config.clone()))
                .clone(),
        ))
    }

    fn turn(&self, room: &str, index: usize) -> Result<(&Room, &Turn)> {
        let room = self
            .saved
            .data
            .rooms
            .iter()
            .find(|r| r.id == room)
            .ok_or("会话已移除")?;
        Ok((room, room.turns.get(index).ok_or("找不到回答")?))
    }

    fn sample(&self, model: &str, room: &str, index: usize) -> Result<Value> {
        let (room, turn) = self.turn(room, index)?;
        let allowed = self.saved.data.evolution.get(model).is_some_and(|config| {
            config.enabled
                && turn.model == model
                && turn.error.is_empty()
                && turn
                    .evolution
                    .as_ref()
                    .is_some_and(|e| !e.submitted && e.epoch == config.epoch)
        });
        let reviewed = self.saved.learning.get(&room.agent).is_some_and(|p| {
            let summary = p.summary();
            !summary.paused
                && summary.entries.iter().any(|e| {
                    Some(e.sequence) == turn.experience
                        && e.finished
                        && e.review == Some(Review::Helpful)
                        && e.tool_errors == 0
                        && e.denied == 0
                })
        });
        if !allowed || !reviewed {
            return Err("仅能提交本次开启后由此模型完成、无工具错误且已获好评的回答".into());
        }
        Ok(json!({"op":"capture","question":turn.question,"answer":turn.answer}))
    }
}

impl Workspace {
    pub(super) fn verdict(
        &self,
        room: &str,
        index: usize,
        review: Review,
    ) -> Result<Option<(Arc<Worker>, Value)>> {
        let mut s = self.lock()?;
        self.hydrate(&mut s, room)?;
        let (_, turn) = s.turn(room, index)?;
        let Some(origin) = turn.evolution.as_ref().filter(|e| e.release.is_some()) else {
            return Ok(None);
        };
        if matches!(
            review,
            Review::Concise | Review::DefaultStyle | Review::ExplainSteps
        ) || !s
            .saved
            .data
            .evolution
            .get(&turn.model)
            .is_some_and(|c| c.enabled && c.epoch == origin.epoch)
        {
            return Ok(None);
        }
        let cmd = json!({"op":"review","turn":origin.id,"accepted":review==Review::Helpful});
        let id = turn.model.clone();
        Ok(s.worker(&self.root, &id)?.map(|w| (w, cmd)))
    }

    pub(super) async fn stop_worker(&self, id: &str) -> Result<()> {
        let worker = self.lock()?.workers.remove(id);
        if let Some(w) = worker {
            w.stop().await;
        }
        Ok(())
    }

    pub(super) fn remove_evolution(path: PathBuf) -> Result<()> {
        if path.exists() {
            fs::remove_dir_all(path).map_err(|_| "配置已移除，但未能清理本地训练目录")?;
        }
        Ok(())
    }

    async fn configure_evolution(&self, id: &str, action: EvolutionAction) -> Result<()> {
        let _guard = self.lifecycle.lock().await;
        let (model, path, old) = {
            let s = self.lock()?;
            (
                s.model(id)?.clone(),
                s.model(id)?.evolution_path(&self.root)?,
                s.saved.data.evolution.get(id).cloned(),
            )
        };
        let mut worker = None;
        let new = match action {
            EvolutionAction::Enable { target, mps } => {
                let config = model.bind_weights(&target, mps)?;
                if let Some(old) = &old {
                    if old.enabled {
                        return Err("此模型已开启进化".into());
                    }
                    if old.target != config.target {
                        return Err("更换基础权重前请先清除原模型的进化数据".into());
                    }
                }
                let w = Worker::new(path.clone(), config.clone());
                w.request(json!({"op":"status"})).await?;
                worker = Some(w);
                Some(config)
            }
            EvolutionAction::Disable => {
                let mut config = old.clone().ok_or("此模型未开启进化")?;
                config.enabled = false;
                Some(config)
            }
            EvolutionAction::Reset if old.as_ref().is_some_and(|c| !c.enabled) => None,
            _ => return Err("请先关闭本地模型进化".into()),
        };
        let reset = new.is_none();
        {
            let mut s = self.lock()?;
            let mut configs = s.saved.data.evolution.clone();
            if let Some(config) = new {
                configs.insert(id.into(), config);
            } else {
                configs.remove(id);
            }
            let previous = std::mem::replace(&mut s.saved.data.evolution, configs);
            if let Err(e) = self.store(&s.saved) {
                s.saved.data.evolution = previous;
                return Err(e);
            }
            if let Some(worker) = worker {
                s.workers.insert(id.into(), worker);
                return Ok(());
            }
        }
        self.stop_worker(id).await?;
        if reset {
            Self::remove_evolution(path)?;
        }
        Ok(())
    }

    pub(super) async fn evolve(&self, id: &str, action: EvolutionAction) -> Result<()> {
        use EvolutionAction::*;
        if matches!(action, Enable { .. } | Disable | Reset) {
            return self.configure_evolution(id, action).await;
        }
        if matches!(action, Train | TrainWithAgent) {
            let (worker, agent) = {
                let mut s = self.lock()?;
                let worker = s.worker(&self.root, id)?.ok_or("此模型未开启进化")?;
                let agent = if matches!(action, TrainWithAgent) {
                    let model = s.model(id)?;
                    model.check_local()?;
                    let key = s.keys.get(id).cloned();
                    if model.needs_key && key.is_none() {
                        return Err("请先补充本机模型凭据".into());
                    }
                    Some(model.client(key)?)
                } else {
                    None
                };
                (worker, agent)
            };
            return worker.train(agent).await;
        }
        let (worker, cmd) = {
            let mut s = self.lock()?;
            let worker = s.worker(&self.root, id)?.ok_or("此模型未开启进化")?;
            let cmd = match &action {
                Import { jsonl } if jsonl.len() <= 4 * 1024 * 1024 => {
                    json!({"op":"import","jsonl":jsonl.as_str().examples()?})
                }
                Capture { room, index } => {
                    self.hydrate(&mut s, room)?;
                    s.sample(id, room, *index)?
                }
                Refresh => json!({"op":"status"}),
                Rollback => json!({"op":"rollback"}),
                _ => return Err("请检查操作，单次导入限 4 MB".into()),
            };
            (worker, cmd)
        };
        worker.request(cmd).await?;
        if let Capture { room, index } = action {
            let mut s = self.lock()?;
            if let Some(source) = s
                .saved
                .data
                .rooms
                .iter_mut()
                .find(|r| r.id == room)
                .and_then(|r| r.turns.get_mut(index))
                .and_then(|t| t.evolution.as_mut())
            {
                source.submitted = true;
                if let Err(e) = self.persist(&s.saved, None, Some((&room, index)), None) {
                    if let Some(v) = s
                        .saved
                        .data
                        .rooms
                        .iter_mut()
                        .find(|r| r.id == room)
                        .and_then(|r| r.turns.get_mut(index))
                        .and_then(|t| t.evolution.as_mut())
                    {
                        v.submitted = false;
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}
