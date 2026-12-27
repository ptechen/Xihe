//! Structured, independently reviewed tool examples share the normal LoRA pipeline.
//! Outputs are advice only. No adapter has authority to synthesize a ToolCall.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    name: String,
    arguments: Value,
}

pub(crate) trait ToolTraining {
    fn examples(&self) -> Result<String>;
}
impl ToolTraining for str {
    fn examples(&self) -> Result<String> {
        let mut out = String::new();
        for (i, line) in self.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let error = || format!("第 {} 行工具示例无效，请检查候选名称和参数对象", i + 1);
            let row: Value = serde_json::from_str(line).map_err(|_| error())?;
            if row.get("tool_call").is_none() && row.get("tools").is_none() {
                out.push_str(line);
            } else {
                let question = row["question"]
                    .as_str()
                    .filter(|q| !q.trim().is_empty())
                    .ok_or_else(error)?;
                let mut names: Vec<String> =
                    serde_json::from_value(row["tools"].clone()).map_err(|_| error())?;
                let proposal =
                    Proposal::parse(row["tool_call"].clone(), &names).ok_or_else(error)?;
                if row.get("answer").is_some()
                    || names.len() > 64
                    || names.iter().any(|s| {
                        s.is_empty()
                            || s.len() > 128
                            || !s
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
                    })
                {
                    return Err(error());
                }
                out.push_str(
                    &json!({"question":prompt(question,&mut names),"answer":proposal}).to_string(),
                );
            }
            out.push('\n');
        }
        Ok(out)
    }
}
impl Proposal {
    fn parse(raw: Value, names: &[String]) -> Option<String> {
        let value: Self = serde_json::from_value(raw).ok()?;
        let encoded = serde_json::to_string(&value).ok()?;
        (names.contains(&value.name) && value.arguments.is_object() && encoded.len() <= 2048)
            .then_some(encoded)
    }
}
fn prompt(question: &str, names: &mut Vec<String>) -> String {
    names.sort();
    names.dedup();
    format!(
        "可用工具 {}。返回含 name 和 arguments 的 JSON 对象。\n{}",
        json!(names),
        question
    )
}
impl Worker {
    /// Generate advice only for tools available on this request.
    pub async fn suggest(
        self: &Arc<Self>,
        session: &str,
        turn: &str,
        request: &GenerationRequest,
        question: &str,
    ) -> Result<Option<(String, String)>> {
        let mut names: Vec<_> = request.tools.iter().map(|t| t.name.clone()).collect();
        let input = prompt(question, &mut names);
        let query = GenerationRequest::new(&request.model).with_user(input);
        let Some((raw, release)) = self.predict(session, turn, &query).await? else {
            return Ok(None);
        };
        if let Some(hint) = serde_json::from_str(&raw)
            .ok()
            .and_then(|v| Proposal::parse(v, &names))
        {
            return Ok(Some((hint, release)));
        }
        self.request(json!({"op":"review","turn":turn,"accepted":false}))
            .await?;
        Ok(None)
    }
}

#[test]
fn approved_calls_are_canonical_and_cannot_authorize_tools() {
    let row = r#"{"tools":["time","calc"],"question":"几点","tool_call":{"name":"time","arguments":{"zone":"UTC"}}}"#;
    let v: Value = serde_json::from_str(&row.examples().unwrap()).unwrap();
    assert_eq!(
        v["question"],
        prompt("几点", &mut vec!["calc".into(), "time".into()])
    );
    assert!(
        row.replace("\"name\":\"time\"", "\"name\":\"shell\"")
            .as_str()
            .examples()
            .is_err()
    );
    assert!(
        row.replace("{\"zone\":\"UTC\"}", "42")
            .as_str()
            .examples()
            .is_err()
    );
}
