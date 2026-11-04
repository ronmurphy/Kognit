//! The top-level application state and layout.
//!
//! ```text
//! ┌──────────────────────── menu bar ────────────────────────┐
//! │ files │            editor / preview            │  chat   │
//! │ tree  │                                        │  panel  │
//! ├──────────────────────── status bar ──────────────────────┤
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use kognit_ai::{AnthropicProvider, Provider};
use kognit_core::{Decision, DiffReview, Document, Edit};

use crate::chat::ChatPanel;
use crate::config::Settings;
use crate::editor::EditorPane;
use crate::file_tree::FileTree;
use crate::review::{review_ui, ReviewAction};

pub struct KognitApp {
    settings: Settings,
    rt: tokio::runtime::Runtime,
    provider: Option<Arc<dyn Provider>>,
    provider_error: Option<String>,

    files: FileTree,
    editor: EditorPane,
    chat: ChatPanel,

    show_settings: bool,
    /// A file the user asked to open while the current one had unsaved changes.
    pending_open: Option<PathBuf>,
    /// Changes Claude proposed that are waiting for Accept/Reject.
    review: Option<DiffReview>,
    /// Development aid: a prompt from `KOGNIT_DEV_PROMPT` to send on the
    /// first frame, so the chat pipeline can be exercised without typing
    /// (pair it with `tools/fake-claude.py`). Consumed once.
    dev_prompt: Option<String>,
    status: String,
}

impl KognitApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start_path: Option<PathBuf>) -> Self {
        // Lets egui decode and show PNG/JPEG/SVG, used by the Markdown preview.
        egui_extras::install_image_loaders(&cc.egui_ctx);

        let settings = Settings::load();
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");

        let mut app = Self {
            settings,
            rt,
            provider: None,
            provider_error: None,
            files: FileTree::default(),
            editor: EditorPane::new(),
            chat: ChatPanel::new(),
            show_settings: false,
            pending_open: None,
            review: None,
            dev_prompt: std::env::var("KOGNIT_DEV_PROMPT")
                .ok()
                .filter(|p| !p.is_empty()),
            status: String::new(),
        };
        app.rebuild_provider();

