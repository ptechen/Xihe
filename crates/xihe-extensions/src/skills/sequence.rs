//! Only the leading command token can request a sequence. Neither arguments
//! nor a previous model response are ever reparsed as a command.
use crate::Result;
use std::collections::HashSet;
use xihe_protocol::MAX_SKILL_STEPS;

/// A bounded sequence parsed exclusively from the leading command.
pub struct SkillSequence {
    /// One command per step, preserving the original arguments.
    pub queries: Vec<String>,
}

impl SkillSequence {
    /// Parse a chain or return the original single query unchanged.
    pub fn parse(text: &str) -> Result<Self> {
        let token = text.split_whitespace().next().unwrap_or_default();
        let Some(head) = token.strip_prefix('/').filter(|s| s.contains('+')) else {
            return Ok(Self {
                queries: vec![text.to_owned()],
            });
        };
        let args = &text.trim_start()[token.len()..];
        let mut queries = Vec::new();
        let mut seen = HashSet::new();
        for (index, raw) in head.split('+').enumerate() {
            let name = if index == 0 {
                raw
            } else {
                raw.strip_prefix('/').unwrap_or(raw)
            };
            if name.is_empty()
                || name.chars().count() > 64
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err("技能串联格式为 /技能一+技能二 任务内容".into());
            }
            if !seen.insert(name) || queries.len() == MAX_SKILL_STEPS {
                return Err("一次最多串联 4 个不同的技能".into());
            }
            queries.push(format!("/{name}{args}"));
        }
        Ok(Self { queries })
    }
}
