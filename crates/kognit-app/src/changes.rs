//! The Changes pane: which files the assistant touched, run by run.
//!
//! The second item on the wish list from the first long agent session: a
//! "touched this turn" list, each row opening the file at the change, so
//! a review can happen in the editor without reading the chat. The chat
//! still gets its one-line note; this is the list you can come back to.
//!
//! A *run* is one finished agent turn. For each file it changed the pane
//! keeps the before and after text (so the diff can be shown again), the
//! line counts, the first changed line, and what the user decided in the
//! review: pending, kept, reverted, or a mix. The app records a run in
//! `on_agent_finished` and the outcome in `finish_review`.

use std::path::{Path, PathBuf};

use kognit_core::diff::{DiffReview, LineKind};

use crate::doc_tools::FileChange;
use crate::theme::Palette;

/// Runs kept; the oldest goes when a new one arrives.
const KEEP_RUNS: usize = 10;
/// Texts kept for "Diff again". Larger files keep their counts only.
const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// What the user did with a file's changes in the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Not reviewed yet (queued behind another file, or in progress).
    Pending,
    Decided {
        accepted: usize,
        rejected: usize,
    },
    /// The review did not happen; the text says why.
    Skipped(String),
}

#[derive(Debug, Clone)]
pub struct ChangedFile {
    /// `None` is the untitled buffer.
    pub path: Option<PathBuf>,
    /// Kept for "Diff again"; empty when the file was over the size cap.
    before: String,
    after: String,
    pub hunks: usize,
    pub added: usize,
    pub removed: usize,
    /// 1-based line in the new text where the first change is.
    pub first_line: usize,
    pub outcome: Outcome,
}

#[derive(Debug, Clone)]
pub struct Run {
    /// `HH:MM` when the turn ended.
    pub when: String,
    /// Who made the changes: the API model, or the ACP agent's name.
    pub by: String,
    pub files: Vec<ChangedFile>,
}

#[derive(Default)]
pub struct ChangesPane {
    /// Oldest first; drawn newest first.
    runs: Vec<Run>,
}

/// What the user clicked.
pub enum Action {
    /// Open the file in the editor at this 1-based line.
    Open {
        path: PathBuf,
        line: usize,
    },
    /// Show the before/after diff of this file again as a review.
    DiffAgain(FileChange),
    Clear,
}

/// Line counts and the first changed line of a before/after pair.
fn stats(before: &str, after: &str) -> (usize, usize, usize, usize) {
    let review = DiffReview::new(before.to_owned(), after.to_owned());
    let hunks = review.hunks.len();
    let added: usize = review.hunks.iter().map(|h| h.added()).sum();
    let removed: usize = review.hunks.iter().map(|h| h.removed()).sum();
    // A hunk starts with context lines; the first real change is the first
    // non-context line, counted in `after` (removed lines do not advance).
    let first_line = review
        .hunks
        .first()
        .map(|h| {
            let mut line = h.new_range.start; // 0-based in `after`
            for l in &h.lines {
                match l.kind {
                    LineKind::Context => line += 1,
                    LineKind::Added | LineKind::Removed => break,
                }
            }
            line + 1
        })
        .unwrap_or(1);
    (hunks, added, removed, first_line)
}

impl ChangesPane {
    /// Files whose review has not been decided yet, across all runs.
    pub fn pending(&self) -> usize {
        self.runs
            .iter()
            .flat_map(|r| &r.files)
            .filter(|f| f.outcome == Outcome::Pending)
            .count()
    }

    /// Record a finished turn's changes. `by` names the author for the row.
    pub fn record_run(&mut self, by: &str, changes: &[FileChange]) {
        if changes.is_empty() {
            return;
        }
        let files = changes
            .iter()
            .map(|c| {
                let (hunks, added, removed, first_line) = stats(&c.before, &c.after);
                let keep_text = c.before.len() <= MAX_TEXT_BYTES && c.after.len() <= MAX_TEXT_BYTES;
                ChangedFile {
                    path: c.path.clone(),
                    before: if keep_text {
                        c.before.clone()
                    } else {
                        String::new()
                    },
                    after: if keep_text {
                        c.after.clone()
                    } else {
                        String::new()
                    },
                    hunks,
                    added,
                    removed,
                    first_line,
                    outcome: if hunks == 0 {
                        Outcome::Skipped("no difference".into())
                    } else {
                        Outcome::Pending
                    },
                }
            })
            .collect();
        self.runs.push(Run {
            when: crate::workspace::now_utc()
                .get(11..16)
                .unwrap_or("")
                .to_owned(),
            by: by.to_owned(),
            files,
        });
        if self.runs.len() > KEEP_RUNS {
            self.runs.remove(0);
        }
    }

