//! The Problems and Logs panes (the Terminal pane is `terminal.rs`). They
//! started life as tabs of one bottom panel; with tiles each is a pane
//! the user can put anywhere, and this struct keeps their state.
//!
//! - **Problems** is the last set of diagnostics the assistant's tools
//!   produced (`get_diagnostics`, and failing tests from `run_tests`), as a
//!   list the user can click to jump to the file and line.
//! - **Logs** lists the files under `.kognit/logs/` and follows the selected
//!   one (re-read when it changes), with a filter box. The read side of the
//!   debug-logging feature for the user; the assistant has `read_log`.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crate::shell::Diagnostic;
use crate::theme::Palette;

/// What the user clicked in the Problems tab.
pub struct Jump {
    pub path: PathBuf,
    pub line: usize,
}

#[derive(Default)]
struct LogsView {
    /// Log names with sizes and times, re-listed every few seconds.
    list: Vec<(String, u64, String)>,
    listed_at: Option<Instant>,
    selected: Option<String>,
    filter: String,
    /// The selected file's text and the modification time it was read at.
    text: String,
    read_mtime: Option<SystemTime>,
    checked_at: Option<Instant>,
}

#[derive(Default)]
pub struct BottomPanel {
    /// The latest diagnostics, replaced wholesale by each check.
    pub problems: Vec<Diagnostic>,
    /// Which command produced them, for the header line.
    pub problems_source: String,
    logs: LogsView,
}

/// How much of a log the view keeps on screen.
const MAX_LOG_LINES: usize = 2000;

impl BottomPanel {
    /// Replace the problems list. Returns true when there is something to
    /// show, so the caller can bring the tab forward.
    pub fn set_problems(&mut self, source: &str, problems: Vec<Diagnostic>) -> bool {
        self.problems_source = source.to_owned();
        self.problems = problems;
        !self.problems.is_empty()
    }

