/// 与 ECS 快照一起保存的模型标识和技能版本。模型路径、引擎和执行权限由宿主重新提供。
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct EvolutionManifest {
    models: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) wasm: std::collections::BTreeMap<String, Vec<u8>>,
}
impl EvolutionManifest {
    /// 绑定已通过验收的不可变模型版本标识。
    pub fn bind_model(&mut self, domain: &str, version: &str) -> crate::ecs_schedule::SysResult {
        if domain.trim().is_empty()
            || version.is_empty()
            || !version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(crate::ecs_schedule::SystemError::new(
                "manifest",
                "invalid model or domain",
            ));
        }
        self.models.insert(domain.into(), version.into());
        Ok(())
    }
    /// 读取域对应的模型标识，宿主应核对本地已验收版本再启用。
    pub fn model(&self, domain: &str) -> Option<&str> {
        self.models.get(domain).map(String::as_str)
    }
}
