use super::*;

impl Workspace {
    pub(super) async fn review_turn(
        &self,
        room: String,
        index: usize,
        review: Review,
    ) -> Result<()> {
        let target = self.verdict(&room, index, review)?;

        self.change(Request::Review {
            room: room.clone(),
            index,
            review,
        })?;
        if let Some((worker, cmd)) = target {
            worker
                .apply(cmd)
                .await
                .map_err(|e| format!("已保存智能体反馈，模型评审未送达。{e}"))?;
        }
        self.reflect(&room, index, review).await
    }
    pub(super) async fn delete_model(&self, id: String) -> Result<()> {
        let _guard = self.lifecycle.lock().await;

        let path = {
            let s = self.lock()?;
            s.saved
                .data
                .models
                .iter()
                .find(|m| m.id == id && s.saved.data.evolution.contains_key(&id))
                .map(|m| m.evolution_path(&self.root))
                .transpose()?
        };
        self.change(Request::Delete {
            kind: "model".into(),
            id: id.clone(),
        })?;
        self.stop_worker(&id).await?;
        if let Some(path) = path {
            Self::remove_evolution(path)?;
        }
        Ok(())
    }
}
