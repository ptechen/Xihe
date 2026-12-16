//! Agent 面板中的模型设置，草稿仅在用户应用后交给引擎。

use super::{AgentEntry, TaskState, XiheApp};
use crate::config::{ModelConfig, ModelMode};
use crate::engine::{EngineHandle, UiCommand};
use eframe::egui;

pub(super) struct ModelEditor {
    draft: ModelConfig,
    error: Option<String>,
}

impl ModelEditor {
    fn select(&mut self, mode: ModelMode) {
        if mode == self.draft.mode {
            return;
        }
        self.draft = ModelConfig {
            mode,
            ..ModelConfig::default()
        };
        if mode == ModelMode::Local {
            self.draft.base_url = "http://127.0.0.1:8000/v1".into();
            self.draft.model.clear();
        }
        self.error = None;
    }

    fn apply(&self, engine: &EngineHandle, save: bool) -> Result<ModelConfig, String> {
        let config = self.draft.validated()?;
        if engine.commands.is_closed() {
            return Err("Agent engine offline".into());
        }
        if save {
            config
                .save()
                .map_err(|error| format!("Could not save settings: {error}"))?;
        }
        engine
            .commands
            .send(UiCommand::Reconfigure(config.clone()))
            .map_err(|_| "Agent engine offline")?;
        Ok(config)
    }

    fn form(&mut self, ui: &mut egui::Ui, engine: &EngineHandle) -> Option<ModelConfig> {
        ui.heading("Model settings");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (mode, label) in [
                (ModelMode::Demo, "Demo"),
                (ModelMode::Local, "Local"),
                (ModelMode::Remote, "Remote"),
            ] {
                if ui
                    .selectable_label(self.draft.mode == mode, label)
                    .clicked()
                {
                    self.select(mode);
                }
            }
        });
        ui.add_space(8.0);
        if self.draft.mode == ModelMode::Demo {
            ui.label("Try approval and command output offline. Each question proposes ls.");
        } else {
            let local = self.draft.mode == ModelMode::Local;
            ui.label("Base URL");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.draft.base_url)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                self.draft.api_key.clear();
                self.error = None;
            }
            ui.weak(if local {
                "Loopback only. Use the server's OpenAI-compatible base URL."
            } else {
                "HTTPS only. Editing the URL clears the key."
            });
            ui.add_space(8.0);
            ui.label("Model ID");
            ui.add(
                egui::TextEdit::singleline(&mut self.draft.model)
                    .hint_text("Model name on the server")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);
            ui.label(if local {
                "API key (optional)"
            } else {
                "API key"
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.draft.api_key)
                    .password(true)
                    .id_salt(("model_key", &self.draft.base_url))
                    .hint_text("Session only")
                    .desired_width(f32::INFINITY),
            );
        }
        ui.add_space(10.0);
        ui.separator();
        ui.weak("Changing settings starts a new conversation. Save replaces the settings file and leaves out the API key.");
        let validation = self.draft.validated();
        if let Err(reason) = &validation {
            ui.colored_label(ui.visuals().warn_fg_color, *reason);
        } else if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(6.0);
        ui.add_enabled_ui(validation.is_ok(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (save, label) in [(false, "Apply"), (true, "Save & apply")] {
                    if ui.button(label).clicked() {
                        match self.apply(engine, save) {
                            Ok(config) => return Some(config),
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
                None
            })
            .inner
        })
        .inner
    }
}

impl XiheApp {
    pub(super) fn model_bar(&mut self, ui: &mut egui::Ui) -> bool {
        if let Some(editor) = &mut self.editor {
            let mut close = false;
            egui::ScrollArea::vertical()
                .id_salt("settings")
                .show(ui, |ui| {
                    if let Some(config) = editor.form(ui, &self.engine) {
                        if config != self.model_config {
                            self.agent_log.push(AgentEntry::ModelChanged);
                        }
                        self.model_config = config;
                        close = true;
                    }
                    close |= ui.button("Back").clicked();
                });
            if close {
                self.editor = None;
                ui.ctx().request_repaint();
            }
            return true;
        }

        ui.horizontal(|ui| {
            let idle = self.task == TaskState::Idle;
            if ui
                .add_enabled(idle, egui::Button::new("Settings"))
                .on_disabled_hover_text("Finish or cancel the task to edit settings.")
                .clicked()
            {
                self.editor = Some(ModelEditor {
                    draft: self.model_config.clone(),
                    error: None,
                });
                ui.ctx().request_repaint();
            }
            let label = match self.model_config.resolved_mode() {
                ModelMode::Local => format!("Local · {}", self.model_config.model),
                ModelMode::Remote => format!("Remote · {}", self.model_config.model),
                _ => "Offline demo".into(),
            };
            ui.add(egui::Label::new(label).truncate());
        });
        if let Err(reason) = self.model_config.validated() {
            ui.colored_label(ui.visuals().warn_fg_color, reason);
        }
        self.editor.is_some()
    }
}
