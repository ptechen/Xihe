use super::*;

impl Workspace {
    pub(super) async fn extension_icon(&self, source: String, plugin: bool) -> Result<Value> {
        let id = self
            .lock()?
            .saved
            .data
            .addons
            .iter()
            .find(|a| a.info.plugin == plugin && a.info.source == source)
            .map(|a| a.version_id().to_owned());
        let market = self.market.clone();
        tokio::task::spawn_blocking(move || json!(market.extension_icon(&source, id.as_deref())))
            .await
            .map_err(|_| "读取扩展图标失败".into())
    }
}
