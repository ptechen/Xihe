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
            <span class:enabled=enabled>{if enabled{"已开启"}else{"已关闭"}}</span>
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
            <small>"用你授权的问答微调当前模型，只训练 LoRA 适配器。原始权重保持不变。"</small>
            {move||hint.get().map(|info| {
                if info.glimmer && info.directory.is_none() {
                    view!{<div class="notice evo-hint">
                        <b>{if info.inference_export {"已找到 Glimmer 推理包（.pte）"} else {"需要 Glimmer 1.5 的训练权重"}}</b>
                        <small>"推理包只能用于对话。请提供同版本的 BF16 权重（约 59.6 GB）。智能体的经验学习不受影响。"</small>
                        <details><summary>"如何准备权重"</summary>
                            <small>"在终端使用 Hugging Face CLI 下载，完成后重新打开此面板，或粘贴已有目录。"</small>
                            <code>"hf download meta-models/Muse-Glimmer-1.5-30B"</code>
                        </details>
                    </div>}.into_any()
                } else if info.directory.is_some() {
                    view!{<small>"已找到本机缓存的模型目录，请核对权重版本。"</small>}.into_any()
                } else {
                    view!{<small>"请填写与模型 ID 对应的 Hugging Face 目录，需包含配置、分词器和 safetensors 权重。"</small>}.into_any()
                }
            })}
            <label>"当前模型权重目录"<input required readonly=fixed placeholder="输入本机 safetensors 目录的绝对路径"
                prop:value=move||target.get() on:input=move|e|target.set(event_target_value(&e))/></label>
            <label class="inline"><input type="checkbox" prop:checked=mps.get_untracked()
                on:change=move|e|mps.set(event_target_checked(&e))/>"使用 Apple GPU（MPS），否则使用 CPU"</label>
            <small>"开启后需单独授权样本并手动启动训练。评测通过后将分批试用。工具建议需在「记忆与学习 → 效果评测」另行开启。"</small>
            <button class="primary save" type="submit" disabled=move||ui.pending.get() || target.get().trim().is_empty()>
                {move||if ui.pending.get(){"检查环境和模型…"}else{"开启模型进化"}}
            </button>
            {fixed.then(||view!{<button type="button" class="erase" disabled=move||ui.pending.get()
                on:click=move|_|ui.edit(Edit::ConfirmEvolution(reset.clone(),EvolutionAction::Reset))>
                {icon("delete")}"清除进化数据"</button>})}
        </form>
    }
}

