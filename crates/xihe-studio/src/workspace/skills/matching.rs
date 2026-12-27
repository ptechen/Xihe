//! Unlike notes, activating a skill narrows this turn's tools. Require
//! independent evidence of intent and abstain on close alternatives.
use super::*;

pub(super) struct Selection<'a> {
    pub entry: &'a Knowledge,
    pub confidence: Option<u8>,
}

use xihe_ecs_agent::agent_skill::Intent;

impl SkillCatalog<'_> {
    pub(super) fn select(
        &self,
        query: &str,
        scores: &HashMap<String, f32>,
        turn: &mut Turn,
    ) -> Option<Selection<'_>> {
        let mut skills = self
            .desk
            .entries
            .iter()
            .filter(|e| e.active && e.skill && !e.body.is_empty());
        if let Some(command) = self.command {
            return skills.find(|e| e.title == command).map(|entry| Selection {
                entry,
                confidence: None,
            });
        }
        let intent = Intent::new(query)?;
        let mut candidates = skills
            .filter_map(|entry| {
                let tags = self
                    .external
                    .get(&entry.id)
                    .map_or(&[][..], |(_, info)| info.tags.as_slice());
                let score = intent.score(
                    &entry.title,
                    &entry.body,
                    tags,
                    scores.get(&entry.id).copied().unwrap_or_default(),
                );
                (score >= 72).then_some((score, entry))
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
        let &(score, entry) = candidates.first()?;
        if let Some(&(other, second)) = candidates.get(1)
            && score - other < 8
            && (score != 100 || other == 100)
        {
            let hidden = |item: &Knowledge| {
                self.external
                    .get(&item.id)
                    .is_some_and(|(_, info)| info.hidden)
            };
            let hint = if hidden(entry) || hidden(second) {
                "多个技能匹配接近，本轮未自动调用".into()
            } else {
                format!(
                    "匹配接近，本轮未自动调用。可指定 /{} 或 /{}",
                    entry.title, second.title
                )
            };
            turn.skill_log.push(hint);
            return None;
        }
        Some(Selection {
            entry,
            confidence: Some(score),
        })
    }
}
