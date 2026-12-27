//! Display supported media locally, never dereference links supplied by the service.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use xihe_protocol::Media;

/// Remove binary MCP payloads before sending tool results to the provider.
/// Plugins also return ordinary text and JSON in fields named `data`.
pub fn take_media(
    fields: &mut serde_json::Map<String, Value>,
) -> Option<(String, &'static str, String)> {
    let explicit = matches!(
        fields.get("type").and_then(Value::as_str),
        Some("image" | "audio" | "video")
    );
    let blob = fields.get("blob").is_some_and(Value::is_string);
    let mime = fields
        .get("mimeType")
        .and_then(Value::as_str)
        .or_else(|| (explicit || blob).then_some("application/octet-stream"))?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    let textual = mime.starts_with("text/")
        || matches!(mime.as_str(), "application/json" | "application/xml")
        || (mime.starts_with("application/")
            && (mime.ends_with("+json") || mime.ends_with("+xml")));
    let binary_data = (explicit || !textual) && fields.get("data").is_some_and(Value::is_string);
    let key = if blob {
        // Malformed blocks can contain both encodings. Never forward the extra copy.
        if binary_data {
            fields.remove("data");
        }
        "blob"
    } else if binary_data {
        "data"
    } else {
        return None;
    };
    let Value::String(data) = fields.remove(key)? else {
        return None;
    };
    Some((mime, key, data))
}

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
                if let Some((mime, key, data)) = take_media(obj) {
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
                        && self.iter().map(|m| m.data.len()).sum::<usize>() + data.len() <= 512000
                        && STANDARD.decode(&data).is_ok();
                    if show {
                        self.push(Media { mime, data });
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
    fn unsupported_binary_data_is_removed_from_structured_content() {
        let mut output = json!({"structuredContent":[
            {"mimeType":"application/octet-stream","data":"AAECAwQFBg=="},
            {"mimeType":"application/pdf","blob":"AQ==","data":"Ag=="},
            {"mimeType":"Application/Problem+JSON; charset=utf-8","data":"{}"},
            {"mimeType":"text/plain; charset=utf-8","data":"notes"},
            {"type":"image","data":"Aw=="},
            {"uri":"example://binary","blob":"BA=="},
            {"data":"ordinary field"}
        ]});
        let mut media = Vec::new();
        media.collect_media(&mut output);
        assert!(media.is_empty());
        assert!(!output.to_string().contains("=="));
        assert_eq!(output["structuredContent"][2]["data"], "{}");
        assert_eq!(output["structuredContent"][3]["data"], "notes");
        assert_eq!(output["structuredContent"][6]["data"], "ordinary field");
    }

    #[test]
    fn media_is_local_and_resource_links_are_inert() {
        let mut media = Vec::new();
        let mut data = json!({"content":[
            {"type":"text","text":"hello"},
            {"mimeType":"text/plain","data":"useful text"},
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
        assert_eq!(data["content"][1]["data"], "useful text");
        assert_eq!(data["content"][5]["uri"], "https://example.invalid/doc");
    }
}
