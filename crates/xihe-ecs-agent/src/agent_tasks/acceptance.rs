use super::{Evidence, invalid};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, io};

/// 验收结论。证据不足不能成为学习信号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// 宿主已确认成功。
    Pass,
    /// 明确失败。
    Fail,
    /// 未取得必要的独立证据。
    Pending,
}

impl Verdict {
    /// 映射到运行时的一次性反馈。
    pub fn feedback(self) -> Option<crate::Feedback> {
        match self {
            Self::Pass => Some(crate::Feedback::Accepted),
            Self::Fail => Some(crate::Feedback::Rejected),
            Self::Pending => None,
        }
    }
}

/// 声明式验收。文本和数字默认检查回答。JSON 也可指定逻辑文件。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    /// 与整段回答比较。
    Text {
        /// 期望文本。
        expected: String,
        #[serde(default)]
        /// 比较前移除两端空白。
        trim: bool,
    },
    /// 将整段回答解析为有限浮点数并检查绝对误差。
    Number {
        /// 目标数值。
        expected: f64,
        /// 允许的最大绝对误差。
        tolerance: f64,
    },
    /// 检查 JSON 回答或文件，拒绝重复的对象键。
    Json {
        #[serde(default)]
        /// 逻辑文件名，省略时检查回答。
        file: Option<String>,
        #[serde(default)]
        /// JSON Pointer，空串选取整个值。
        pointer: String,
        /// 期望的 JSON 值。
        expected: Value,
    },
    /// 逐字检查任务副本中的文件。
    File {
        /// 逻辑文件名。
        path: String,
        /// 期望文本。
        expected: String,
    },
    /// 要求所有净变化路径的集合精确匹配。
    Changed {
        /// 允许且必须发生净变化的文件。
        paths: BTreeSet<String>,
    },
    /// 读取宿主在本次任务中记录的工具凭据。
    Receipt {
        /// 工具的注册名。
        tool: String,
        #[serde(default)]
        /// JSON Pointer，空串选取整个值。
        pointer: String,
        /// 期望的 JSON 值。
        expected: Value,
    },
    /// 全部通过才成功，任意明确失败即失败。
    All {
        /// 非空子规则列表。
        checks: Vec<Rule>,
    },
    /// 任意通过即成功，全部明确失败才失败。
    Any {
        /// 非空子规则列表。
        checks: Vec<Rule>,
    },
}

/// 线上任务与隔离实验共用相同的取证口径。
pub trait Verify {
    /// 配置错误在执行前报告。
    fn validate(&self) -> io::Result<()>;
    /// 先验证整棵规则树。缺失证据不能匹配 JSON null。
    fn verify(&self, answer: &str, evidence: &Evidence) -> io::Result<Verdict>;
}

impl Verify for Rule {
    fn validate(&self) -> io::Result<()> {
        let pointer_ok = |s: &str| {
            (s.is_empty() || s.starts_with('/'))
                && s.match_indices('~')
                    .all(|(i, _)| matches!(s.as_bytes().get(i + 1), Some(b'0' | b'1')))
        };
        let valid = match self {
            Self::All { checks } | Self::Any { checks } => {
                !checks.is_empty() && checks.iter().all(|r| r.validate().is_ok())
            }
            Self::Number {
                expected,
                tolerance,
            } => expected.is_finite() && tolerance.is_finite() && *tolerance >= 0.0,
            Self::Text { expected, .. } => !expected.trim().is_empty(),
            Self::File { path, .. } => !path.is_empty(),
            Self::Json { pointer, file, .. } => {
                pointer_ok(pointer) && file.as_ref().is_none_or(|f| !f.is_empty())
            }
            Self::Receipt { tool, pointer, .. } => !tool.is_empty() && pointer_ok(pointer),
            Self::Changed { paths } => paths.iter().all(|p| !p.is_empty()),
        };
        if !valid {
            return Err(invalid("invalid acceptance rule"));
        }
        Ok(())
    }
    fn verify(&self, answer: &str, e: &Evidence) -> io::Result<Verdict> {
        self.validate()?;
        Ok(self.check(answer, e))
    }
}
impl Rule {
    fn check(&self, answer: &str, e: &Evidence) -> Verdict {
        use Verdict::*;
        let yes = |v| if v { Pass } else { Fail };
        match self {
            Self::Text { expected, trim } => yes(if *trim {
                answer.trim() == expected.trim()
            } else {
                answer == expected
            }),
            Self::Number {
                expected,
                tolerance,
            } => yes(answer
                .trim()
                .parse::<f64>()
                .is_ok_and(|n| n.is_finite() && (n - expected).abs() <= *tolerance)),
            Self::Json {
                file,
                pointer,
                expected,
            } => {
                let text = match file {
                    None => answer,
                    Some(f) => match e.files.get(f) {
                        Some(v) => v,
                        None => return Pending,
                    },
                };
                yes(serde_json::from_str::<UniqueJson>(text)
                    .is_ok_and(|v| v.0.pointer(pointer) == Some(expected)))
            }
            Self::File { path, expected } => {
                e.files.get(path).map_or(Pending, |s| yes(s == expected))
            }
            Self::Changed { paths } => yes(&e.changed == paths),
            Self::Receipt {
                tool,
                pointer,
                expected,
            } => e
                .receipts
                .get(tool)
                .and_then(|v| v.pointer(pointer))
                .map_or(Pending, |v| yes(v == expected)),
            Self::All { checks } | Self::Any { checks } => {
                let all = matches!(self, Self::All { .. });
                let mut result = yes(all);
                for c in checks {
                    let v = c.check(answer, e);
                    if v == yes(!all) {
                        return v;
                    }
                    if v == Pending {
                        result = Pending;
                    }
                }
                result
            }
        }
    }
}

// serde_json::Value 默认接受同一对象内的重复键。验收时不能依赖不同读取者覆盖键的顺序。
struct UniqueJson(Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, SeqAccess, Visitor};
        struct Parse;
        impl<'de> Visitor<'de> for Parse {
            type Value = UniqueJson;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an unambiguous JSON value")
            }
            fn visit_bool<E: Error>(self, v: bool) -> Result<UniqueJson, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_unit<E: Error>(self) -> Result<UniqueJson, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<UniqueJson, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_i64<E: Error>(self, v: i64) -> Result<UniqueJson, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_f64<E: Error>(self, v: f64) -> Result<UniqueJson, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_str<E: Error>(self, v: &str) -> Result<UniqueJson, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<UniqueJson, S::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<UniqueJson, M::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, UniqueJson(value))) = map.next_entry()? {
                    if values.insert(key, value).is_some() {
                        return Err(Error::custom("duplicate JSON key"));
                    }
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(Parse)
    }
}
