use super::*;

impl Ui {
    pub(super) fn open_evolution(self, model: String, enabled: bool) {
        self.edit(Edit::Evolution(model.clone()));
        if enabled {
            self.apply(Request::Evolution {
                model,
                action: EvolutionAction::Refresh,
            });
        }
    }

    pub(super) fn poll_training(self, model: String) {
        spawn_local(async move {
            TimeoutFuture::new(2500).await;
            if self.dialog.get_untracked() == Edit::Evolution(model.clone())
                && !self.pending.get_untracked()
            {
                self.apply(Request::Evolution {
                    model,
                    action: EvolutionAction::Refresh,
                });
            }
        });
    }
}

pub(super) fn panel(ui: Ui, id: String) -> impl IntoView {
    let (model, config, status) = ui.state.with_untracked(|s| {
        (
            s.data
                .models
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.name.clone())
                .unwrap_or_default(),
            s.data.evolution.get(&id).cloned(),
            s.evolution.get(&id).cloned().unwrap_or_default(),
        )
    });
    let enabled = config.as_ref().is_some_and(|c| c.enabled);
    let content = if enabled {
        dashboard(ui, id, status).into_any()
    } else {
        setup(ui, id, config).into_any()
    };
    view! {<div class="learning evolution">
        <div class="learn-heading">{icon("trend")}<b class="cut">{model}</b>
            <span class:enabled=enabled>{if enabled{tr(TextKey::On)}else{tr(TextKey::Off)}}</span>
        </div>
        {content}
    </div>}
}

fn setup(ui: Ui, id: String, config: Option<EvolutionConfig>) -> impl IntoView {
    let fixed = config.is_some();
    let saved = config.unwrap_or_default();
    let target = RwSignal::new(saved.target);
    let mps = RwSignal::new(saved.mps);
    let hint = RwSignal::new(None::<EvolutionHint>);
    if !fixed {
        let model = id.clone();
        spawn_local(async move {
            match call::<EvolutionHint>(Request::InspectEvolution { model }).await {
                Ok(info) => {
                    if let Some(path) = &info.directory {
                        target.try_update(|value| {
                            if value.is_empty() {
                                value.clone_from(path)
                            }
                        });
                    }
                    hint.try_set(Some(info));
                }
                Err(e) => {
                    if hint.try_set(Some(EvolutionHint::default())).is_none() {
                        ui.error.set(e);
                    }
                }
            }
        });
    }
    let reset = id.clone();
    view! {
        <form on:submit=move|e|{
            e.prevent_default();
            ui.apply(Request::Evolution{model:id.clone(),action:EvolutionAction::Enable{
                target:target.get_untracked(),mps:mps.get_untracked()
            }})
        }>
            <small>{tr(TextKey::EvolutionHint)}</small>
            {move||hint.get().map(|info| {
                if info.glimmer && info.directory.is_none() {
                    view!{<div class="notice evo-hint">
                        <b>{if info.inference_export {tr(TextKey::GlimmerPackageFound)} else {tr(TextKey::GlimmerWeightsRequired)}}</b>
                        <small>{tr(TextKey::InferenceWeightsHint)}</small>
                        <details><summary>{tr(TextKey::PrepareWeights)}</summary>
                            <small>{tr(TextKey::DownloadWeightsHint)}</small>
                            <code>"hf download meta-models/Muse-Glimmer-1.5-30B"</code>
                        </details>
                    </div>}.into_any()
                } else if info.directory.is_some() {
                    view!{<small>{tr(TextKey::CachedWeightsHint)}</small>}.into_any()
                } else {
                    view!{<small>{tr(TextKey::WeightsDirectoryHint)}</small>}.into_any()
                }
            })}
            <label>{tr(TextKey::ModelWeightsDirectory)}<input required readonly=fixed placeholder=tr(TextKey::WeightsPathPlaceholder)
                prop:value=move||target.get() on:input=move|e|target.set(event_target_value(&e))/></label>
            <label class="inline"><input type="checkbox" prop:checked=mps.get_untracked()
                on:change=move|e|mps.set(event_target_checked(&e))/>{tr(TextKey::UseAppleGpu)}</label>
            <small>{tr(TextKey::EnableEvolutionHint)}</small>
            <button class="primary save" type="submit" disabled=move||ui.pending.get() || target.get().trim().is_empty()>
                {move||if ui.pending.get(){tr(TextKey::CheckingTrainingEnvironment)}else{tr(TextKey::EnableEvolution)}}
            </button>
            {fixed.then(||view!{<button type="button" class="erase" disabled=move||ui.pending.get()
                on:click=move|_|ui.edit(Edit::ConfirmEvolution(reset.clone(),EvolutionAction::Reset))>
                {icon("delete")}{tr(TextKey::ClearEvolutionData)}</button>})}
        </form>
    }
}

