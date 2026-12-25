use super::*;

fn ratio(n: usize, total: usize) -> String {
    if total == 0 {
        return "—".into();
    }
    format!("{:.0}% · {n}/{total}", 100. * n as f64 / total as f64)
}

pub(super) fn panel(ui: Ui) -> impl IntoView {
    let agent = ui.current();
    let rows = ui.state.with(|s| {
        s.skill_stats
            .iter()
            .filter(|r| r.agent == agent.id && r.model == agent.model)
            .map(|row| {
                let version = match &row.version {
                    SkillVersion::Desk { revision, .. } => {
                        tr(FormatKey::PrivateSkillVersion(revision.saturating_add(1)))
                    }
                    SkillVersion::Package { id, digest } => {
                        let source = s.data.addons.iter().find(|p| p.id == *id).map_or_else(
                            || tr(TextKey::UninstalledExtension).to_owned(),
                            |p| p.info.display_name(),
                        );
                        format!("{source} · {}", digest.chars().take(12).collect::<String>())
                    }
                };
                (row.name.clone(), version, row.counts.clone())
            })
            .collect::<Vec<_>>()
    });
    let total: usize = rows.iter().map(|(_, _, n)| n.runs).sum();
    view! {
        <details class="consult skill-stats">
          <summary>{tr(FormatKey::SkillPerformance { versions: rows.len(), total })}</summary>
          <small>{tr(TextKey::RunStatsHint)}</small>
          {rows.is_empty().then(||view!{<p>{tr(TextKey::EmptyStatsHint)}</p>})}
          {rows.into_iter().map(|(name,version,n)|{
              let rated=n.matched+n.mismatched;
              view!{
                <section>
                  <b>{format!("/{name}")}<small>{version}</small></b>
                  <div class="skill-metrics">
                    <span>{tr(TextKey::InvocationCount)}<strong>{tr(FormatKey::CallCounts { calls: n.runs, automatic: n.automatic })}</strong></span>
                    <span>{tr(TextKey::MatchRate)}<strong>{ratio(n.matched,rated)}</strong></span>
                    <span>{tr(TextKey::FalseTriggerRate)}<strong>{ratio(n.mismatched,rated)}</strong></span>
                    <span>{tr(TextKey::TaskSuccessRate)}<strong>{ratio(n.completed,n.runs)}</strong></span>
                  </div>
                  <small>{tr(FormatKey::SkillOutcomes { successes: n.succeeded, helpful: n.helpful, corrections: n.corrections, unrated: n.automatic-rated })}</small>
                </section>
              }
          }).collect_view()}
        </details>
    }
}
