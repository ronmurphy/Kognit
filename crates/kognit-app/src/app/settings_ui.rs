//! The Settings window: a list of pages down the left, the chosen page's
//! settings on the right.
//!
//! This is a child module of `app` (the file lives in `src/app/`, and
//! `app.rs` says `mod settings_ui;`). A child module may use its parent's
//! private items, so the `impl KognitApp` block here can read and change
//! the app's fields as if it were written in `app.rs`, while keeping this
//! long piece of UI out of that file.
//!
//! Every control changes `self.settings` straight away, so most changes
//! show at once. Save writes the file and closes the window. A few switches
//! act on the system (the title bar, the inspector, sleep, Remote Control);
//! those are written to the file as soon as they change, without closing.

use super::KognitApp;
use crate::chat::Backend;
use crate::config::Settings;

/// The pages of the Settings window, in the order they are listed.
/// `Hash` lets a page be part of a widget id (each page's grid has its own).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Assistant,
    ClaudeApi,
    Remote,
    Appearance,
    Terminal,
    Advanced,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Assistant,
        Page::ClaudeApi,
        Page::Remote,
        Page::Appearance,
        Page::Terminal,
        Page::Advanced,
    ];

    /// The page's name in the list and as its heading.
    pub fn title(self) -> &'static str {
        match self {
            Page::Assistant => "Assistant",
            Page::ClaudeApi => "Claude API",
            Page::Remote => "Remote",
            Page::Appearance => "Appearance",
            Page::Terminal => "Terminal",
            Page::Advanced => "Advanced",
        }
    }

    /// One line under the heading saying what the page is for.
    fn blurb(self) -> &'static str {
        match self {
            Page::Assistant => {
                "Which assistant answers in the chat, and how much it may do \
                                without asking."
            }
            Page::ClaudeApi => "Used when the assistant is the Claude API (the Assistant page).",
            Page::Remote => "Carrying on from your phone while Kognit runs on this computer.",
            Page::Appearance => "Colours, the window frame and fonts.",
            Page::Terminal => "The terminal panel at the bottom.",
            Page::Advanced => "For agents that drive Kognit itself, and where settings live.",
        }
    }
}

/// Width of a page's left column (the setting names), so the controls
/// line up from page to page.
const NAME_WIDTH: f32 = 130.0;

