//! eframe 界面：Warp 式块转录（命令卡片 + 退出码徽标）+ 活体终端网格。

mod settings;

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, vec2};
use xihe::agent::Decision;

use crate::blocks::{Block, BlockState};
use crate::config::ModelConfig;
use crate::engine::{self, EngineHandle, TerminalLink, UiCommand, UiEvent};
use crate::pty::{PtyMessage, PtySession};
use crate::terminal::{TermListener, TerminalState};

const FONT_SIZE: f32 = 14.0;
const ROWS: usize = 24;
const DEFAULT_FG: Color32 = Color32::from_rgb(0xd8, 0xde, 0xe9);
const DEFAULT_BG: Color32 = Color32::from_rgb(0x1a, 0x1b, 0x26);
const CARD_BG: Color32 = Color32::from_rgb(0x24, 0x28, 0x3b);

#[derive(PartialEq, Eq)]
enum TaskState {
    Idle,
    Running,
    Cancelling,
}

enum ApprovalState {
    Pending,
    Approved,
    Rejected,
    Cancelled,
}

/// agent 面板里的一条记录。
enum AgentEntry {
    /// 用户提问。
    User(String),
    /// 流式回答（逐段追加）。
    Stream(String),
    /// 最终回答。
    Answer(String),
    /// 一次工具调用的结果。
    Tool {
        name: String,
        ok: bool,
        output: String,
    },
    /// 一次待决/已决的审批。
    Approval {
        id: u64,
        command: String,
        decided: ApprovalState,
    },
    Cancelled,
    ModelChanged,
    /// 错误。
    Error(String),
}

/// 终端应用。
pub struct XiheApp {
    session: PtySession,
    state: TerminalState,
    rx: Receiver<PtyMessage>,
    listener: TermListener,
    exited: bool,
    focus_id: egui::Id,
    engine: EngineHandle,
    model_config: ModelConfig,
    editor: Option<settings::ModelEditor>,
    block_tx: Option<tokio::sync::watch::Sender<Arc<Vec<Block>>>>,
    task: TaskState,
    agent_open: bool,
    agent_input: String,
    agent_log: Vec<AgentEntry>,
    learn: bool,
    frames: std::collections::VecDeque<f32>,
    health: Option<xihe::RuntimeHealth>,
    cluster_job: String,
    cluster_retry: String,
    cluster_watch: bool,
    cluster_pending: bool,
    cluster_poll: std::time::Instant,
    cluster_prompt: String,
    cluster_result: String,
    cursor: i64,
    workers_more: bool,
    workers: Vec<(String, u64)>,
    transitions: std::collections::VecDeque<String>,
    quality: std::collections::VecDeque<f32>,
    storage: String,
    review: Option<xihe::ExperienceId>,
    learned: Option<(xihe::LearningStats, Vec<String>)>,
}

