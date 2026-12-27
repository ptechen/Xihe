use super::*;

impl Workspace {
    pub(super) async fn extract_document(name: String, data: String) -> Result<Value> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use xihe_documents::{DocumentText, Import};
        if data.len() > 8 * 1024 * 1024 || name.len() > 512 {
            return Err("文件过大".into());
        }
        let text = tokio::task::spawn_blocking(move || {
            let bytes = STANDARD
                .decode(data)
                .map_err(|_| "无法解析文档，请检查格式、密码或文本内容")?;
            Import {
                name: &name,
                data: &bytes,
            }
            .extract()
            .map(|output| output.text)
        })
        .await
        .map_err(|_| "文档解析失败")??;
        Ok(json!(text))
    }
    pub(super) fn start_vision(
        self: &Arc<Self>,
        agent: String,
        room: String,
        text: String,
        image: String,
        mode: PermissionMode,
    ) -> Result<Value> {
        use xihe_p2p::ledger::Validate;
        let content = device::Content {
            kind: device::Kind::Ask,
            title: String::new(),
            text,
            image,
        };
        content.check().map_err(|e| e.to_string())?;
        if content.image.is_empty() {
            return Err("缺少图片".into());
        }
        self.start(
            agent,
            room,
            Plan {
                text: content.text,
                ..Default::default()
            },
            Origin::Vision(content.image, mode),
        )
    }
}