        match start_path {
            Some(p) if p.is_dir() => app.open_folder(p),
            Some(p) if p.is_file() => {
                if let Some(parent) = p.parent() {
                    app.open_folder(parent.to_path_buf());
                }
                app.open_file(p);
            }
            _ => {
                if let Some(ws) = app.settings.last_workspace.clone() {
                    if ws.is_dir() {
                        app.open_folder(ws);
                    }
                }
            }
        }
        app
    }

    /// (Re)create the LLM client from settings. Cheap; called after Settings save.
    fn rebuild_provider(&mut self) {
        self.provider = None;
        self.provider_error = None;
        match self.settings.anthropic_config() {
            None => self.provider_error = Some("No API key configured".into()),
            Some(cfg) => match AnthropicProvider::new(cfg) {
                Ok(p) => self.provider = Some(Arc::new(p)),
                Err(e) => self.provider_error = Some(e.to_string()),
            },
        }
    }

    fn open_folder(&mut self, path: PathBuf) {
        // Turn "." or "../foo" into a full path so the label is meaningful
        // and the saved workspace survives a change of working directory.
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        self.files.set_root(path.clone());
        self.settings.last_workspace = Some(path);
        if let Err(e) = self.settings.save() {
            tracing::warn!("could not save settings: {e}");
        }
    }

    fn open_file(&mut self, path: PathBuf) {
        match Document::open(&path) {
            Ok(doc) => {
                self.editor.set_document(doc);
                self.status = format!("Opened {}", path.display());
            }
            Err(e) => self.status = format!("Could not open {}: {e}", path.display()),
        }
    }

    /// Open `path`, or ask first if the current document has unsaved changes.
    fn request_open_file(&mut self, path: PathBuf) {
        if self.editor.doc.is_dirty() {
            self.pending_open = Some(path);
        } else {
            self.open_file(path);
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("New").clicked() {
                        if !self.editor.doc.is_dirty() {
                            self.editor.set_document(Document::new());
                        } else {
                            self.status = "Save or discard changes first".into();
                        }
                        ui.close();
                    }
                    if ui.button("Open File…").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_file() {
                            self.request_open_file(p);
                        }
                        ui.close();
                    }
                    if ui.button("Open Folder…").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.open_folder(p);
                        }
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(self.editor.doc.path().is_some(), egui::Button::new("Save"))
                        .clicked()
                    {
                        self.editor.save();
                        ui.close();
                    }
                    if ui.button("Save As…").clicked() {
                        if let Some(p) = rfd::FileDialog::new().save_file() {
                            match self.editor.doc.save_as(p) {
                                Ok(()) => self.files.refresh(),
                                Err(e) => self.status = format!("Save failed: {e}"),
                            }
                        }
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Settings…").clicked() {
                        self.show_settings = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button("View", |ui| {
                    egui::widgets::global_theme_preference_buttons(ui);
                });
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let msg = if !self.editor.status.is_empty() {
                    std::mem::take(&mut self.editor.status)
                } else {
                    String::new()
                };
                if !msg.is_empty() {
                    self.status = msg;
                }
                ui.weak(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(err) = &self.provider_error {
                        ui.colored_label(ui.visuals().warn_fg_color, err);
                    } else if let Some((inp, out)) = self.chat.last_usage() {
                        ui.weak(format!("last turn: {inp} in / {out} out tokens"));
                    }
                });
            });
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let mut save = false;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("settings_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("API key");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.api_key)
                                .password(true)
                                .desired_width(300.0),
                        );
                        ui.end_row();

                        ui.label("");
                        ui.weak(format!(
                        "Currently using: {}. Leave blank to use ANTHROPIC_API_KEY, ./key.txt, \
                         or ~/.config/kognit/key.txt. Stored in plain text.",
                        self.settings.api_key_source()
                    ));
                        ui.end_row();

                        ui.label("Model");
                        ui.text_edit_singleline(&mut self.settings.model);
                        ui.end_row();

                        ui.label("Effort");
                        egui::ComboBox::from_id_salt("effort")
                            .selected_text(&self.settings.effort)
                            .show_ui(ui, |ui| {
                                for e in ["low", "medium", "high", "xhigh", "max"] {
                                    ui.selectable_value(&mut self.settings.effort, e.to_owned(), e);
                                }
                            });
                        ui.end_row();

                        ui.label("Show thinking");
                        ui.checkbox(
                            &mut self.settings.show_thinking,
                            "summaries of the model's reasoning",
                        );
                        ui.end_row();

                        ui.label("Refusal fallback");
                        ui.checkbox(
                            &mut self.settings.refusal_fallback,
                            "retry on another model if declined",
                        )
                        .on_hover_text("Sends the server-side-fallback beta header.");
                        ui.end_row();

                        ui.label("Max output tokens");
                        ui.add(
                            egui::DragValue::new(&mut self.settings.max_tokens)
                                .range(1024..=128_000)
                                .speed(500),
                        );
                        ui.end_row();
                    });
                ui.add_space(8.0);
                if let Some(p) = Settings::path() {
                    ui.weak(format!("Saved to {}", p.display()));
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        save = true;
                    }
                });
            });
        self.show_settings = open;
        if save {
            match self.settings.save() {
                Ok(()) => self.status = "Settings saved".into(),
                Err(e) => self.status = format!("Could not save settings: {e}"),
            }
            self.rebuild_provider();
            self.show_settings = false;
        }
    }

    fn unsaved_changes_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = self.pending_open.clone() else {
            return;
        };
        let mut decision: Option<bool> = None; // Some(true)=discard, Some(false)=cancel
        egui::Window::new("Unsaved changes")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "“{}” has unsaved changes.",
                    self.editor.doc.title()
                ));
                ui.horizontal(|ui| {
                    if ui.button("Save and open").clicked() {
                        self.editor.save();
                        decision = Some(!self.editor.doc.is_dirty());
                    }
                    if ui.button("Discard and open").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.pending_open = None;
                self.open_file(path);
            }
            Some(false) => self.pending_open = None,
            None => {}
        }
    }

    /// Claude finished and changed the document snapshot. Either queue a
    /// review or, if the user turned reviews off, apply everything now.
    fn start_review(&mut self, before: String, after: String) {
        if self.editor.doc.text() != before {
            // Should be impossible (the editor is locked while Claude works),
            // but never silently clobber the user's text.
            self.status =
                "Document changed while Claude was working; its edits were not applied".into();
            self.chat
                .info("Edits dropped: the document changed during the request.");
            return;
        }
        let mut review = DiffReview::new(before, after);
        if review.is_empty() {
            return;
        }
        let n = review.hunks.len();
        if self.settings.review_edits {
            self.chat.info(format!(
                "Claude proposes {n} change{}. Review them in the editor pane.",
                if n == 1 { "" } else { "s" }
            ));
            self.review = Some(review);
        } else {
            review.set_all(Decision::Accepted);
            self.review = Some(review);
            self.finish_review(true);
        }
    }

    /// Apply the accepted hunks (or none, on discard) as a single undo step.
    fn finish_review(&mut self, apply: bool) {
        let Some(review) = self.review.take() else {
            return;
        };
        let accepted = if apply {
            review.count(Decision::Accepted)
        } else {
            0
        };
        let rejected = review.hunks.len() - accepted;

        if apply && accepted > 0 {
            let merged = review.merged_text();
            if merged != self.editor.doc.text() {
                let edit = Edit::replace_all(self.editor.doc.char_len(), merged);
                if let Err(e) = self.editor.doc.apply(&edit) {
                    self.status = format!("Could not apply changes: {e}");
                    return;
                }
                self.editor.sync_from_doc();
            }
        }
        self.chat
            .info(format!("Applied {accepted}, rejected {rejected}."));
        self.chat.note_review_outcome(accepted, rejected);
        self.status = format!("Applied {accepted} change(s), rejected {rejected}");
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let save = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
        if ctx.input_mut(|i| i.consume_shortcut(&save)) {
            if self.editor.doc.path().is_some() {
                self.editor.save();
            } else if let Some(p) = rfd::FileDialog::new().save_file() {
                if let Err(e) = self.editor.doc.save_as(p) {
                    self.status = format!("Save failed: {e}");
                }
                self.files.refresh();
            }
        }
    }
}