impl XiheApp {
    /// 启动 shell 并创建应用；`ctx` 用于 PTY 输出到达时唤醒 UI。
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let repaint_ctx = ctx.clone();
        let waker = Arc::new(move || repaint_ctx.request_repaint());
        let session =
            PtySession::spawn_with_waker(80, ROWS as u16, tx, Some(waker)).expect("spawn shell");
        let listener = TermListener::new(session.writer());
        let state = TerminalState::new(80, ROWS, listener.clone());
        let (block_tx, block_rx) = tokio::sync::watch::channel(Arc::new(Vec::new()));
        let model_config = ModelConfig::load();
        let engine = engine::spawn(
            model_config.clone(),
            Some(ctx.clone()),
            TerminalLink {
                writer: session.writer(),
                blocks: block_rx,
            },
        );
        Self {
            session,
            state,
            rx,
            listener,
            exited: false,
            focus_id: egui::Id::new("terminal"),
            engine,
            model_config,
            editor: None,
            block_tx: Some(block_tx),
            task: TaskState::Idle,
            agent_open: false,
            agent_input: String::new(),
            agent_log: Vec::new(),
            learn: false,
            frames: Default::default(),
            health: None,
            cluster_job: String::new(),
            cluster_retry: String::new(),
            cluster_watch: false,
            cluster_pending: false,
            cluster_poll: std::time::Instant::now(),
            cluster_prompt: String::new(),
            cluster_result: String::new(),
            cursor: 0,
            workers_more: false,
            workers: Default::default(),
            transitions: Default::default(),
            quality: Default::default(),
            storage: String::new(),
            review: None,
            learned: None,
        }
    }

    fn drain(&mut self) -> bool {
        let mut got = false;
        for _ in 0..256 {
            match self.rx.try_recv() {
                Ok(PtyMessage::Bytes(bytes)) => {
                    self.state.advance(&bytes);
                    got = true;
                }
                Ok(PtyMessage::Exit) => {
                    self.exited = true;
                    got = true;
                }
                Err(_) => break,
            }
        }
        got
    }

    fn publish_blocks(&mut self) {
        let Some(tx) = self.block_tx.as_ref() else {
            return;
        };
        let blocks = self.state.blocks();
        let partial = self.state.partial_input();
        tx.send_if_modified(|snapshot| {
            match (blocks.last(), snapshot.last()) {
                (Some(now), Some(old)) if now.id == old.id && now.state == old.state => {
                    // 工具只在结束时读取输出。编辑命令时复用所有已完成块和当前字符串。
                    if now.state != BlockState::Input
                        || old.command.strip_prefix(&now.command) == Some(partial)
                    {
                        return false;
                    }
                    let current = Arc::make_mut(snapshot).last_mut().expect("an input block");
                    current.command.clear();
                    current.command.push_str(&now.command);
                    current.command.push_str(partial);
                    return true;
                }
                (None, None) => return false,
                _ => {}
            }
            // Blocks 只会追加块或修改末块。一次刷新可能跨过命令结束和下一条提示符。
            let published = Arc::make_mut(snapshot);
            if published
                .last()
                .is_some_and(|last| last.state != BlockState::Done)
            {
                published.pop();
            }
            published.truncate(blocks.len());
            published.extend_from_slice(&blocks[published.len()..]);
            if let Some(last) = published.last_mut() {
                last.command.push_str(partial);
            }
            true
        });
        if self.exited {
            self.block_tx.take();
        }
    }

    fn finish_task(&mut self) {
        self.task = TaskState::Idle;
        for entry in self.agent_log.iter_mut().rev() {
            match entry {
                AgentEntry::User(_) => break,
                AgentEntry::Approval { decided, .. }
                    if matches!(decided, ApprovalState::Pending) =>
                {
                    *decided = ApprovalState::Cancelled;
                }
                _ => {}
            }
        }
    }

    fn drain_engine(&mut self) {
        while let Ok(event) = self.engine.events.try_recv() {
            match event {
                UiEvent::Cluster(message) => {
                    self.cluster_pending = false;
                    if let Ok(page) = serde_json::from_str::<serde_json::Value>(&message)
                        && let Some(cursor) = page["cursor"].as_i64()
                    {
                        self.cursor = cursor;
                        self.workers_more = page["workers_more"] == true;
                        if page["gap"] == true {
                            self.transitions.clear();
                            self.cluster_result =
                                "Earlier events expired. Showing retained events.".into();
                        }
                        self.workers = page["workers"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|node| {
                                Some((node["name"].as_str()?.to_owned(), node["running"].as_u64()?))
                            })
                            .collect();
                        for event in page["events"].as_array().into_iter().flatten() {
                            self.transitions.push_back(format!(
                                "#{} · {} · {}",
                                event["seq"],
                                event["state"].as_str().unwrap_or("?"),
                                event["worker"].as_str().unwrap_or("queue")
                            ));
                            if self.transitions.len() > 12 {
                                self.transitions.pop_front();
                            }
                        }
                        if page["more"] == true {
                            self.cluster_poll = std::time::Instant::now();
                        }
                    } else {
                        self.cluster_result = message;
                    }
                }
                UiEvent::Storage(message) => self.storage = message,
                UiEvent::Learning { stats, skill, key } if self.learn => {
                    if stats.reviewed > 0
                        && self.learned.as_ref().is_none_or(|(old, _)| {
                            old.reviewed != stats.reviewed || old.accepted != stats.accepted
                        })
                    {
                        self.quality
                            .push_back(stats.accepted as f32 / stats.reviewed as f32);
                        if self.quality.len() > 48 {
                            self.quality.pop_front();
                        }
                    }
                    self.review = key;
                    self.learned = Some((stats, skill));
                }
                UiEvent::Stream { text, .. } => {
                    if let Some(AgentEntry::Stream(buffer)) = self.agent_log.last_mut() {
                        buffer.push_str(&text);
                    } else {
                        self.agent_log.push(AgentEntry::Stream(text));
                    }
                }
                UiEvent::Answer { text, .. } => {
                    if matches!(self.agent_log.last(), Some(AgentEntry::Stream(_))) {
                        self.agent_log.pop();
                    }
                    self.agent_log.push(AgentEntry::Answer(text));
                }
                UiEvent::ToolFinished {
                    name, ok, output, ..
                } => {
                    self.agent_log.push(AgentEntry::Tool { name, ok, output });
                }
                UiEvent::ApprovalNeeded { id, call, .. } => {
                    let command = call
                        .arguments
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(unknown)")
                        .to_string();
                    self.agent_log.push(AgentEntry::Approval {
                        id,
                        command,
                        decided: ApprovalState::Pending,
                    });
                }
                UiEvent::EpisodeDone {
                    reason,
                    last_frame_ms,
                    health,
                    ..
                } => {
                    self.health = Some(health);
                    if let Some(ms) = last_frame_ms {
                        if self.frames.len() == 48 {
                            self.frames.pop_front();
                        }
                        self.frames.push_back(ms);
                    }

                    self.finish_task();
                    if matches!(reason, xihe::StopReason::Stopped { .. }) {
                        self.agent_log.push(AgentEntry::Cancelled);
                    }
                }
                UiEvent::Error(text) => {
                    self.finish_task();
                    self.agent_log.push(AgentEntry::Error(text));
                }
                _ => {}
            }
        }
    }

    fn learning_bar(&mut self, ui: &mut egui::Ui) {
        if let Some(last) = self.frames.back() {
            ui.collapsing(
                format!("Last frame {last:.2} ms · includes waiting"),
                |ui| {
                    if let Some(h) = self.health {
                        ui.label(format!(
                            "{} tasks · P95 {} ms · {} failures in last {}",
                            h.tasks, h.p95_ms, h.failures, h.window
                        ));
                        let c = h.counters;
                        ui.label(format!(
                            "{} model calls · {} tokens · {} tools · {} refusals",
                            c.model_calls,
                            c.tokens(),
                            c.tool_calls,
                            c.tool_refusals
                        ));
                        if h.alert {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                "P95 over 60 s or more than 10% unsuccessful tasks",
                            );
                        }
                    }
                    let max = self.frames.iter().copied().fold(0.01f32, f32::max);
                    let (area, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 36.),
                        egui::Sense::hover(),
                    );
                    let step = area.width() / 48.;
                    for (i, &ms) in self.frames.iter().enumerate() {
                        let x = area.left() + step * i as f32;
                        let rect = egui::Rect::from_min_max(
                            egui::pos2(x, area.bottom() - ms / max * area.height()),
                            egui::pos2(x + step * 0.8, area.bottom()),
                        );
                        ui.painter()
                            .rect_filled(rect, 1., ui.visuals().hyperlink_color);
                    }
                    ui.weak(format!("Last frame per task · peak {max:.2} ms"));
                },
            );
        }
        if (std::env::var_os("XIHE_CLUSTER_DB").is_some()
            || std::env::var_os("XIHE_CLUSTER_REMOTE").is_some())
            && let Ok(cap) = std::env::var("XIHE_CLUSTER_CAPABILITY")
        {
            use xihe::agent_cluster::ClusterAction;
            ui.collapsing(format!("Cluster · {cap}"), |ui| {
                ui.add_enabled_ui(matches!(self.task, TaskState::Idle), |ui| {
                    let monitor = std::env::var("XIHE_CLUSTER_MONITOR").as_deref() == Ok("1");
                    ui.checkbox(
                        &mut self.cluster_watch,
                        if monitor {
                            "Watch workers and events"
                        } else {
                            "Monitor job or capacity every 3 s"
                        },
                    );
                    if self.cluster_watch && matches!(self.task, TaskState::Idle) {
                        let now = std::time::Instant::now();
                        if !self.cluster_pending && now >= self.cluster_poll {
                            let action = if monitor {
                                ClusterAction::Monitor { after: self.cursor }
                            } else if self.cluster_job.trim().is_empty() {
                                ClusterAction::Capacity
                            } else {
                                ClusterAction::Status {
                                    id: self.cluster_job.clone(),
                                }
                            };
                            self.cluster_pending = self
                                .engine
                                .commands
                                .send(UiCommand::Cluster(action))
                                .is_ok();
                            self.cluster_poll =
                                now + std::time::Duration::from_secs(if monitor { 1 } else { 3 });
                        }
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_secs(1));
                    }
                    if ui.button("Refresh capacity").clicked() {
                        let _ = self
                            .engine
                            .commands
                            .send(UiCommand::Cluster(ClusterAction::Capacity));
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.cluster_job).hint_text("Job ID"));
                    if ui.button("Check status").clicked() {
                        let _ =
                            self.engine
                                .commands
                                .send(UiCommand::Cluster(ClusterAction::Status {
                                    id: self.cluster_job.clone(),
                                }));
                    }
                    let manage = std::env::var("XIHE_CLUSTER_MANAGE").as_deref() == Ok("1");
                    if (manage || std::env::var("XIHE_CLUSTER_CANCEL").as_deref() == Ok("1"))
                        && ui
                            .add_enabled(
                                !self.cluster_job.is_empty(),
                                egui::Button::new("Cancel job"),
                            )
                            .clicked()
                    {
                        let _ =
                            self.engine
                                .commands
                                .send(UiCommand::Cluster(ClusterAction::Cancel {
                                    id: self.cluster_job.clone(),
                                }));
                    }
                    if manage || std::env::var("XIHE_CLUSTER_RETRY").as_deref() == Ok("1") {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cluster_retry)
                                .hint_text("New job ID"),
                        );
                        ui.weak("Retry may repeat external effects.");
                        if ui
                            .add_enabled(
                                !self.cluster_job.is_empty()
                                    && !self.cluster_retry.is_empty()
                                    && self.cluster_job != self.cluster_retry,
                                egui::Button::new("Retry failed job"),
                            )
                            .clicked()
                        {
                            let _ = self.engine.commands.send(UiCommand::Cluster(
                                ClusterAction::Retry {
                                    id: self.cluster_job.clone(),
                                    new_id: self.cluster_retry.clone(),
                                },
                            ));
                        }
                    }
                    if std::env::var("XIHE_CLUSTER_SUBMIT").as_deref() == Ok("1") {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.cluster_prompt)
                                .hint_text("Worker request"),
                        );
                        if ui.button("Submit job").clicked() {
                            let _ = self.engine.commands.send(UiCommand::Cluster(
                                ClusterAction::Submit {
                                    id: self.cluster_job.clone(),
                                    prompt: self.cluster_prompt.clone(),
                                },
                            ));
                        }
                    }
                });
                if !self.workers.is_empty() || !self.transitions.is_empty() {
                    ui.label(format!("{} active workers", self.workers.len()));
                    egui::ScrollArea::vertical()
                        .id_salt("cluster-feed")
                        .max_height(160.)
                        .show(ui, |ui| {
                            if self.workers_more {
                                ui.weak("Showing the first 256 active workers");
                            }
                            for (name, running) in &self.workers {
                                ui.label(format!("{cap} → {name} · {running} running"));
                            }
                            ui.separator();
                            for row in self.transitions.iter().rev() {
                                ui.weak(row);
                            }
                        });
                }
                ui.label(&self.cluster_result);
            });
        }
        const HELP: &str = "Learn tool sequences from your reviews. Turning this off clears session guidance. Saved snapshots remain until deleted.";
        ui.add_enabled_ui(matches!(self.task, TaskState::Idle), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut self.learn, "Learn this session")
                    .on_hover_text(HELP)
                    .changed()
                {
                    self.review = None;
                    self.storage.clear();
                    self.learned = None;
                    self.quality.clear();
                    let _ = self.engine.commands.send(UiCommand::Learning(self.learn));
                }
                if let Some(key) = self.review {
                    let options = [
                        ("Helpful", xihe::Feedback::Accepted),
                        ("Incorrect", xihe::Feedback::Rejected),
                    ];
                    for (label, rating) in options {
                        if ui.small_button(label).clicked()
                            && self
                                .engine
                                .commands
                                .send(UiCommand::Review(key, rating))
                                .is_ok()
                        {
                            self.review = None;
                        }
                    }
                }
            });
            if let Some((stats, skill)) = &self.learned {
                ui.weak(format!(
                    "{} of {} reviewed answers accepted · {} skill reuses",
                    stats.accepted, stats.reviewed, stats.reused
                ));
                if let Some(last)=self.quality.back(){
                    ui.add(egui::ProgressBar::new(*last).text(format!("Acceptance {:.0}%",100.*last)));
                    let (rect,_)=ui.allocate_exact_size(vec2(ui.available_width(),28.),Sense::hover());
                    let width=rect.width()/48.;
                    for (i,x) in self.quality.iter().enumerate(){
                        let bar=Rect::from_min_size(egui::pos2(rect.left()+i as f32*width,rect.bottom()-x*rect.height()),vec2((width-1.).max(1.),x*rect.height()));
                        ui.painter().rect_filled(bar,1.,ui.visuals().hyperlink_color);
                    }
                }
                let mut auto=stats.adaptive_windows.is_some();
                if ui.checkbox(&mut auto,"Adapt skill thresholds").on_hover_text("After 16 reviews, raise evidence requirements if a quarter fail. A clean window moves them toward the original settings.").changed(){
                    let _=self.engine.commands.send(UiCommand::Adaptive(auto));
                }
                ui.weak(format!("Revision {} · discover after {} · validate after {}",stats.revision,stats.thresholds[0],stats.thresholds[1]));
                if let Some(n)=stats.validations{ui.weak(format!("Candidate passed {n} validation tasks"));}
                ui.weak(format!("{} tokens · {} promotions · {} rollbacks",stats.tokens,stats.promotions,stats.rollbacks));
                ui.horizontal_wrapped(|ui|{
                    for (label,cmd) in [("Save",UiCommand::SaveLearning),("Restore",UiCommand::LoadLearning),("Delete snapshot",UiCommand::ForgetLearning)]{
                        if ui.small_button(label).on_hover_text("Local learning snapshot for this launch directory and model. Restore replaces session reviews.").clicked(){
                            let _=self.engine.commands.send(cmd);
                        }
                    }
                });
                if !self.storage.is_empty(){ui.weak(&self.storage);}
                if !skill.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(skill.join(" → "));
                        if ui.small_button("Roll back").clicked() {
                            let _ = self.engine.commands.send(UiCommand::Rollback);
                        }
                    });
                }
            }
        });
    }

    fn draw_agent_panel(&mut self, ctx: &egui::Context) {
        if !self.agent_open {
            return;
        }
        egui::SidePanel::right("agent_panel")
            .resizable(true)
            .default_width(340.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.heading("Agent");
                    match self.task {
                        TaskState::Idle => {}
                        TaskState::Running => {
                            ui.spinner();
                            if ui.button("Cancel").clicked()
                                && self.engine.commands.send(UiCommand::Cancel).is_ok()
                            {
                                self.task = TaskState::Cancelling;
                            }
                        }
                        TaskState::Cancelling => {
                            ui.weak("Cancelling…");
                        }
                    }
                });
                if self.model_bar(ui) {
                    return;
                }
                ui.separator();
                self.learning_bar(ui);
                let mut ask = None;
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 40.0).max(0.0))
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for entry in &mut self.agent_log {
                            match entry {
                                AgentEntry::User(text) => {
                                    ui.colored_label(
                                        Color32::from_rgb(0x7a, 0xa2, 0xf7),
                                        format!("you: {text}"),
                                    );
                                }
                                AgentEntry::Stream(text) | AgentEntry::Answer(text) => {
                                    ui.label(text.as_str());
                                }
                                AgentEntry::Tool { name, ok, output } => {
                                    let color = if *ok {
                                        Color32::from_rgb(0x9e, 0xce, 0x6a)
                                    } else {
                                        Color32::from_rgb(0xf7, 0x76, 0x8e)
                                    };
                                    ui.colored_label(color, format!("tool {name}"));
                                    ui.label(
                                        egui::RichText::new(output.as_str())
                                            .monospace()
                                            .size(FONT_SIZE - 2.0),
                                    );
                                }
                                AgentEntry::Approval {
                                    id,
                                    command,
                                    decided,
                                } => {
                                    egui::Frame::new()
                                        .fill(CARD_BG)
                                        .corner_radius(6.0)
                                        .inner_margin(8.0)
                                        .show(ui, |ui| {
                                            ui.label(
                                                egui::RichText::new(format!("$ {command}"))
                                                    .monospace()
                                                    .strong(),
                                            );
                                            match decided {
                                                ApprovalState::Pending
                                                    if self.task == TaskState::Running =>
                                                {
                                                    ui.horizontal(|ui| {
                                                        if ui.button("Approve").clicked() {
                                                            let _ = self.engine.commands.send(
                                                                UiCommand::Decide {
                                                                    id: *id,
                                                                    decision: Decision::Approved,
                                                                },
                                                            );
                                                            *decided = ApprovalState::Approved;
                                                        }
                                                        if ui.button("Reject").clicked() {
                                                            let _ = self.engine.commands.send(
                                                                UiCommand::Decide {
                                                                    id: *id,
                                                                    decision: Decision::reject(
                                                                        "rejected in terminal",
                                                                    ),
                                                                },
                                                            );
                                                            *decided = ApprovalState::Rejected;
                                                        }
                                                    });
                                                }
                                                ApprovalState::Pending
                                                | ApprovalState::Cancelled => {
                                                    ui.weak("cancelled");
                                                }
                                                ApprovalState::Approved => {
                                                    ui.colored_label(
                                                        Color32::from_rgb(0x9e, 0xce, 0x6a),
                                                        "approved",
                                                    );
                                                }
                                                ApprovalState::Rejected => {
                                                    ui.colored_label(
                                                        Color32::from_rgb(0xf7, 0x76, 0x8e),
                                                        "rejected",
                                                    );
                                                }
                                            }
                                        });
                                }
                                AgentEntry::ModelChanged => {
                                    ui.separator();
                                    ui.weak("Model settings changed · New conversation");
                                }
                                AgentEntry::Cancelled => {
                                    ui.weak("Task cancelled");
                                }
                                AgentEntry::Error(text) => {
                                    ui.colored_label(
                                        Color32::from_rgb(0xf7, 0x76, 0x8e),
                                        text.as_str(),
                                    );
                                }
                            }
                            ui.add_space(4.0);
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut self.agent_input)
                        .desired_width((ui.available_width() - 55.0).max(50.0))
                        .hint_text("Ask the agent…")
                        .show(ui);
                    let enter = edit.response.lost_focus()
                        && ctx.input(|i| i.key_pressed(egui::Key::Enter));
                    let ready = self.task == TaskState::Idle
                        && !self.agent_input.trim().is_empty()
                        && self.model_config.validated().is_ok();
                    if ui.add_enabled(ready, egui::Button::new("Send")).clicked()
                        || (ready && enter)
                    {
                        ask = Some(std::mem::take(&mut self.agent_input));
                    }
                });
                if let Some(text) = ask
                    && !text.trim().is_empty()
                {
                    self.review = None;
                    self.agent_log.push(AgentEntry::User(text.clone()));
                    if self.engine.commands.send(UiCommand::Ask(text)).is_ok() {
                        self.task = TaskState::Running;
                    } else {
                        self.agent_log
                            .push(AgentEntry::Error("Agent engine offline".into()));
                    }
                }
            });
    }

    fn cell_metrics(&self, ctx: &egui::Context) -> (f32, f32) {
        let font = FontId::monospace(FONT_SIZE);
        ctx.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)))
    }

    fn sync_width(&mut self, ctx: &egui::Context) {
        let (cw, _) = self.cell_metrics(ctx);
        let width = ctx.available_rect().width() - 24.0;
        let cols = ((width / cw).floor() as usize).max(20);
        if cols != self.state.size().columns {
            let _ = self.session.resize(cols as u16, ROWS as u16);
            self.state.resize(cols, ROWS);
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        if self.exited || !ctx.memory(|m| m.has_focus(self.focus_id)) {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let mode = *self.state.term().mode();
        let app_cursor = mode.contains(TermMode::APP_CURSOR);
        let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
        let mut bytes = Vec::new();
        for event in events {
            match event {
                egui::Event::Text(text) => {
                    for c in text.chars() {
                        if !c.is_control() {
                            bytes.extend(c.to_string().as_bytes());
                        }
                    }
                }
                egui::Event::Paste(text) => {
                    if bracketed {
                        bytes.extend_from_slice(b"\x1b[200~");
                        bytes.extend_from_slice(text.as_bytes());
                        bytes.extend_from_slice(b"\x1b[201~");
                    } else {
                        bytes.extend_from_slice(text.as_bytes());
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if modifiers.shift && key == egui::Key::PageUp {
                        self.state.scroll(Scroll::PageUp);
                        continue;
                    }
                    if modifiers.shift && key == egui::Key::PageDown {
                        self.state.scroll(Scroll::PageDown);
                        continue;
                    }
                    if let Some(encoded) = encode_key(key, modifiers, app_cursor) {
                        bytes.extend(encoded);
                    }
                }
                _ => {}
            }
        }
        // 终端独占键盘：吃掉事件，避免 Tab 等被 egui 当作焦点导航。
        ctx.input_mut(|i| i.events.clear());
        if !bytes.is_empty() {
            let _ = self.session.write_input(&bytes);
            self.state.scroll(Scroll::Bottom);
        }
    }

    fn draw_grid(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (cw, ch) = self.cell_metrics(ctx);
        let size = self.state.size();
        let grid_size = vec2(size.columns as f32 * cw, size.screen_lines as f32 * ch);
        let (rect, response) = ui.allocate_exact_size(grid_size, Sense::click());
        if response.clicked() || ctx.memory(|m| m.focused().is_none()) {
            ctx.memory_mut(|m| m.request_focus(self.focus_id));
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, DEFAULT_BG);

        let content = self.state.term().renderable_content();
        let offset = content.display_offset as i32;
        let font = FontId::monospace(FONT_SIZE);
        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            if row < 0 || row >= size.screen_lines as i32 {
                continue;
            }
            let cell = &indexed.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            if cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let mut fg = resolve_color(cell.fg, bold, content.colors);
            let mut bg = match cell.bg {
                Color::Named(NamedColor::Background) => DEFAULT_BG,
                other => resolve_color(other, false, content.colors),
            };
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.6);
            }
            let wide = if cell.flags.contains(Flags::WIDE_CHAR) {
                2.0
            } else {
                1.0
            };
            let pos = rect.min + vec2(indexed.point.column.0 as f32 * cw, row as f32 * ch);
            if bg != DEFAULT_BG {
                painter.rect_filled(Rect::from_min_size(pos, vec2(cw * wide, ch)), 0.0, bg);
            }
            if cell.c != ' ' {
                painter.text(pos, Align2::LEFT_TOP, cell.c.to_string(), font.clone(), fg);
            }
        }

        if content.display_offset == 0 && content.cursor.shape != CursorShape::Hidden {
            let point = content.cursor.point;
            let row = point.line.0 + offset;
            if row >= 0 && row < size.screen_lines as i32 {
                let pos = rect.min + vec2(point.column.0 as f32 * cw, row as f32 * ch);
                let cell = self.state.term().grid()[point].clone();
                match content.cursor.shape {
                    CursorShape::Beam => {
                        painter.rect_filled(
                            Rect::from_min_size(pos, vec2(2.0, ch)),
                            0.0,
                            DEFAULT_FG,
                        );
                    }
                    CursorShape::Underline => {
                        painter.rect_filled(
                            Rect::from_min_size(pos + vec2(0.0, ch - 2.0), vec2(cw, 2.0)),
                            0.0,
                            DEFAULT_FG,
                        );
                    }
                    _ => {
                        painter.rect_filled(
                            Rect::from_min_size(pos, vec2(cw, ch)),
                            0.0,
                            DEFAULT_FG,
                        );
                        if cell.c != ' ' {
                            painter.text(
                                pos,
                                Align2::LEFT_TOP,
                                cell.c.to_string(),
                                font,
                                DEFAULT_BG,
                            );
                        }
                    }
                }
            }
        }
    }
}