    /// The most recent still-pending entry for `path`, if any.
    fn pending_mut(&mut self, path: &Option<PathBuf>) -> Option<&mut ChangedFile> {
        self.runs
            .iter_mut()
            .rev()
            .flat_map(|r| r.files.iter_mut())
            .find(|f| f.path == *path && f.outcome == Outcome::Pending)
    }

    pub fn note_outcome(&mut self, path: &Option<PathBuf>, accepted: usize, rejected: usize) {
        if let Some(f) = self.pending_mut(path) {
            f.outcome = Outcome::Decided { accepted, rejected };
        }
    }

    pub fn note_skipped(&mut self, path: &Option<PathBuf>, why: &str) {
        if let Some(f) = self.pending_mut(path) {
            f.outcome = Outcome::Skipped(why.to_owned());
        }
    }

    pub fn clear(&mut self) {
        self.runs.clear();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette, root: Option<&Path>) -> Vec<Action> {
        let mut actions = Vec::new();
        ui.horizontal(|ui| {
            let pending = self.pending();
            let text = match (self.runs.len(), pending) {
                (0, _) => "No changes yet".to_owned(),
                (_, 0) => "All reviewed".to_owned(),
                (_, 1) => "1 file awaiting review".to_owned(),
                (_, n) => format!("{n} files awaiting review"),
            };
            ui.label(egui::RichText::new(text).small().color(p.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.runs.is_empty()
                    && ui
                        .small_button("Clear")
                        .on_hover_text("Forget the list (the files are untouched)")
                        .clicked()
                {
                    actions.push(Action::Clear);
                }
            });
        });
        if self.runs.is_empty() {
            ui.label(
                egui::RichText::new(
                    "Files the assistant changes show here after each turn, with their \
                     line counts and what you decided in the review. Click one to open it \
                     at the change.",
                )
                .small()
                .color(p.muted),
            );
            return actions;
        }
        egui::ScrollArea::vertical()
            .id_salt("changes_rows")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (ri, run) in self.runs.iter().enumerate().rev() {
                    let n = run.files.len();
                    let plural = if n == 1 { "" } else { "s" };
                    let added: usize = run.files.iter().map(|f| f.added).sum();
                    let removed: usize = run.files.iter().map(|f| f.removed).sum();
                    ui.add_space(if ri + 1 == self.runs.len() { 2.0 } else { 8.0 });
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · {} · {n} file{plural}, +{added} −{removed}",
                            run.when, run.by
                        ))
                        .small()
                        .strong()
                        .color(p.muted),
                    );
                    for f in &run.files {
                        file_row(ui, p, root, f, &mut actions);
                    }
                }
            });
        actions
    }
}

