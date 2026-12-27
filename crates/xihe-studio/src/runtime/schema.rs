//! A result contract is compiled before dispatch. Schemas come from a model or
//! a saved task and must never fetch local files or network resources.
use super::*;
use jsonschema::{Draft, PatternOptions, Validator};

pub(crate) struct OutputSchema {
    pub(super) definition: Value,
    validator: Validator,
}

impl OutputSchema {
    pub(crate) fn compile(definition: &Value) -> Result<Arc<Self>> {
        if !definition.is_object() {
            return Err("结果 Schema 必须是 JSON 对象".into());
        }
        let validator = jsonschema::options()
            .offline()
            .with_draft(Draft::Draft202012)
            .with_pattern_options(
                PatternOptions::fancy_regex()
                    .size_limit(1024 * 1024)
                    .backtrack_limit(100_000),
            )
            .build(definition)
            .map_err(|err| {
                format!(
                    "结果 Schema 无效，请检查 #{}，仅支持文档内引用",
                    err.instance_path()
                )
            })?;
        Ok(Arc::new(Self {
            definition: definition.clone(),
            validator,
        }))
    }

    pub(super) fn validate(&self, reply: &str) -> Result<String> {
        let result: Value =
            serde_json::from_str(reply).map_err(|_| "协作者未返回有效的 JSON 结果")?;
        self.validator.validate(&result).map_err(|err| {
            // Report the violated rule without copying unvalidated output to the parent.
            format!(
                "协作者的结果不符合 Schema，未通过规则 #{}",
                err.schema_path()
            )
        })?;
        Ok(result.to_string())
    }
}
