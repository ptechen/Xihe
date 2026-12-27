//! Aggregate persisted turns rather than incrementing a second counter on retries.
use super::*;
use crate::learning::ReviewConversion;
use std::collections::BTreeMap;

pub(in crate::workspace) trait SkillMetrics {
    fn skill_stats(&self) -> Result<Vec<SkillStats>>;
}

impl SkillMetrics for Workspace {
    fn skill_stats(&self) -> Result<Vec<SkillStats>> {
        let revision = self.version();
        if let Some((cached, stats)) = self.metrics.lock().map_err(|e| e.to_string())?.as_ref()
            && *cached == revision
        {
            return Ok(stats.clone());
        }
        let mut groups = BTreeMap::new();
        let usage = self.library()?.skill_usage()?;
        for (agent, fields) in usage {
            let turn: Turn = serde_json::from_value(fields).map_err(|_| "技能统计记录损坏")?;
            let completed = turn.error.is_empty() && turn.skill_uses.iter().all(|u| u.succeeded);
            for step in &turn.skill_uses {
                let key = (
                    agent.clone(),
                    turn.model.clone(),
                    step.name.clone(),
                    step.version.clone(),
                );
                let n = groups.entry(key).or_insert_with(SkillCounts::default);
                n.runs += 1;
                n.completed += usize::from(completed);
                n.succeeded += usize::from(step.succeeded);
                if step.confidence.is_some() {
                    n.automatic += 1;
                    n.matched += usize::from(step.matched == Some(true));
                    n.mismatched += usize::from(step.matched == Some(false));
                }
                match turn.skill_review.and_then(Review::acceptance) {
                    Some(true) => n.helpful += 1,
                    Some(false) => n.corrections += 1,
                    None => (),
                }
            }
        }
        let stats = groups
            .into_iter()
            .map(|((agent, model, name, version), counts)| SkillStats {
                agent,
                model,
                name,
                version,
                counts,
            })
            .collect::<Vec<_>>();
        *self.metrics.lock().map_err(|e| e.to_string())? = Some((revision, stats.clone()));
        Ok(stats)
    }
}