fn dashboard(ui: Ui, id: String, status: EvolutionStatus) -> impl IntoView {
    let route = match status.route.as_str() {
        "active" => "已发布",
        "canary" => "灰度试用 · 5% 会话",
        "rollback" => "已回退到原服务",
        "base" => "原模型服务",
        _ => "等待读取状态",
    };
    let ready =
        !status.running && status.route != "canary" && status.fresh >= 100 && status.holdout >= 20;
    let has_release = status.current.is_some();
    let version = status
        .current
        .as_deref()
        .map(|s| s.chars().take(8).collect::<String>());
    let last = match status.latest.as_str() {
        "rejected" => "未通过",
        "active" => "已发布",
        "rollback" => "已回滚",
        "canary" => "灰度试用",
        _ => "未发布",
    };
    let import = id.clone();
    let train = id.clone();
    let rollback = id.clone();
    let refresh = id.clone();
    view! {
        <small>"手动加入已获好评的问答，或导入独立审核样本。每轮至少需 100 条新增训练样本和 20 条独立评测样本。"</small>
        <dl class="learn-counts">
            <div><dt>"训练总数"</dt><dd>{status.train}</dd></div>
            <div><dt>"本轮新增"</dt><dd>{status.fresh}</dd></div>
            <div><dt>"独立评测"</dt><dd>{status.holdout}</dd></div>
        </dl>
        <dl class="learn-info">
            <div><dt>"训练方式"</dt><dd>"当前模型 · LoRA 微调"</dd></div>
            {(!status.program.is_empty()).then(||view!{<div><dt>"训练指令"</dt><dd>{status.program}</dd></div>})}
            <div><dt>"当前服务"</dt><dd>{route}</dd></div>
            {version.map(|v|view!{<div><dt>"适配器版本"</dt><dd>{v}</dd></div>})}
            {has_release.then(||view!{<div><dt>"本轮验证"</dt><dd>{format!("已评价 {}/20 · 认可 {}",status.reviewed,status.accepted)}</dd></div>})}
            {(status.versions>0).then(||view!{<div><dt>"最近一次训练"</dt><dd>{format!("{last} · 通过 {}/{} · 退步 {} 题",status.passed,status.evaluated,status.regressions)}</dd></div>})}
        </dl>
        {(!status.message.is_empty()).then(||view!{<p role="status">{status.message}</p>})}
        <small>"只为无工具的对话试用适配器。连续 20 条有效评价中至少 18 条获认可才会发布，否则自动回滚。"</small>
        <div class="evo-controls">
            <button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ImportSamples(import.clone()))>{icon("doc")}"导入样本"</button>
            <button class="primary" disabled=move||!ready || ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmEvolution(train.clone(),EvolutionAction::Train))>
                {if status.running{"训练与评测中…"}else{"开始训练"}}</button>
        </div>
        <div class="learn-actions">
            <button disabled=move||ui.pending.get() on:click=move|_|ui.apply(Request::Evolution{model:refresh.clone(),action:EvolutionAction::Refresh})>"刷新状态"</button>
            {has_release.then(||view!{<button disabled=move||ui.pending.get()||status.running on:click=move|_|ui.edit(Edit::ConfirmEvolution(rollback.clone(),EvolutionAction::Rollback))>"回滚模型"</button>})}
            <button disabled=move||ui.pending.get() on:click=move|_|ui.edit(Edit::ConfirmEvolution(id.clone(),EvolutionAction::Disable))>"关闭进化"</button>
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
            <small>"粘贴已脱敏的独立标准问答，每行一个 JSON 对象，最多 4 MB。按问题固定划分约 20% 用于独立评测。请勿粘贴聊天记录。"</small>
            <small>"工具示例可用以下格式，参数需脱敏。训练完成后在「记忆与学习 → 效果评测」开启调用建议。"</small>
            <code class="tool-example">{r#"{"question":"东京时间","tools":["world_clock"],"tool_call":{"name":"world_clock","arguments":{"zone":"Asia/Tokyo"}}}"#}</code>
            <label>"审核样本（JSONL）"<textarea required rows=7 placeholder=r#"{"question":"问题","answer":"标准答案"}"# on:input=move|e|data.set(event_target_value(&e))></textarea></label>
            <label class="inline"><input type="checkbox" required/>"已核对内容正确，且有权用于训练和评测"</label>
            <button class="primary save" type="submit" disabled=move||ui.pending.get()>"确认导入"</button>
        </form>
    }
}

pub(super) fn confirm(ui: Ui, model: String, action: EvolutionAction) -> impl IntoView {
    let training = matches!(action, EvolutionAction::Train);
    let use_agent = RwSignal::new(training);
    let (details, label) = match &action {
        EvolutionAction::Capture { .. } => (
            "确认这条问答内容正确且可用于训练？系统会遮盖部分常见敏感信息，请先人工核对。提交后会单独保存在本机，删除会话不会删除样本。",
            "授权加入训练集",
        ),
        EvolutionAction::Disable => (
            "关闭后立即停止本地训练，所有新对话恢复使用原模型服务。样本和版本会保留。",
            "确认关闭",
        ),
        EvolutionAction::Reset => (
            "永久删除此连接的训练集、评测集和适配器版本？原模型文件和对话会保留。",
            "确认清除",
        ),
        EvolutionAction::Rollback => (
            "将此连接回滚到上一版本。若无上一版本，将使用原模型服务。",
            "确认回滚",
        ),
        _ => (
            "将在本机加载当前模型，使用授权样本训练并评测 LoRA 适配器。评测通过后，5% 的适用会话将进入灰度试用，包含已开启的工具建议。",
            "确认训练",
        ),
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
                    on:change=move|e|use_agent.set(event_target_checked(&e))/>"由本机训练 Agent 生成训练指令"</label>
                <small>{move||if use_agent.get(){
                    "当前模型根据结构、设备、已有适配器和样本数量选择训练层、秩与学习率。生成时不发送样本。指令通过检查和合成数据试跑后才开始训练。"
                }else{
                    "使用固定参数训练，不请求模型生成指令。"
                }}</small>
            })}
            <button class="primary save" type="submit" disabled=move||ui.pending.get()>
                {move||if training && use_agent.get() && ui.pending.get() {"正在生成并校验指令…"} else {label}}
            </button>
        </form>
    }
}