impl eframe::App for XiheApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let got = self.drain();
        if got {
            self.publish_blocks();
        }
        self.drain_engine();
        self.handle_input(ctx);

        egui::TopBottomPanel::top("bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Xihe");
                ui.separator();
                ui.toggle_value(&mut self.agent_open, "Agent");
                let title = self.listener.title.lock().unwrap().clone();
                if !title.is_empty() {
                    ui.label(title);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.exited {
                        ui.colored_label(Color32::from_rgb(0xf7, 0x76, 0x8e), "shell exited");
                    }
                    let done = self
                        .state
                        .blocks()
                        .iter()
                        .filter(|b| b.state == BlockState::Done)
                        .count();
                    ui.label(format!("{done} blocks"));
                });
            });
        });

        self.draw_agent_panel(ctx);
        self.sync_width(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(DEFAULT_BG).inner_margin(12.0))
            .show(ctx, |ui| {
                self.draw_transcript(ui, ctx);
            });

        if got {
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.engine.commands.send(UiCommand::Shutdown);
    }
}

impl XiheApp {
    fn draw_transcript(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for block in self.state.blocks() {
                    if block.state == BlockState::Done && !block.command.trim().is_empty() {
                        draw_block(ui, block);
                        ui.add_space(6.0);
                    }
                }
                self.draw_grid(ui, ctx);
            });
    }
}

