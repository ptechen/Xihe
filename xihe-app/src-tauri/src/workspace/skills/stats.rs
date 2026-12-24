//! Aggregate persisted turns rather than incrementing a second counter on retries.
use super::*;
use std::collections::BTreeMap;

pub(in crate::workspace) trait SkillMetrics {
    fn skill_stats(&self) -> Vec<SkillStats>;
}

impl SkillMetrics for Library {
    fn skill_stats(&self) -> Vec<SkillStats> {
        let mut groups = BTreeMap::new();
        for room in &self.rooms {
            for turn in &room.turns {
                let completed =
                    turn.error.is_empty() && turn.skill_uses.iter().all(|u| u.succeeded);
                for step in &turn.skill_uses {
                    let key = (&room.agent, &turn.model, &step.name, &step.version);
                    let n = groups.entry(key).or_insert_with(SkillCounts::default);
                    n.runs += 1;
                    n.completed += usize::from(completed);
                    n.succeeded += usize::from(step.succeeded);
                    if step.confidence.is_some() {
                        n.automatic += 1;
                        n.matched += usize::from(step.matched == Some(true));
                        n.mismatched += usize::from(step.matched == Some(false));
                    }
                    match turn.skill_review {
                        Some(Review::Helpful) => n.helpful += 1,
                        Some(
                            Review::Unhelpful
                            | Review::VerifyResult
                            | Review::CheckArguments
                            | Review::RespectDenial,
                        ) => n.corrections += 1,
                        _ => (),
                    }
                }
            }
        }
        groups
            .into_iter()
            .map(|((agent, model, name, version), counts)| SkillStats {
                agent: agent.clone(),
                model: model.clone(),
                name: name.clone(),
                version: version.clone(),
                counts,
            })
            .collect()
    }
}