fn dashboard(ui: Ui, id: String, status: EvolutionStatus) -> impl IntoView {
    let route = match status.route.as_str() {
        "active" => tr(TextKey::Published),
        "canary" => tr(TextKey::CanaryPercentage),
        "rollback" => tr(TextKey::RevertedToOriginal),
        "base" => tr(TextKey::OriginalModelService),
        _ => tr(TextKey::WaitingForStatus),
    };
    let ready =
        !status.running && status.route != "canary" && status.fresh >= 100 && status.holdout >= 20;
    let has_release = status.current.is_some();
    let version = status
        .current
        .as_deref()
        .map(|s| s.chars().take(8).collect::<String>());
    let last = match status.latest.as_str() {
        "rejected" => tr(TextKey::FailedValidation),
        "active" => tr(TextKey::Published),
        "rollback" => tr(TextKey::RolledBack),
        "canary" => tr(TextKey::Canary),
        _ => tr(TextKey::Unpublished),
    };
    let import = id.clone();
    let train = id.clone();
    let rollback = id.clone();
    let refresh = id.clone();
    view! {
        <small>{tr(TextKey::TrainingRequirements)}</small>
        <dl class="learn-counts">
            <div><dt>{tr(TextKey::TotalTrainingSamples)}</dt><dd>{status.train}</dd></div>
            <div><dt>{tr(TextKey::NewTrainingSamples)}</dt><dd>{status.fresh}</dd></div>
            <div><dt>{tr(TextKey::IndependentEvaluation)}</dt><dd>{status.holdout}</dd></div>
        </dl>
        <dl class="learn-info">
            <div><dt>{tr(TextKey::TrainingMethod)}</dt><dd>{tr(TextKey::CurrentModelLora)}</dd></div>
            {(!status.program.is_empty()).then(||view!{<div><dt>{tr(TextKey::TrainingInstructions)}</dt><dd>{status.display_program()}</dd></div>})}
            <div><dt>{tr(TextKey::CurrentService)}</dt><dd>{route}</dd></div>
            {version.map(|v|view!{<div><dt>{tr(TextKey::AdapterVersion)}</dt><dd>{v}</dd></div>})}
            {has_release.then(||view!{<div><dt>{tr(TextKey::RoundValidation)}</dt><dd>{tr(FormatKey::ReleaseRatings { reviewed: status.reviewed, accepted: status.accepted })}</dd></div>})}
            {(status.versions>0).then(||view!{<div><dt>{tr(TextKey::LatestTraining)}</dt><dd>{tr(FormatKey::TrainingResult { last, passed: status.passed, evaluated: status.evaluated, regressions: status.regressions })}</dd></div>})}
        </dl>
        {(!status.message.is_empty()).then(||view!{<p role="status">{i18n::message(&status.message)}</p>})}
        <small>{tr(TextKey::ReleaseCriteria)}</small>
        <div class="evo-controls">
            <button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ImportSamples(import.clone()))>{icon("doc")}{tr(TextKey::ImportSamples)}</button>
            <button class="primary" disabled=move||!ready || ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmEvolution(train.clone(),EvolutionAction::Train))>
                {if status.running{tr(TextKey::TrainingAndEvaluating)}else{tr(TextKey::StartTraining)}}</button>
        </div>
        <div class="learn-actions">
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Evolution{model:refresh.clone(),action:EvolutionAction::Refresh})>{tr(TextKey::RefreshStatus)}</button>
            {has_release.then(||view!{<button disabled=move||ui.pending.get()||status.running on:click=move|_|ui.edit(Edit::ConfirmEvolution(rollback.clone(),EvolutionAction::Rollback))>{tr(TextKey::RollbackModel)}</button>})}
            <button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmEvolution(id.clone(),EvolutionAction::Disable))>{tr(TextKey::DisableEvolution)}</button>
        </div>
    }
}