fn draw_block(ui: &mut egui::Ui, block: &Block) {
    egui::Frame::new()
        .fill(CARD_BG)
        .corner_radius(6.0)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!("$ {}", block.command.trim_end()))
                        .monospace()
                        .strong()
                        .color(DEFAULT_FG),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (text, color) = match block.exit_code {
                        Some(0) => ("exit 0".to_string(), Color32::from_rgb(0x9e, 0xce, 0x6a)),
                        Some(code) => (format!("exit {code}"), Color32::from_rgb(0xf7, 0x76, 0x8e)),
                        None => ("exit ?".to_string(), Color32::from_rgb(0x56, 0x5f, 0x89)),
                    };
                    ui.colored_label(color, text);
                });
            });
            if !block.output.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(block.output.trim_end_matches('\n'))
                        .monospace()
                        .size(FONT_SIZE - 1.0)
                        .color(Color32::from_rgb(0xa9, 0xb1, 0xd6)),
                );
            }
        });
}

fn encode_key(key: egui::Key, mods: egui::Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if mods.ctrl && !mods.alt && !mods.shift {
        if let Some(c) = letter(key) {
            return Some(vec![(c as u8) & 0x1f]);
        }
        return match key {
            egui::Key::Space => Some(vec![0]),
            egui::Key::Enter => Some(vec![b'\n']),
            egui::Key::Backspace => Some(vec![0x08]),
            _ => None,
        };
    }
    let mut out = Vec::new();
    if mods.alt
        && let Some(c) = letter(key)
    {
        out.push(0x1b);
        out.push(c as u8);
        return Some(out);
    }
    let modifier_code = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let csi = |final_byte: u8, numbered: bool| -> Vec<u8> {
        if modifier_code > 1 && numbered {
            format!("\x1b[1;{modifier_code}{}", final_byte as char).into_bytes()
        } else if app_cursor && matches!(final_byte, b'A' | b'B' | b'C' | b'D' | b'H' | b'F') {
            vec![0x1b, b'O', final_byte]
        } else {
            vec![0x1b, b'[', final_byte]
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modifier_code > 1 {
            format!("\x1b[{n};{modifier_code}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let encoded = match key {
        egui::Key::Enter => vec![b'\r'],
        egui::Key::Backspace => vec![0x7f],
        egui::Key::Tab if mods.shift => b"\x1b[Z".to_vec(),
        egui::Key::Tab => vec![b'\t'],
        egui::Key::Escape => vec![0x1b],
        egui::Key::ArrowUp => csi(b'A', true),
        egui::Key::ArrowDown => csi(b'B', true),
        egui::Key::ArrowRight => csi(b'C', true),
        egui::Key::ArrowLeft => csi(b'D', true),
        egui::Key::Home => csi(b'H', true),
        egui::Key::End => csi(b'F', true),
        egui::Key::Insert => tilde(2),
        egui::Key::Delete => tilde(3),
        egui::Key::PageUp => tilde(5),
        egui::Key::PageDown => tilde(6),
        _ => return None,
    };
    out.extend(encoded);
    Some(out)
}

fn letter(key: egui::Key) -> Option<char> {
    use egui::Key::*;
    Some(match key {
        A => 'a',
        B => 'b',
        C => 'c',
        D => 'd',
        E => 'e',
        F => 'f',
        G => 'g',
        H => 'h',
        I => 'i',
        J => 'j',
        K => 'k',
        L => 'l',
        M => 'm',
        N => 'n',
        O => 'o',
        P => 'p',
        Q => 'q',
        R => 'r',
        S => 's',
        T => 't',
        U => 'u',
        V => 'v',
        W => 'w',
        X => 'x',
        Y => 'y',
        Z => 'z',
        _ => return None,
    })
}

fn resolve_color(color: Color, bold: bool, colors: &Colors) -> Color32 {
    match color {
        Color::Spec(Rgb { r, g, b }) => Color32::from_rgb(r, g, b),
        Color::Indexed(i) => {
            let (r, g, b) = indexed_rgb(i);
            Color32::from_rgb(r, g, b)
        }
        Color::Named(named) => {
            if let Some(rgb) = colors[named] {
                return Color32::from_rgb(rgb.r, rgb.g, rgb.b);
            }
            let index = named as usize;
            match index {
                0..=15 => {
                    let i = if bold && index < 8 { index + 8 } else { index };
                    let (r, g, b) = ANSI_16[i];
                    Color32::from_rgb(r, g, b)
                }
                256 => DEFAULT_FG,
                257 => DEFAULT_BG,
                258 => DEFAULT_FG,
                259..=266 => {
                    let (r, g, b) = ANSI_16[index - 259];
                    Color32::from_rgb(r, g, b).gamma_multiply(0.6)
                }
                _ => DEFAULT_FG,
            }
        }
    }
}

fn indexed_rgb(i: u8) -> (u8, u8, u8) {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match i {
        0..=15 => ANSI_16[i as usize],
        16..=231 => {
            let i = i - 16;
            (
                LEVELS[(i / 36) as usize],
                LEVELS[((i % 36) / 6) as usize],
                LEVELS[(i % 6) as usize],
            )
        }
        _ => {
            let gray = 8 + (i - 232) * 10;
            (gray, gray, gray)
        }
    }
}

const ANSI_16: [(u8, u8, u8); 16] = [
    (0x15, 0x16, 0x1e),
    (0xf7, 0x76, 0x8e),
    (0x9e, 0xce, 0x6a),
    (0xe0, 0xaf, 0x68),
    (0x7a, 0xa2, 0xf7),
    (0xbb, 0x9a, 0xf7),
    (0x7d, 0xcf, 0xff),
    (0xa9, 0xb1, 0xd6),
    (0x41, 0x48, 0x68),
    (0xf7, 0x76, 0x8e),
    (0x9e, 0xce, 0x6a),
    (0xe0, 0xaf, 0x68),
    (0x7a, 0xa2, 0xf7),
    (0xbb, 0x9a, 0xf7),
    (0x7d, 0xcf, 0xff),
    (0xc0, 0xca, 0xf5),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn transcript_renders_block_cards_and_live_grid() {
        let ctx = egui::Context::default();
        let mut app = XiheApp::new(ctx.clone());
        app.session.write_input(b"echo render-test\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut found = false;
        while Instant::now() < deadline && !found {
            match app.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(PtyMessage::Bytes(bytes)) => app.state.advance(&bytes),
                Ok(PtyMessage::Exit) => break,
                Err(_) => {}
            }
            found = app
                .state
                .blocks()
                .iter()
                .any(|b| b.state == BlockState::Done && b.output.contains("render-test"));
        }
        assert!(found, "block should finish");

        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 700.0))),
            ..Default::default()
        };
        ctx.begin_pass(raw);
        egui::CentralPanel::default().show(&ctx, |ui| {
            app.draw_transcript(ui, &ctx);
        });
        let output = ctx.end_pass();
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("$ echo render-test")),
            "block card header missing; texts: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("render-test") && !t.starts_with('$')),
            "block output missing"
        );
        assert!(
            texts.iter().any(|t| t.contains("exit 0")),
            "exit badge missing"
        );
    }

    fn render_panel(
        ctx: &egui::Context,
        app: &mut XiheApp,
        events: Vec<egui::Event>,
    ) -> std::collections::HashMap<String, egui::Pos2> {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 700.0))),
                events,
                ..Default::default()
            },
            |ctx| app.draw_agent_panel(ctx),
        );
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect().center(),
                )),
                _ => None,
            })
            .collect::<std::collections::HashMap<_, _>>()
    }
    fn click_panel(ctx: &egui::Context, app: &mut XiheApp, pos: egui::Pos2) {
        for pressed in [true, false] {
            render_panel(
                ctx,
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
            );
        }
    }

    #[test]
    fn settings_panel_switches_to_local_without_sending_an_old_key() {
        use crate::config::ModelMode;
        let ctx = egui::Context::default();
        let mut app = XiheApp::new(ctx.clone());
        let (_tx, events) = tokio::sync::mpsc::unbounded_channel();
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.engine = EngineHandle { commands, events };
        app.agent_open = true;
        app.model_config = ModelConfig {
            mode: ModelMode::Remote,
            api_key: "test-key".into(),
            ..Default::default()
        };
        let _ = render_panel(&ctx, &mut app, vec![]);
        for label in ["Settings", "Local"] {
            let labels = render_panel(&ctx, &mut app, vec![]);
            assert!(!labels.contains_key("test-key"));
            click_panel(&ctx, &mut app, labels[label]);
        }
        let labels = render_panel(&ctx, &mut app, vec![]);
        assert!(labels.contains_key("API key (optional)"));
        assert!(labels.contains_key("Enter a model ID."));
        click_panel(&ctx, &mut app, labels["Model name on the server"]);
        render_panel(&ctx, &mut app, vec![egui::Event::Text("my-model".into())]);
        let labels = render_panel(&ctx, &mut app, vec![]);
        click_panel(&ctx, &mut app, labels["Apply"]);
        let UiCommand::Reconfigure(config) = rx.try_recv().unwrap() else {
            panic!("expected settings")
        };
        assert_eq!(config.mode, ModelMode::Local);
        assert_eq!(config.model, "my-model");
        assert!(config.api_key.is_empty());
        assert!(app.editor.is_none());
    }

    #[test]
    fn cancelling_from_the_panel_retires_approval_buttons_and_allows_another_turn() {
        let ctx = egui::Context::default();
        let mut app = XiheApp::new(ctx.clone());
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.engine = EngineHandle { commands, events };
        app.agent_open = true;
        app.task = TaskState::Running;
        app.agent_log.push(AgentEntry::Approval {
            id: 7,
            command: "ls".into(),
            decided: ApprovalState::Pending,
        });

        let _ = render_panel(&ctx, &mut app, vec![]);
        let labels = render_panel(&ctx, &mut app, vec![]);
        assert!(labels.contains_key("Approve"));
        click_panel(&ctx, &mut app, labels["Cancel"]);
        assert!(matches!(rx.try_recv(), Ok(UiCommand::Cancel)));
        assert!(app.task == TaskState::Cancelling);
        tx.send(UiEvent::EpisodeDone {
            last_frame_ms: None,
            health: Default::default(),
            reason: xihe::StopReason::Stopped {
                reason: "cancelled by user".into(),
            },
            snapshot: Default::default(),
        })
        .unwrap();
        app.drain_engine();
        let labels = render_panel(&ctx, &mut app, vec![]);
        assert!(labels.contains_key("Task cancelled"));
        assert!(!labels.contains_key("Approve") && !labels.contains_key("Reject"));
        assert!(app.task == TaskState::Idle);
    }

    #[test]
    fn redrawing_a_prompt_does_not_publish_its_text_as_input() {
        let mut app = XiheApp::new(egui::Context::default());
        let writer = crate::pty::PtyWriter::new(Box::new(std::io::sink()));
        app.state = TerminalState::new(80, ROWS, TermListener::new(writer.clone()));
        app.state.advance(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        app.publish_blocks();
        let id = app.state.blocks().last().unwrap().id;
        app.state.resize(48, ROWS);
        // zsh 的重绘和 B 标记可能在两次 UI 刷新之间分开到达。
        app.state.advance(b"\r\r\x1b[K$ ");
        app.publish_blocks();
        app.state.advance(b"\x1b]133;B\x07");
        app.publish_blocks();
        let snapshot = app.block_tx.as_ref().unwrap().borrow();
        let prompt = snapshot.last().unwrap();
        assert_eq!(prompt.id, id);
        assert_eq!(prompt.state, BlockState::Input);
        assert!(prompt.command.is_empty(), "{prompt:?}");
        writer.submit(id, "echo ok").unwrap();
    }

    #[test]
    fn tool_snapshots_skip_intermediate_output_and_include_the_final_block() {
        let mut app = XiheApp::new(egui::Context::default());
        app.state.advance(b"\x1b]133;A\x07$ \x1b]133;B\x07ls");
        app.publish_blocks();
        let mut snapshots = app.block_tx.as_ref().unwrap().subscribe();
        app.state.advance(b"\r$ \x1b]133;B\x07id");
        app.publish_blocks();
        assert_eq!(snapshots.borrow_and_update().last().unwrap().command, "id");
        app.state.advance(b"\r\n\x1b]133;C;xihe=id\x07");
        app.publish_blocks();
        assert_eq!(
            snapshots.borrow_and_update().last().unwrap().state,
            BlockState::Running
        );
        app.state.advance(b"first\r\nsecond\r\n");
        app.publish_blocks();
        assert!(!snapshots.has_changed().unwrap());
        app.state.advance(b"last\x1b]133;D;0\x07\x1b]133;A\x07");
        app.publish_blocks();
        let snapshot = snapshots.borrow_and_update();
        assert_eq!(snapshot[0].output, "first\nsecond\nlast\n");
        assert_eq!(snapshot[0].exit_code, Some(0));
    }

    #[test]
    fn editing_input_reuses_completed_outputs_and_keeps_the_submitted_command() {
        let mut app = XiheApp::new(egui::Context::default());
        app.state
            .advance(b"\x1b]133;A\x07\x1b]133;B\x07ls\x1b]133;C\x07");
        app.state.advance(&b"large output\r\n".repeat(2048));
        app.state
            .advance(b"\x1b]133;D;0\x07\x1b]133;A\x07\x1b]133;B\x07");
        app.publish_blocks();
        let mut snapshots = app.block_tx.as_ref().unwrap().subscribe();
        let output = snapshots.borrow()[0].output.as_ptr();
        assert!(snapshots.borrow()[0].output.len() > 16_384);
        let submitted = snapshots.borrow()[1].id;
        for (input, expected) in [(b"i", "i"), (b"d", "id")] {
            app.state.advance(input);
            app.publish_blocks();
            let snapshot = snapshots.borrow_and_update();
            assert_eq!(snapshot[0].output.as_ptr(), output);
            assert_eq!(snapshot[1].command, expected);
        }
        app.state
            .advance(b"\x1b]133;C\x07result\x1b]133;D;0\x07\x1b]133;A\x07\x1b]133;B\x07x");
        app.publish_blocks();
        let snapshot = snapshots.borrow_and_update();
        assert_eq!(snapshot[0].output.as_ptr(), output);
        let completed = snapshot.iter().find(|block| block.id == submitted).unwrap();
        assert_eq!(completed.output, "result\n");
        assert_eq!(completed.exit_code, Some(0));
        assert_eq!(snapshot.last().unwrap().command, "x");
    }

    #[test]
    fn unsubmitted_input_is_visible_to_the_command_guard() {
        let mut app = XiheApp::new(egui::Context::default());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sent = false;
        while Instant::now() < deadline {
            if let Ok(PtyMessage::Bytes(bytes)) = app.rx.recv_timeout(Duration::from_millis(100)) {
                app.state.advance(&bytes);
                app.publish_blocks();
                let blocks = app.block_tx.as_ref().unwrap().borrow();
                if let Some(prompt) = blocks.last().filter(|b| b.state == BlockState::Input) {
                    if !sent {
                        assert!(
                            prompt.command.is_empty(),
                            "unexpected input: {:?}",
                            prompt.command
                        );
                        app.session.write_input(b"echo unfinished").unwrap();
                        sent = true;
                    } else if prompt.command.contains("unfinished") {
                        assert!(app.state.blocks().last().unwrap().command.is_empty());
                        return;
                    }
                }
            }
        }
        panic!("no unsubmitted command in the published snapshot");
    }

    #[test]
    fn ctrl_c_encodes_as_etx() {
        let mods = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(encode_key(egui::Key::C, mods, false), Some(vec![3]));
    }

    #[test]
    fn arrows_follow_application_cursor_mode() {
        let none = egui::Modifiers::default();
        assert_eq!(
            encode_key(egui::Key::ArrowUp, none, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key(egui::Key::ArrowUp, none, true),
            Some(b"\x1bOA".to_vec())
        );
        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            encode_key(egui::Key::ArrowUp, shift, false),
            Some(b"\x1b[1;2A".to_vec())
        );
    }
}