impl KognitApp {
    /// Draw the Settings window while `show_settings` is set.
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        // `save`: write the file and close (the Save button). `persist`:
        // write the file only (a switch that acts on the system at once).
        let mut save = false;
        let mut persist = false;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([660.0, 420.0])
            .min_size([520.0, 300.0])
            .show(ctx, |ui| {
                // In the theme, an idle widget has the same fill as a window
                // and no outline, so an empty checkbox or a number field
                // would not show here. In this window only, idle widgets
                // take the text fields' fill (the editor's background), so
                // every control has a visible box. `bg_fill` is used by
                // checkboxes and radio buttons, `weak_bg_fill` by buttons
                // and number fields.
                let field = ui.visuals().extreme_bg_color;
                let idle = &mut ui.visuals_mut().widgets.inactive;
                idle.bg_fill = field;
                idle.weak_bg_fill = field;

                // Panels work inside a window as they do in the main one:
                // each takes its strip of the window (Save along the
                // bottom, the page list on the left) and the central panel
                // gets what is left. Side and bottom panels must come
                // before the central one.
                egui::Panel::bottom("settings_bottom")
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 6)))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("Save").clicked() {
                                save = true;
                            }
                            ui.weak("Changes show at once; Save keeps them for next time.");
                        });
                    });
                egui::Panel::left("settings_pages")
                    .resizable(false)
                    .exact_size(130.0)
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        for page in Page::ALL {
                            ui.selectable_value(&mut self.settings_page, page, page.title());
                        }
                    });
                // The margin keeps the page off the list's dividing line.
                // (A `horizontal` with a spacer would do the same, but a
                // horizontal row is one line tall, which would cut the
                // scroll area short.)
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 0)))
                    .show(ui, |ui| {
                        let page = self.settings_page;
                        ui.heading(page.title());
                        ui.weak(page.blurb());
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                egui::Grid::new(("settings_page", page))
                                    .num_columns(2)
                                    .min_col_width(NAME_WIDTH)
                                    .spacing([12.0, 10.0])
                                    .show(ui, |ui| match page {
                                        Page::Assistant => self.page_assistant(ui),
                                        Page::ClaudeApi => self.page_claude_api(ui),
                                        Page::Remote => self.page_remote(ui, &mut persist),
                                        Page::Appearance => {
                                            self.page_appearance(ui, ctx, &mut persist)
                                        }
                                        Page::Terminal => self.page_terminal(ui),
                                        Page::Advanced => self.page_advanced(ui, ctx, &mut persist),
                                    });
                            });
                    });
            });
        self.show_settings = open;
        if save || persist {
            match self.settings.save() {
                Ok(()) => self.status = "Settings saved".into(),
                Err(e) => self.status = format!("Could not save settings: {e}"),
            }
        }
        if save {
            self.models.clear();
            self.rebuild_provider();
            self.show_settings = false;
        }
    }

    /// Assistant: the backend, the agent's command, autonomy.
    fn page_assistant(&mut self, ui: &mut egui::Ui) {
        ui.label("Backend");
        ui.vertical(|ui| {
            let mut backend = Backend::from_setting(&self.settings.backend);
            ui.radio_value(&mut backend, Backend::Api, "Claude API")
                .on_hover_text("Kognit talks to the API itself, with your API key.");
            ui.radio_value(
                &mut backend,
                Backend::Acp,
                "ACP agent (Claude Code and others)",
            )
            .on_hover_text(
                "An agent program runs beside Kognit and drives it over the Agent \
                     Client Protocol. Claude Code uses your claude.ai subscription.",
            );
            self.settings.backend = backend.as_setting().to_owned();
        });
        ui.end_row();

        ui.label("Agent command");
        ui.add(egui::TextEdit::singleline(&mut self.settings.acp_command).desired_width(320.0))
            .on_hover_text(
                "Started as a subprocess speaking the Agent Client Protocol. E.g. \
                 claude-agent-acp, or python3 tools/fake-acp-agent.py",
            );
        ui.end_row();

        ui.label("Show thinking");
        ui.checkbox(
            &mut self.settings.show_thinking,
            "Summaries of the model's reasoning",
        );
        ui.end_row();

        ui.label("Review edits");
        // Stored as "review on"; shown as "auto-apply" because that is the
        // choice the user is making.
        let mut auto_apply = !self.settings.review_edits;
        ui.checkbox(&mut auto_apply, "Auto-apply edits (skip the diff review)")
            .on_hover_text("Edits land immediately. Still undoable with Undo.");
        self.settings.review_edits = !auto_apply;
        ui.end_row();

        ui.label("Approvals");
        ui.vertical(|ui| {
            ui.checkbox(
                &mut self.settings.auto_approve_tools,
                "Auto-approve commands and file operations",
            )
            .on_hover_text(
                "Skips the Allow/Deny card for run_command, get_diagnostics, run_tests, \
                 git_commit, rename_file and delete_file. Questions from ask_user still \
                 show. During a turn from your phone the card cannot be answered, so \
                 those tools run only while this is on.",
            );
            if self.settings.auto_approve_tools {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "The assistant can run any shell command without asking.",
                );
            }
        });
        ui.end_row();

        ui.label("Turn cap");
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut self.settings.max_turns).range(4..=500));
            ui.weak("Claude API only");
        })
        .response
        .on_hover_text(
            "Model calls one request may take; each tool round is one. The run stops \
             with a note when it is reached. ACP agents keep their own limits.",
        );
        ui.end_row();
    }

    /// Claude API: key, model and request options.
    fn page_claude_api(&mut self, ui: &mut egui::Ui) {
        ui.label("API key");
        ui.vertical(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.api_key)
                    .password(true)
                    .desired_width(320.0),
            );
            ui.weak(format!(
                "Using: {}. Blank uses ANTHROPIC_API_KEY, ./key.txt or \
                 ~/.config/kognit/key.txt. Stored in plain text.",
                self.settings.api_key_source()
            ));
        });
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

        ui.label("Max output tokens");
        ui.add(
            egui::DragValue::new(&mut self.settings.max_tokens)
                .range(1024..=128_000)
                .speed(500),
        );
        ui.end_row();

        ui.label("Refusal fallback");
        ui.checkbox(
            &mut self.settings.refusal_fallback,
            "Retry on another model if declined",
        )
        .on_hover_text("Sends the server-side-fallback beta header.");
        ui.end_row();

        ui.label("Base URL");
        ui.add(egui::TextEdit::singleline(&mut self.settings.base_url).desired_width(320.0))
            .on_hover_text(
                "Leave as is unless you use a proxy or a local test server \
                 (tools/fake-claude.py).",
            );
        ui.end_row();
    }

    /// Remote: Remote Control and keeping the computer awake.
    fn page_remote(&mut self, ui: &mut egui::Ui, persist: &mut bool) {
        ui.label("Remote Control");
        ui.vertical(|ui| {
            if ui
                .checkbox(
                    &mut self.settings.remote_control,
                    "Turn on Claude Code's Remote Control in each chat",
                )
                .on_hover_text(
                    "Sends /remote-control as the first message of each Claude Code \
                     session (a new chat, or one reopened at start-up), so you can carry \
                     on from the Claude app on your phone or claude.ai/code. Needs Claude \
                     Code signed in with a claude.ai subscription. While connected, the \
                     conversation passes through Anthropic's servers.",
                )
                .changed()
            {
                *persist = true;
            }
            ui.weak("Takes effect with the next chat (New chat, or a restart).");
        });
        ui.end_row();

        ui.label("Name on your phone");
        if ui
            .add(
                egui::TextEdit::singleline(&mut self.settings.remote_control_name)
                    .hint_text(Settings::default().remote_control_name(self.files.root()))
                    .desired_width(240.0),
            )
            .on_hover_text(
                "The session's name in the Claude app's list. Blank uses \"Kognit: \" and \
                 the folder's name.",
            )
            .lost_focus()
        {
            *persist = true;
        }
        ui.end_row();

        ui.label("Notifications");
        if ui
            .checkbox(
                &mut self.settings.notify,
                "Tell me when the agent finishes or needs an answer",
            )
            .on_hover_text(
                "A desktop notification when the agent's turn ends, or an approval card \
                 or a question is waiting, while Kognit is not the window in front. \
                 Clicking it brings Kognit forward. Nothing is shown while you are \
                 looking at Kognit.",
            )
            .changed()
        {
            *persist = true;
        }
        ui.end_row();

        ui.label("Sleep");
        ui.vertical(|ui| {
            if ui
                .checkbox(
                    &mut self.settings.keep_awake,
                    "Keep the computer awake while Kognit runs",
                )
                .on_hover_text(
                    "Stops the computer sleeping while Kognit is open, so an agent at work \
                     and Remote Control keep going while you are away. The screen still \
                     locks as usual. Closing a laptop's lid may still put it to sleep, by \
                     the desktop's own power settings.",
                )
                .changed()
            {
                self.apply_keep_awake();
                *persist = true;
            }
            if let Some(block) = &mut self.sleep_block {
                if !block.holding() {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "The system refused: sleep is not held off.",
                    );
                }
            }
        });
        ui.end_row();
    }

    /// Appearance: the theme file, the title bar, fonts.
    fn page_appearance(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, persist: &mut bool) {
        ui.label("Theme");
        ui.vertical(|ui| {
            match crate::theme::theme_source() {
                Some(p) => ui.weak(format!("Using {}", p.display())),
                None => ui.weak("Built-in colours (no theme.toml found)."),
            };
            if ui
                .button("Create theme.toml")
                .on_hover_text(
                    "Writes the built-in colours to ~/.config/kognit/theme.toml so you can \
                     edit them. Changes apply as you save the file.",
                )
                .clicked()
            {
                match crate::theme::user_theme_path() {
                    Some(path) => match crate::theme::write_default_theme(&path) {
                        Ok(()) => self.status = format!("Wrote {}", path.display()),
                        Err(e) => self.status = e,
                    },
                    None => self.status = "No config directory".into(),
                }
            }
            ui.weak("A project can carry its own at .kognit/theme.toml.");
        });
        ui.end_row();

        ui.label("Start-up");
        if ui
            .checkbox(&mut self.settings.show_welcome, "Show Welcome at start-up")
            .on_hover_text(
                "Open on the Welcome pane, with no project open: pick one from its list. \
                 Unticked, Kognit reopens the last project.",
            )
            .changed()
        {
            *persist = true;
        }
        ui.end_row();

        ui.label("Title bar");
        let mut system = !self.settings.custom_title_bar;
        if ui
            .checkbox(&mut system, "Use the system title bar")
            .on_hover_text(
                "Kognit draws its own title bar by default (menus, title, window \
                 buttons). Turn this on if your desktop handles windows better with its \
                 own decorations.",
            )
            .changed()
        {
            self.settings.custom_title_bar = !system;
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(system));
            *persist = true;
        }
        ui.end_row();

        ui.label("Fonts");
        ui.vertical(|ui| {
            ui.weak("JetBrains Mono Nerd Font and Noto Sans Symbols 2 (built in).");
            if let Some(dir) = crate::fonts::user_font_dir() {
                let extra = match self.font_report.extra_fonts.len() {
                    0 => "none".to_owned(),
                    n => n.to_string(),
                };
                ui.weak(format!("Extra fonts from {}: {extra}", dir.display()));
            }
        });
        ui.end_row();
    }

    /// Terminal: the shell for new tabs.
    fn page_terminal(&mut self, ui: &mut egui::Ui) {
        ui.label("Shell");
        ui.add(
            egui::TextEdit::singleline(&mut self.settings.terminal_shell)
                .hint_text(std::env::var("SHELL").unwrap_or_else(|_| "$SHELL".into()))
                .desired_width(240.0),
        )
        .on_hover_text(
            "Shell for new terminal tabs: fish, bash, zsh, or a full path. Blank uses $SHELL.",
        );
        ui.end_row();
    }

    /// Advanced: the inspector for agents, and where settings are kept.
    fn page_advanced(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, persist: &mut bool) {
        ui.label("Language servers");
        if ui
            .checkbox(
                &mut self.settings.auto_language_servers,
                "Start a project's language server when one of its files is opened",
            )
            .on_hover_text(
                "For the new code editor's completion and hovers: the server the \
                 project's kognit.toml names for the file (rust-analyzer for .rs). The \
                 first time for each project, Kognit asks; it asks again if the command \
                 changes. Without this, start one from the Tools menu.",
            )
            .changed()
        {
            *persist = true;
        }
        ui.end_row();

        ui.label("Inspection");
        ui.vertical(|ui| {
            if ui
                .checkbox(
                    &mut self.settings.inspection,
                    "Let agents inspect and drive this window (egui-mcp)",
                )
                .on_hover_text(
                    "Opens egui's inspector on 127.0.0.1:5719, which the egui-mcp server \
                     connects to: an agent can then read the widget tree, click, type and \
                     take screenshots. Loopback only. The same as starting Kognit with \
                     EGUI_INSPECTION=1.",
                )
                .changed()
            {
                *persist = true;
                if self.settings.inspection && self.inspection_port.is_none() {
                    self.start_inspection(ctx);
                }
            }
            match self.inspection_port {
                Some(_) if !self.settings.inspection => {
                    ui.weak("Still open until Kognit is restarted.");
                }
                // Not always 5719: `EGUI_INSPECTION` may name another port
                // (the test copy's 5720), and a second Kognit takes the
                // next free one.
                Some(port) => {
                    ui.weak(format!("Listening on 127.0.0.1:{port}."));
                }
                None => {}
            }
        });
        ui.end_row();

        ui.label("Settings file");
        let path = match Settings::path() {
            Some(p) => p.display().to_string(),
            None => "No config directory.".to_owned(),
        };
        // `wrap` lets a long path break over lines instead of widening the
        // window.
        ui.add(egui::Label::new(egui::RichText::new(path).weak()).wrap());
        ui.end_row();
    }
}
