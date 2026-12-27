use super::*;
use approval::approval;
fn rate_match(ui: Ui, index: usize, usage: &SkillUse) -> AnyView {
    if usage.confidence.is_none() {
        return ().into_any();
    }
    if let Some(correct) = usage.matched {
        return view!{<small class="trace">{if correct{tr(TextKey::RatedCorrectMatch)}else{tr(TextKey::RatedFalseTrigger)}}</small>}.into_any();
    }
    let room = ui.session.room.get_untracked();
    let rate = move |matched| {
        ui.apply(Request::RateSkill {
            room: room.clone(),
            index,
            matched,
        })
    };
    let hit = rate.clone();
    view! {
        <div class="match-verdict">
            <span>{tr(FormatKey::RateSkill(&usage.name))}</span>
            <button disabled=move||ui.pending.get() on:click=move|_|hit(true)>{tr(TextKey::CorrectMatch)}</button>
            <button disabled=move||ui.pending.get() on:click=move|_|rate(false)>{tr(TextKey::FalseTrigger)}</button>
        </div>
    }
    .into_any()
}

pub(super) fn entry(turn: Turn, index: Option<usize>, ui: Ui) -> impl IntoView {
    let active = index.is_none();
    let timeline = trajectory::timeline(ui, &turn, index);
    let rating = index
        .zip(turn.skill_uses.first())
        .map(|(i, u)| rate_match(ui, i, u));
    let feedback = index
        .zip(turn.experience)
        .and_then(|(i, seq)| learning::feedback(ui, i, seq));
    let release = turn
        .evolution
        .as_ref()
        .and_then(|e| e.release.as_ref())
        .map(|v| {
            tr(FormatKey::LocalAdapter(
                &v.chars().take(8).collect::<String>(),
            ))
        });
    let name = ui.current().display_name();
    let tool_log = turn.tools.join("  ·  ");
    let recalled = turn.recalled.join(" · ");
    let has_error = !turn.error.is_empty();
    let retry = turn.question.clone();
    let mode = turn.mode;
    let can_execute = mode == PermissionMode::Plan
        && !has_error
        && !turn.answer.is_empty()
        && index.is_some()
        && ui.current().scene != Scene::Isolated
        && !matches!(
            turn.trace.first(),
            Some(RunEvent::Started {
                scene: Scene::Isolated,
                ..
            })
        )
        && turn.model == ui.current().model
        && ui.state.with(|s| {
            s.data
                .rooms
                .iter()
                .find(|r| r.id == ui.session.room.get())
                .is_some_and(|r| !s.busy.contains(&r.id) && r.turns.len().checked_sub(1) == index)
        });
    let execution_mode = move || match ui.permission_mode() {
        PermissionMode::Plan => PermissionMode::Manual,
        selected => selected,
    };
    view! {
        <article>
            <div class="question">{turn.question}</div>
            <div class="author"><img src="public/mark.svg" alt=""/>{name}
                {(mode!=PermissionMode::Manual).then(||view!{<small class="turn-mode" title=mode.hint()>{mode.label()}</small>})}
            </div>
            {release.map(|label|view!{<small class="trace">{icon("trend")}{label}</small>})}
            {(!tool_log.is_empty()).then(||view!{<small class="trace">{icon("plug")}{tool_log}</small>})}
            {turn.skill_log.into_iter().map(|line|view!{<small class="trace">{icon("skill")}{line.skill_log()}</small>}).collect_view()}
            {turn.mcp_log.into_iter().map(|line|view!{<small class="trace">{line.mcp_log()}</small>}).collect_view()}
            {active.then_some(turn.approval).flatten().map(|a|approval(ui,a))}
            {(!turn.progress.is_empty()).then(||view!{<small role="status" class="trace">{turn.progress}</small>})}
            {turn.media.into_iter().filter_map(|m|{
                let src=format!("data:{};base64,{}",m.mime,m.data);
                match m.mime.as_str(){
                    "image/png"|"image/jpeg"|"image/gif"|"image/webp"=>Some(view!{<img class="mcp-media" src=src alt=tr(TextKey::ToolImage)/>}.into_any()),
                    "audio/wav"|"audio/mpeg"|"audio/ogg"|"audio/mp4"|"audio/webm"=>Some(view!{<audio controls preload="none" class="mcp-media" src=src></audio>}.into_any()),
                    _=>None,
                }
            }).collect_view()}
            {turn.artifacts.iter().map(|a|artifacts::card(ui,a)).collect_view()}
            {(!recalled.is_empty()).then(||view!{<small class="trace">{icon("book")}{tr(FormatKey::RecalledItems(&recalled))}</small>})}
            {turn.consulted.iter().enumerate().map(|(index, v)| {
                let path = turn.consulted.branch_path(index).unwrap_or_default();
                let stop = (active && v.status == BranchStatus::Running && v.stoppable).then(|| {
                    let key = v.stop_key();
                    view!{<button on:click=move|_|{
                        let room=ui.session.room.get_untracked();let peer=key.clone();
                        spawn_local(async move{if let Err(e)=call::<()>(Request::StopBranch{room,peer}).await{ui.error.set(e)}})
                    }>{tr(TextKey::StopBranch)}</button>}
                });
                view!{<details class="consult"><summary>{format!("{path} · {}",v.status.label())}</summary>
                    <b>{v.assignment.clone()}</b>{stop}<small>{v.tools.join(" → ")}</small>
                    {v.artifacts.iter().chain(&v.result_ref).map(|a|artifacts::card(ui,a)).collect_view()}
                    {v.output_schema.as_ref().map(|schema|view!{
                        <details class="consult-schema"><summary>{tr(TextKey::OutputSchema)}</summary><pre>{format!("{schema:#}")}</pre></details>
                    })}
                    {match v.result() {
                        Some(value) => view!{<pre>{format!("{value:#}")}</pre>}.into_any(),
                        None => view!{<p>{if v.status == BranchStatus::Failed { i18n::message(&v.reply) } else { v.reply.clone() }}</p>}.into_any()
                    }}
                </details>}
            }).collect_view()}
            {(!active&&!turn.answer.is_empty()).then(||attachments::speak(turn.answer.clone()))}
            <div class="answer">{turn.answer}{active.then(||view!{<i class="cursor"></i>})}</div>
            {has_error.then(||view!{<div class="issue">{i18n::message(&turn.error)}<button on:click=move|_|{ui.edited();ui.composer.text.set(retry.clone())}>{tr(TextKey::EditMessage)}</button></div>})}
            {can_execute.then(||view!{
                <button class="execute-plan" disabled=move||ui.pending.get()||ui.sending()||ui.busy()||!ui.composer.text.with(String::is_empty)||!ui.composer.image.with(String::is_empty)
                    on:click=move|_|{
                        ui.composer.mode.set(Some(untrack(execution_mode)));
                        ui.edited();ui.composer.text.set(tr(TextKey::ExecutePlanRequest).into());
                        ui.submit()
                    }>
                    {icon("right")}{tr(TextKey::ExecutePlan)}" · "{move||execution_mode().label()}
                </button>
            })}
            {timeline}
            {rating}
            {feedback}
        </article>
    }
}
