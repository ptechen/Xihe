//! Display supported media locally, never dereference links supplied by the service.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use xihe_protocol::Media;

/// Separate local media from the tool result sent back to the provider.
pub trait CollectMedia {
    /// Replace binary fields with text and keep at most eight supported items per turn.
    fn collect_media(&mut self, value: &mut Value);
}

impl CollectMedia for Vec<Media> {
    // Rich blocks are rendered locally. Never load a URI supplied by a service
    // or put its base64 bytes into the provider's text context.
    fn collect_media(&mut self, value: &mut Value) {
        match value {
            Value::Object(obj) => {
                if let Some(mime) = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    let key = if obj.contains_key("blob") {
                        "blob"
                    } else {
                        "data"
                    };
                    if obj.get(key).is_some_and(Value::is_string) {
                        let data = obj.get_mut(key).unwrap().take();
                        let data = data.as_str().unwrap();
                        let supported = matches!(
                            mime.as_str(),
                            "image/png"
                                | "image/jpeg"
                                | "image/webp"
                                | "image/gif"
                                | "audio/wav"
                                | "audio/mpeg"
                                | "audio/ogg"
                                | "audio/mp4"
                                | "audio/webm"
                        );
                        let show = supported
                            && self.len() < 8
                            && self.iter().map(|m| m.data.len()).sum::<usize>() + data.len()
                                <= 512000
                            && STANDARD.decode(data).is_ok();
                        if show {
                            self.push(Media {
                                mime,
                                data: data.to_string(),
                            });
                        }
                        obj.insert(
                            key.into(),
                            json!(if show {
                                "已在本机展示"
                            } else {
                                "已省略二进制内容"
                            }),
                        );
                    }
                }
                for v in obj.values_mut() {
                    self.collect_media(v);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.collect_media(item);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_and_excess_bytes_are_removed_even_when_the_turn_is_full() {
        let mut media = Vec::new();
        let mut invalid = json!({"mimeType":"image/png", "data":"!invalid"});
        media.collect_media(&mut invalid);
        assert!(media.is_empty());
        assert!(!invalid.to_string().contains("!invalid"));
        let mut blocks = json!(vec![json!({"mimeType":"image/png","data":"AQ=="}); 10]);
        media.collect_media(&mut blocks);
        assert_eq!(media.len(), 8);
        assert!(!blocks.to_string().contains("AQ=="));
        let mut large = json!({"mimeType":"audio/ogg","blob": "A".repeat(512004)});
        media.clear();
        media.collect_media(&mut large);
        assert!(media.is_empty());
        assert!(large["blob"].as_str().unwrap().len() < 100);
    }

    #[test]
    fn media_is_local_and_resource_links_are_inert() {
        let mut media = Vec::new();
        let mut data = json!({"content":[
            {"type":"text","text":"hello"},
            {"type":"image","mimeType":"image/png","data":"AQ=="},
            {"type":"audio","mimeType":"audio/wav","data":"Ag=="},
            {"type":"resource","resource":{"uri":"example://data","mimeType":"application/octet-stream","blob":"Aw=="}},
            {"type":"resource_link","uri":"https://example.invalid/doc"}
        ]});
        media.collect_media(&mut data);
        assert_eq!(media.len(), 2);
        assert_eq!(media[0].data, "AQ==");
        assert!(!data.to_string().contains("=="));
        assert_eq!(data["content"][0]["text"], "hello");
        assert_eq!(data["content"][4]["uri"], "https://example.invalid/doc");
    }
}