pub(super) fn import_form(ui: Ui, model: String) -> impl IntoView {
    let data = RwSignal::new(String::new());
    view! {
        <form on:submit=move|e|{
            e.prevent_default();
            ui.apply(Request::Evolution{model:model.clone(),action:EvolutionAction::Import{jsonl:data.get_untracked()}})
        }>
            <small>{tr(TextKey::ImportSamplesHint)}</small>
            <small>{tr(TextKey::ToolSampleHint)}</small>
            <code class="tool-example">{tr(TextKey::ToolCallExample)}</code>
            <label>{tr(TextKey::ReviewedSamples)}<textarea required rows=7 placeholder=tr(TextKey::ReferenceAnswerExample) on:input=move|e|data.set(event_target_value(&e))></textarea></label>
            <label class="inline"><input type="checkbox" required/>{tr(TextKey::ReviewAuthorization)}</label>
            <button class="primary save" type="submit" disabled=move||ui.pending.get()>{tr(TextKey::ConfirmImport)}</button>
        </form>
    }
}

pub(super) fn confirm(ui: Ui, model: String, action: EvolutionAction) -> impl IntoView {
    let training = matches!(action, EvolutionAction::Train);
    let use_agent = RwSignal::new(training);
    let (details, label) = match &action {
        EvolutionAction::Capture { .. } => (
            tr(TextKey::TrainingConsentHint),
            tr(TextKey::AuthorizeTraining),
        ),
        EvolutionAction::Disable => (
            tr(TextKey::DisableEvolutionHint),
            tr(TextKey::ConfirmDisable),
        ),
        EvolutionAction::Reset => (
            tr(TextKey::ClearEvolutionWarning),
            tr(TextKey::ConfirmClearEvolution),
        ),
        EvolutionAction::Rollback => (tr(TextKey::RollbackModelHint), tr(TextKey::ConfirmRollback)),
        _ => (tr(TextKey::TrainModelHint), tr(TextKey::ConfirmTraining)),
    };
    view! {
        <form on:submit=move|e|{
            e.prevent_default();
            let action = if training && use_agent.get_untracked() {
                EvolutionAction::TrainWithAgent
            } else {
                action.clone()
            };
            ui.apply(Request::Evolution{model:model.clone(),action})
        }>
            <p>{details}</p>
            {training.then(||view!{
                <label class="inline"><input type="checkbox" prop:checked=use_agent.get_untracked()
                    disabled=move||ui.pending.get()
                    on:change=move|e|use_agent.set(event_target_checked(&e))/>{tr(TextKey::GenerateTrainingInstructions)}</label>
                <small>{move||if use_agent.get(){
                    tr(TextKey::TrainingInstructionsHint)
                }else{
                    tr(TextKey::FixedTrainingParameters)
                }}</small>
            })}
            <button class="primary save" type="submit" disabled=move||ui.pending.get()>
                {move||if training && use_agent.get() && ui.pending.get() {tr(TextKey::GeneratingInstructions)} else {label}}
            </button>
        </form>
    }
}