/// One file: outcome glyph, name, counts, first line; click opens it.
fn file_row(
    ui: &mut egui::Ui,
    p: &Palette,
    root: Option<&Path>,
    f: &ChangedFile,
    actions: &mut Vec<Action>,
) {
    let (glyph, colour, outcome_text) = match &f.outcome {
        Outcome::Pending => ("●", p.accent, "awaiting review".to_owned()),
        // Glyphs the embedded fonts are known to have (the chat uses the
        // first two for tool results).
        Outcome::Decided { accepted, rejected } => match (accepted, rejected) {
            (_, 0) => ("✓", p.ok, format!("kept all {accepted}")),
            (0, _) => ("✗", p.warn, format!("reverted all {rejected}")),
            _ => ("±", p.warn, format!("kept {accepted}, reverted {rejected}")),
        },
        Outcome::Skipped(why) => ("–", p.muted, format!("not reviewed: {why}")),
    };
    let (name, dir) = match &f.path {
        None => ("untitled".to_owned(), String::new()),
        Some(path) => {
            let rel = root
                .and_then(|r| path.strip_prefix(r).ok())
                .unwrap_or(path.as_path());
            let name = rel
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| rel.display().to_string());
            let dir = rel
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| format!("{}/", d.display()))
                .unwrap_or_default();
            (name, dir)
        }
    };
    let row = ui.horizontal(|ui| {
        ui.label(egui::RichText::new(glyph).color(colour));
        let label = ui.add(
            egui::Label::new(egui::RichText::new(&name).color(p.text))
                .sense(egui::Sense::click())
                .selectable(false),
        );
        if !dir.is_empty() {
            ui.label(egui::RichText::new(&dir).small().color(p.muted));
        }
        if f.added > 0 {
            ui.label(
                egui::RichText::new(format!("+{}", f.added))
                    .small()
                    .color(p.ok),
            );
        }
        if f.removed > 0 {
            ui.label(
                egui::RichText::new(format!("−{}", f.removed))
                    .small()
                    .color(p.err),
            );
        }
        // The line is a second way to open the file there.
        if ui
            .add(
                egui::Label::new(
                    egui::RichText::new(format!("L{}", f.first_line))
                        .small()
                        .color(p.accent),
                )
                .sense(egui::Sense::click())
                .selectable(false),
            )
            .on_hover_text("Open at this line")
            .clicked()
        {
            if let Some(path) = &f.path {
                actions.push(Action::Open {
                    path: path.clone(),
                    line: f.first_line,
                });
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // The diff can be shown again once the review is over, as long
            // as the file still holds what the agent left (the app checks).
            if matches!(f.outcome, Outcome::Decided { .. })
                && !f.after.is_empty()
                && ui
                    .small_button("Diff")
                    .on_hover_text("Show this change again as a review")
                    .clicked()
            {
                if let Some(path) = &f.path {
                    actions.push(Action::DiffAgain(FileChange {
                        path: Some(path.clone()),
                        before: f.before.clone(),
                        after: f.after.clone(),
                        applied: true,
                    }));
                }
            }
        });
        label
    });
    let label = row.inner;
    let plural = if f.hunks == 1 { "" } else { "s" };
    let hover = match &f.path {
        Some(path) => format!(
            "{}\n{} change{plural}, {outcome_text}",
            path.display(),
            f.hunks
        ),
        None => format!("{} change{plural}, {outcome_text}", f.hunks),
    };
    if label.on_hover_text(hover).clicked() {
        if let Some(path) = &f.path {
            actions.push(Action::Open {
                path: path.clone(),
                line: f.first_line,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, before: &str, after: &str) -> FileChange {
        FileChange {
            path: Some(PathBuf::from(path)),
            before: before.into(),
            after: after.into(),
            applied: false,
        }
    }

    #[test]
    fn stats_count_lines_and_find_the_first_change() {
        let (hunks, added, removed, first) = stats("a\nb\nc\nd\n", "a\nb\nX\nd\ne\n");
        assert_eq!(hunks, 1);
        assert_eq!((added, removed), (2, 1));
        assert_eq!(first, 3, "c became X on line 3");
        assert_eq!(stats("same\n", "same\n"), (0, 0, 0, 1));
        // A change on the very first line.
        assert_eq!(stats("old\nkeep\n", "new\nkeep\n").3, 1);
    }

    #[test]
    fn runs_record_outcomes_against_the_latest_pending_entry() {
        let mut pane = ChangesPane::default();
        pane.record_run(
            "claude",
            &[
                change("/ws/a.rs", "1\n", "1\n2\n"),
                change("/ws/b.rs", "x\n", "x\n"),
            ],
        );
        assert_eq!(pane.pending(), 1, "b.rs had no difference and is skipped");
        pane.note_outcome(&Some(PathBuf::from("/ws/a.rs")), 1, 0);
        assert_eq!(pane.pending(), 0);
        // A second run of the same file: its own entry, decided separately.
        pane.record_run("claude", &[change("/ws/a.rs", "1\n2\n", "1\n")]);
        assert_eq!(pane.pending(), 1);
        pane.note_skipped(&Some(PathBuf::from("/ws/a.rs")), "file changed");
        assert_eq!(pane.pending(), 0);
        assert_eq!(pane.runs.len(), 2);
        // Nothing to record from an empty turn; the cap drops old runs.
        pane.record_run("claude", &[]);
        assert_eq!(pane.runs.len(), 2);
        for _ in 0..KEEP_RUNS {
            pane.record_run("claude", &[change("/ws/c.rs", "", "z\n")]);
        }
        assert_eq!(pane.runs.len(), KEEP_RUNS);
    }
}
