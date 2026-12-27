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
    pub(super) async fn install_extension(
        &self,
        source: String,
        plugin: bool,
        trusted: bool,
        icon: Option<String>,
    ) -> Result<()> {
        let mut installed = self.market.install(&source, plugin, trusted).await?;
        if !source.starts_with("xihe:") && !std::path::Path::new(&source).is_absolute() {
            installed.addon.info.icon = icon.as_deref().and_then(Market::icon_reference);
        }
        let mut s = self.lock()?;
        if s.saved
            .data
            .addons
            .iter()
            .any(|a| a.info.source == source && a.info.plugin == plugin)
        {
            return Err("已安装此扩展".into());
        }
        s.saved.data.addons.push(installed.addon.clone());
        if let Err(e) = self.store(&s.saved) {
            s.saved.data.addons.pop();
            return Err(e);
        }
        installed.keep();
        Ok(())
    }
}
