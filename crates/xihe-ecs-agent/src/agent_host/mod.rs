//! 受信 Rust 宿主的持久化策略。模型与验收器由宿主显式提供，数据库不保存凭据。
use crate::agent_llm::{
    ChatClient, GenerationRequest, GenerationResponse, GenerationStep, RetryPolicy,
};
use rusqlite::Connection;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fmt::Write, io, path::Path, time::SystemTime};

#[cfg(feature = "desk")]
pub mod desk;
pub mod routing;
pub mod strategy;
pub mod study;

/// 宿主接口统一保留底层存储、配置和推理错误。
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// 独立验收。无法判断时返回 None，不把弃权计为答错。
pub trait Review {
    /// 原问题不含策略指令。
    fn verify(&self, question: &str, answer: &str) -> Option<bool>;
}

impl<F: Fn(&str, &str) -> Option<bool>> Review for F {
    fn verify(&self, question: &str, answer: &str) -> Option<bool> {
        self(question, answer)
    }
}

fn private_dir(root: &Path) -> io::Result<()> {
    let mut options = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut options, 0o700);
    options.recursive(true).create(root)
}

fn database(root: &Path, file: &str) -> Result<Connection> {
    private_dir(root)?;
    Ok(Connection::open(root.join(file))?)
}

fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs())
}

fn normalize(text: &str) -> String {
    unicase::UniCase::new(text.split_whitespace().collect::<Vec<_>>().join(" ")).to_folded_case()
}

// 与已有 SQLite 库的 json.dumps 分隔符、键序和 Unicode 转义保持一致。
// 身份、策略和技能的指纹不能因宿主语言切换而失效。
fn legacy_json(value: &Value, ascii: bool) -> String {
    fn encode(v: &Value) -> String {
        match v {
            Value::Array(items) => format!(
                "[{}]",
                items.iter().map(encode).collect::<Vec<_>>().join(", ")
            ),
            Value::Object(items) => {
                let mut entries = items.iter().collect::<Vec<_>>();
                entries.sort_by_key(|(key, _)| *key);
                let fields = entries
                    .into_iter()
                    .map(|(key, v)| format!("{}: {}", Value::from(key.clone()), encode(v)));
                format!("{{{}}}", fields.collect::<Vec<_>>().join(", "))
            }
            other => other.to_string(),
        }
    }
    let raw = encode(value);
    if !ascii {
        return raw;
    }
    let mut output = String::with_capacity(raw.len());
    for ch in raw.encode_utf16() {
        if ch < 127 {
            output.push(ch as u8 as char);
        } else {
            write!(output, "\\u{ch:04x}").unwrap();
        }
    }
    output
}

fn fingerprint(value: &Value, ascii: bool) -> String {
    format!("{:x}", Sha256::digest(legacy_json(value, ascii)))
}

async fn generate(client: &ChatClient, prompt: &str) -> Result<GenerationResponse> {
    let request = GenerationRequest::new("").with_user(prompt);
    Ok(client
        .clone()
        .with_policy(RetryPolicy::none())
        .generate(&request)
        .await?)
}

fn complete(response: &GenerationResponse) -> bool {
    response.step() == GenerationStep::Answer && !response.content.trim().is_empty()
}
