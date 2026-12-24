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
                        format!("专属技能 · 第 {} 版", revision.saturating_add(1))
                    }
                    SkillVersion::Package { id, digest } => {
                        let source = s
                            .data
                            .addons
                            .iter()
                            .find(|p| p.id == *id)
                            .map_or("已卸载扩展", |p| p.info.name.as_str());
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
          <summary>{format!("技能效果 · {} 个版本 · {total} 次调用",rows.len())}</summary>
          <small>"当前智能体和模型的会话记录。命中率和误触发率仅统计你标记过的自动匹配。任务成功要求整轮完成且无工具错误，回答反馈按整轮归入各参与技能。"</small>
          {rows.is_empty().then(||view!{<p>"调用后会在这里按版本显示结果。可用 /技能一+技能二 串联任务。"</p>})}
          {rows.into_iter().map(|(name,version,n)|{
              let rated=n.matched+n.mismatched;
              view!{
                <section>
                  <b>{format!("/{name}")}<small>{version}</small></b>
                  <div class="skill-metrics">
                    <span>"调用次数"<strong>{format!("{} 次 · 自动 {}",n.runs,n.automatic)}</strong></span>
                    <span>"命中率"<strong>{ratio(n.matched,rated)}</strong></span>
                    <span>"误触发率"<strong>{ratio(n.mismatched,rated)}</strong></span>
                    <span>"任务成功率"<strong>{ratio(n.completed,n.runs)}</strong></span>
                  </div>
                  <small>{format!("本步成功 {} 次 · 有帮助 {} 次 · 负评或纠正 {} 次 · 未标记匹配 {} 次",n.succeeded,n.helpful,n.corrections,n.automatic-rated)}</small>
                </section>
              }
          }).collect_view()}
        </details>
    }
}