impl eframe::App for KognitApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        // 1. Absorb anything the background agent produced since last frame.
        let actions = self.chat.poll_events();
        if let Some((before, after)) = actions.review {
            self.start_review(before, after);
        }

        self.handle_shortcuts(ctx);

        if let Some(prompt) = self.dev_prompt.take() {
            let doc_text = self.editor.doc.text().to_owned();
            let doc_title = self.editor.doc.title();
            self.chat.submit(
                ctx,
                &self.rt,
                self.provider.clone(),
                &doc_text,
                &doc_title,
                self.settings.show_thinking,
                prompt,
            );
        }

        // 2. Lay out the window.
        self.menu_bar(ui);
        self.status_bar(ui);

        egui::Panel::left("files")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Files");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("refresh").clicked() {
                            self.files.refresh();
                        }
                    });
                });
                if let Some(root) = self.files.root() {
                    ui.weak(root.display().to_string());
                }
                ui.separator();
                if let Some(path) = self.files.ui(ui) {
                    self.request_open_file(path);
                }
            });

        egui::Panel::right("chat")
            .resizable(true)
            .default_size(420.0)
            .show(ui, |ui| {
                let doc_text = self.editor.doc.text().to_owned();
                let doc_title = self.editor.doc.title();
                self.chat.ui(
                    ui,
                    &self.rt,
                    self.provider.clone(),
                    &doc_text,
                    &doc_title,
                    self.settings.show_thinking,
                );
            });

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(review) = &mut self.review {
                match review_ui(ui, review) {
                    ReviewAction::None => {}
                    ReviewAction::Apply => self.finish_review(true),
                    ReviewAction::Discard => self.finish_review(false),
                }
            } else {
                self.editor.ui(ui, self.chat.is_busy());
            }
        });

        // 3. Floating windows.
        if self.show_settings {
            self.settings_window(ctx);
        }
        self.unsaved_changes_dialog(ctx);
    }
}