    /// The Problems pane. Returns a file/line the user asked to jump to.
    pub fn problems_ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        root: Option<&Path>,
        checker: Option<&str>,
        check_running: bool,
    ) -> (Option<Jump>, bool) {
        // The header: where the list came from, and a button to run the
        // project's checker yourself (what `get_diagnostics` runs).
        let mut run = false;
        ui.horizontal(|ui| {
            if self.problems.is_empty() {
                ui.label(egui::RichText::new("No problems reported.").color(p.muted));
            } else {
                ui.label(
                    egui::RichText::new(format!("From: {}", self.problems_source))
                        .small()
                        .color(p.muted),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(cmd) = checker {
                    if check_running {
                        ui.spinner();
                        ui.label(egui::RichText::new("checking…").small().color(p.muted));
                    } else if ui
                        .small_button("Run check")
                        .on_hover_text(format!(
                            "{cmd}\n(the project's checker: kognit.toml [check] command, \
                             or cargo / tsc when detected)"
                        ))
                        .clicked()
                    {
                        run = true;
                    }
                }
            });
        });
        if self.problems.is_empty() {
            ui.label(
                egui::RichText::new(if checker.is_some() {
                    "Run check, or ask Claude to check the project or run the tests; \
                     errors and failing tests land here, click one to jump to it."
                } else {
                    "Ask Claude to check the project or run the tests; errors and failing \
                     tests land here, click one to jump to it. A `[check] command` in \
                     kognit.toml adds a Run check button for the project's own checker."
                })
                .small()
                .color(p.muted),
            );
            return (None, run);
        }
        let mut jump = None;
        egui::ScrollArea::vertical()
            .id_salt("problems")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for d in &self.problems {
                    let colour = match d.level.as_str() {
                        "error" => p.err,
                        "warning" => p.warn,
                        _ => p.muted,
                    };
                    let row = ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&d.level).color(colour).small().strong());
                        let loc = format!("{}:{}:{}", d.file, d.line, d.col);
                        if ui
                            .add(
                                egui::Label::new(egui::RichText::new(loc).color(p.accent))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Open at this line")
                            .clicked()
                        {
                            let path = root
                                .map(|r| r.join(&d.file))
                                .unwrap_or_else(|| PathBuf::from(&d.file));
                            jump = Some(Jump { path, line: d.line });
                        }
                        ui.label(egui::RichText::new(&d.message).color(p.text));
                    });
                    let _ = row;
                }
            });
        (jump, run)
    }

    /// The Logs pane.
    pub fn logs_ui(&mut self, ui: &mut egui::Ui, p: &Palette, root: Option<&Path>) {
        let Some(root) = root else {
            ui.label(egui::RichText::new("Open a folder to see its logs.").color(p.muted));
            return;
        };
        let logs = &mut self.logs;
        // The list: a few seconds between re-reads is plenty.
        if logs
            .listed_at
            .is_none_or(|t| t.elapsed().as_secs_f32() > 3.0)
        {
            logs.list = crate::workspace::list_logs(root);
            logs.listed_at = Some(Instant::now());
            if logs.selected.is_none() {
                logs.selected = logs.list.first().map(|(n, _, _)| n.clone());
            }
        }
        if logs.list.is_empty() {
            ui.label(egui::RichText::new("No logs yet.").color(p.muted));
            ui.label(
                egui::RichText::new(
                    "Ask Claude to run a program with a log name; its output lands in \
                     .kognit/logs/ with a timestamp per line and shows here as it runs.",
                )
                .small()
                .color(p.muted),
            );
            return;
        }
        ui.horizontal(|ui| {
            let current = logs.selected.clone().unwrap_or_default();
            egui::ComboBox::from_id_salt("log_pick")
                .selected_text(&current)
                .width(200.0)
                .show_ui(ui, |ui| {
                    for (name, bytes, when) in &logs.list {
                        let label = format!("{name}  ({} KB, {when})", bytes / 1024);
                        if ui
                            .selectable_label(logs.selected.as_deref() == Some(name), label)
                            .clicked()
                        {
                            logs.selected = Some(name.clone());
                            logs.read_mtime = None; // force a re-read
                        }
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut logs.filter)
                    .hint_text("filter (substring, any case)")
                    .desired_width(240.0),
            );
            if !logs.filter.is_empty() && ui.small_button("×").clicked() {
                logs.filter.clear();
            }
        });
        // Follow the file: re-read when its modification time moves on.
        // egui only draws a frame on input, so ask for one regularly while
        // this tab is showing; otherwise the poll below never runs.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(600));
        let Some(name) = logs.selected.clone() else {
            return;
        };
        let path = root
            .join(crate::workspace::LOGS_DIR)
            .join(format!("{name}.log"));
        if logs
            .checked_at
            .is_none_or(|t| t.elapsed().as_secs_f32() > 0.5)
        {
            logs.checked_at = Some(Instant::now());
            let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if mtime != logs.read_mtime {
                logs.read_mtime = mtime;
                logs.text = std::fs::read_to_string(&path).unwrap_or_default();
                ui.ctx().request_repaint();
            }
        }
        let needle = logs.filter.to_lowercase();
        let lines: Vec<&str> = logs
            .text
            .lines()
            .filter(|l| needle.is_empty() || l.to_lowercase().contains(&needle))
            .collect();
        let start = lines.len().saturating_sub(MAX_LOG_LINES);
        let shown = &lines[start..];
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        egui::ScrollArea::vertical()
            .id_salt("log_text")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in shown {
                    // Header lines ("# command: ...") muted, output normal.
                    let colour = if line.starts_with('#') {
                        p.muted
                    } else {
                        p.text
                    };
                    ui.label(egui::RichText::new(*line).font(font.clone()).color(colour));
                }
                if lines.len() > shown.len() {
                    ui.label(
                        egui::RichText::new(format!(
                            "(showing the last {} of {} lines)",
                            shown.len(),
                            lines.len()
                        ))
                        .small()
                        .color(p.muted),
                    );
                }
            });
    }
}
