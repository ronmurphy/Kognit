//! The bottom panel: Terminal, Problems and Logs as tabs in one place.
//!
//! - **Terminal** is the existing terminal panel (shells, Agent output).
//! - **Problems** is the last set of diagnostics the assistant's tools
//!   produced (`get_diagnostics`, and failing tests from `run_tests`), as a
//!   list the user can click to jump to the file and line.
//! - **Logs** lists the files under `.kognit/logs/` and follows the selected
//!   one (re-read when it changes), with a filter box. The read side of the
//!   debug-logging feature for the user; the assistant has `read_log`.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crate::shell::Diagnostic;
use crate::terminal::TerminalPanel;
use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Terminal,
    Problems,
    Logs,
}

impl Tab {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "problems" => Self::Problems,
            "logs" => Self::Logs,
            _ => Self::Terminal,
        }
    }

    pub fn to_setting(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Problems => "problems",
            Self::Logs => "logs",
        }
    }
}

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
    pub tab: Tab,
    /// The latest diagnostics, replaced wholesale by each check.
    pub problems: Vec<Diagnostic>,
    /// Which command produced them, for the header line.
    pub problems_source: String,
    logs: LogsView,
}

/// How much of a log the view keeps on screen.
const MAX_LOG_LINES: usize = 2000;

impl BottomPanel {
    pub fn new(tab: Tab) -> Self {
        Self {
            tab,
            ..Default::default()
        }
    }

    /// Replace the problems list. Returns true when there is something to
    /// show, so the caller can bring the tab forward.
    pub fn set_problems(&mut self, source: &str, problems: Vec<Diagnostic>) -> bool {
        self.problems_source = source.to_owned();
        self.problems = problems;
        !self.problems.is_empty()
    }

    /// Draw the tab strip and the active tab. `terminal` is drawn in place
    /// for the Terminal tab. Returns a file/line the user asked to jump to.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        terminal: &mut TerminalPanel,
        root: Option<&Path>,
    ) -> Option<Jump> {
        let mut jump = None;
        ui.horizontal(|ui| {
            let problems_label = if self.problems.is_empty() {
                "Problems".to_owned()
            } else {
                format!("Problems ({})", self.problems.len())
            };
            for (tab, label) in [
                (Tab::Terminal, "Terminal".to_owned()),
                (Tab::Problems, problems_label),
                (Tab::Logs, "Logs".to_owned()),
            ] {
                let selected = self.tab == tab;
                let text =
                    egui::RichText::new(label).color(if selected { p.text } else { p.muted });
                let r = ui.selectable_label(selected, text);
                if r.clicked() {
                    self.tab = tab;
                }
                if selected {
                    // A 2px accent line under the active tab.
                    let rect = r.rect;
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(rect.left(), rect.bottom() + 1.0),
                        egui::pos2(rect.right(), rect.bottom() + 3.0),
                    );
                    ui.painter().rect_filled(bar, 0.0, p.accent);
                }
            }
        });
        ui.add_space(4.0);
        match self.tab {
            Tab::Terminal => terminal.ui(ui, root.map(Path::to_path_buf)),
            Tab::Problems => jump = self.problems_ui(ui, p, root),
            Tab::Logs => self.logs_ui(ui, p, root),
        }
        jump
    }

    fn problems_ui(&mut self, ui: &mut egui::Ui, p: &Palette, root: Option<&Path>) -> Option<Jump> {
        if self.problems.is_empty() {
            ui.label(egui::RichText::new("No problems reported.").color(p.muted));
            ui.label(
                egui::RichText::new(
                    "Ask Claude to check the project or run the tests; errors and failing \
                     tests land here, click one to jump to it.",
                )
                .small()
                .color(p.muted),
            );
            return None;
        }
        ui.label(
            egui::RichText::new(format!("From: {}", self.problems_source))
                .small()
                .color(p.muted),
        );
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
        jump
    }

    fn logs_ui(&mut self, ui: &mut egui::Ui, p: &Palette, root: Option<&Path>) {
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
