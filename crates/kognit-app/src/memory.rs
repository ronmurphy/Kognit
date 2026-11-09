//! The Memory pane: the notes in `.kognit/memory.md`.
//!
//! Every new conversation is given these notes (the API backend puts them
//! in its system prompt, an ACP agent gets them with its first prompt), so
//! a wrong or outdated note misleads every session after it. Agents add
//! notes (`remember`, or their own Edit tool); this pane lets the user see
//! them all with their age and what they cost, and edit, delete or add
//! them, so stale notes do not linger unseen.
//!
//! The file stays plain Markdown that people and any agent can read and
//! edit. A note is a bullet: a line starting `- `, plus the lines indented
//! under it. Everything else in the file (the heading, a paragraph someone
//! wrote) is left as it is; a change here rewrites only that note's lines.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use chrono::NaiveDate;

use crate::theme::Palette;
use crate::workspace::{append_memory, load_memory, MAX_MEMORY_BYTES, MEMORY_FILE};

/// Notes older than this many days are marked, as worth a second look.
const OLD_DAYS: i64 = 30;

/// One note: a bullet in memory.md.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// `YYYY-MM-DD`, when the bullet starts with one (`- 2026-11-08: ...`),
    /// as `remember` writes them.
    pub date: Option<String>,
    /// The note itself: no bullet, date or indentation.
    pub text: String,
}

/// A note and where it sits in the file: lines `start..end`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Placed {
    note: Note,
    lines: std::ops::Range<usize>,
}

/// The notes in memory.md's text, in file order.
pub fn parse(text: &str) -> Vec<Note> {
    place(text).into_iter().map(|p| p.note).collect()
}

fn place(text: &str) -> Vec<Placed> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        // `let ... else` runs the else branch when the pattern does not
        // match: lines that are not bullets are skipped.
        let Some(first) = lines[i].strip_prefix("- ") else {
            i += 1;
            continue;
        };
        let start = i;
        let mut body = first.to_owned();
        i += 1;
        // Continuation lines are indented two spaces under the bullet.
        while let Some(more) = lines.get(i).and_then(|l| l.strip_prefix("  ")) {
            body.push('\n');
            body.push_str(more);
            i += 1;
        }
        let (date, text) = split_date(&body);
        out.push(Placed {
            note: Note {
                date,
                text: text.to_owned(),
            },
            lines: start..i,
        });
    }
    out
}

/// "2026-11-08: text" gives the date and "text"; anything else has no date.
fn split_date(body: &str) -> (Option<String>, &str) {
    // `get` returns None instead of panicking when 10 is not on a
    // character boundary (a note that starts with "é", say).
    let date = body.get(..10).filter(|d| is_date(d));
    match (date, body.get(10..).and_then(|rest| rest.strip_prefix(':'))) {
        (Some(d), Some(rest)) => (Some(d.to_owned()), rest.trim_start()),
        _ => (None, body),
    }
}

fn is_date(s: &str) -> bool {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// A note as it is written in the file.
fn bullet(date: Option<&str>, text: &str) -> String {
    let body = text.trim().replace('\n', "\n  ");
    match date {
        Some(d) => format!("- {d}: {body}"),
        None => format!("- {body}"),
    }
}

/// Replace `target` in the file with `new`, or delete it when `new` is
/// None. The file is read again first and the note found by its content,
/// not by line number, because an agent may have written to it since the
/// pane last read it. Errs if the note is no longer there.
fn change(root: &Path, target: &Note, new: Option<&str>) -> Result<(), String> {
    let path = root.join(MEMORY_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let Some(at) = place(&text).into_iter().find(|p| p.note == *target) else {
        return Err(format!(
            "That note is no longer in {MEMORY_FILE}; it was changed outside this pane."
        ));
    };
    std::fs::write(&path, splice(&text, &at.lines, new)).map_err(|e| e.to_string())
}

/// `text` with `lines` replaced by `new` (or removed).
fn splice(text: &str, lines: &std::ops::Range<usize>, new: Option<&str>) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i == lines.start {
            if let Some(new) = new {
                out.push_str(new);
                out.push('\n');
            }
        }
        if !lines.contains(&i) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// How old a note's date is, in words: "today", "yesterday", "12 days ago".
fn age(date: &str, today: NaiveDate) -> Option<(String, i64)> {
    let then = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let days = today.signed_duration_since(then).num_days();
    let words = match days {
        ..=0 => "today".to_owned(),
        1 => "yesterday".to_owned(),
        n => format!("{n} days ago"),
    };
    Some((words, days))
}

/// What the pane asks the app to do.
pub enum Action {
    /// Open memory.md in the editor.
    OpenFile(PathBuf),
}

/// The pane's state between frames.
#[derive(Default)]
pub struct MemoryPane {
    /// The workspace the notes below were read from.
    root: Option<PathBuf>,
    notes: Vec<Note>,
    /// What the notes cost: the memory as it is sent, in tokens (estimated).
    tokens: usize,
    /// The file is bigger than what is sent.
    over_cap: bool,
    read_mtime: Option<SystemTime>,
    checked_at: Option<Instant>,
    /// The note being edited, and the text in its box.
    editing: Option<(Note, String)>,
    /// The note whose delete button was clicked once (a second click deletes).
    confirm_delete: Option<Note>,
    new_note: String,
    error: Option<String>,
}

impl MemoryPane {
    /// Read the file again if it changed (or the folder did), at most
    /// twice a second.
    fn refresh(&mut self, root: &Path) {
        let same_root = self.root.as_deref() == Some(root);
        if same_root
            && self
                .checked_at
                .is_some_and(|t| t.elapsed().as_secs_f32() < 0.5)
        {
            return;
        }
        self.checked_at = Some(Instant::now());
        let path = root.join(MEMORY_FILE);
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if same_root && mtime == self.read_mtime {
            return;
        }
        if !same_root {
            *self = MemoryPane::default();
            self.root = Some(root.to_path_buf());
            self.checked_at = Some(Instant::now());
        }
        self.read_mtime = mtime;
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        self.notes = parse(&text);
        self.over_cap = text.trim().len() > MAX_MEMORY_BYTES;
        // About four characters to a token for English text: a guide to
        // the size, not a bill.
        self.tokens = load_memory(root).map_or(0, |m| m.chars().count().div_ceil(4));
    }

    /// Force a re-read on the next frame (after this pane wrote the file).
    fn reread(&mut self) {
        self.checked_at = None;
        self.read_mtime = None;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette, root: Option<&Path>) -> Option<Action> {
        let Some(root) = root else {
            ui.label(egui::RichText::new("Open a folder to see its memory.").color(p.muted));
            return None;
        };
        self.refresh(root);
        // egui draws only on input; look for an agent's edits now and then.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(2));
        let mut action = None;

        ui.horizontal_wrapped(|ui| {
            let n = self.notes.len();
            let plural = if n == 1 { "" } else { "s" };
            ui.label(egui::RichText::new(format!("{n} note{plural}")).strong());
            ui.label(
                egui::RichText::new(format!(
                    "· about {} tokens, given to every new conversation",
                    self.tokens
                ))
                .color(p.muted),
            )
            .on_hover_text(
                "The API backend puts these notes in its instructions; an ACP agent \
                 gets them with its first message. Short, current notes cost less \
                 and mislead less.",
            );
            if ui
                .small_button("Open memory.md")
                .on_hover_text("Edit the whole file in the editor")
                .clicked()
            {
                action = Some(Action::OpenFile(root.join(MEMORY_FILE)));
            }
        });
        if self.over_cap {
            ui.label(
                egui::RichText::new(format!(
                    "The file is over {} KB: only the first {} KB is sent, and agents \
                     cannot add notes until it is pruned.",
                    MAX_MEMORY_BYTES / 1024,
                    MAX_MEMORY_BYTES / 1024
                ))
                .color(p.warn),
            );
        }

        // Add a note: Enter or the button.
        ui.horizontal(|ui| {
            let add = ui.add_enabled(!self.new_note.trim().is_empty(), egui::Button::new("Add"));
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.new_note)
                    .hint_text("A note for every future conversation…")
                    .desired_width(ui.available_width()),
            );
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (add.clicked() || entered) && !self.new_note.trim().is_empty() {
                match append_memory(root, &self.new_note) {
                    Ok(_) => {
                        self.new_note.clear();
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                self.reread();
            }
        });
        if let Some(e) = &self.error {
            ui.colored_label(p.err, e);
        }
        ui.add_space(4.0);

        if self.notes.is_empty() {
            ui.label(
                egui::RichText::new(
                    "No notes yet. Agents add them as they learn how this project \
                     works (conventions, decisions, where things live); you can add \
                     one above.",
                )
                .color(p.muted),
            );
            return action;
        }

        // Notes are dated in local time (`workspace::today`), so ages are too.
        let today = chrono::Local::now().date_naive();
        // What to do once the list is drawn: changing the notes while
        // looping over them would not compile (they are borrowed).
        let mut todo: Option<(Note, Option<String>)> = None;
        egui::ScrollArea::vertical()
            .id_salt("memory_notes")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for note in &self.notes {
                    ui.separator();
                    let editing = self.editing.as_ref().is_some_and(|(n, _)| n == note);
                    ui.horizontal(|ui| {
                        match note.date.as_deref().and_then(|d| Some((d, age(d, today)?))) {
                            Some((d, (words, days))) => {
                                let color = if days >= OLD_DAYS { p.warn } else { p.muted };
                                let r = ui.label(
                                    egui::RichText::new(format!("{d} · {words}"))
                                        .small()
                                        .color(color),
                                );
                                if days >= OLD_DAYS {
                                    r.on_hover_text("An old note: is it still true?");
                                }
                            }
                            None => {
                                ui.label(egui::RichText::new("no date").small().color(p.muted));
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if editing {
                                return;
                            }
                            let armed = self.confirm_delete.as_ref() == Some(note);
                            if armed {
                                if ui
                                    .button(egui::RichText::new("Delete").color(p.err))
                                    .on_hover_text("Click again to delete this note")
                                    .clicked()
                                {
                                    todo = Some((note.clone(), None));
                                }
                            } else if ui
                                .small_button("✕")
                                .on_hover_text("Delete this note")
                                .clicked()
                            {
                                self.confirm_delete = Some(note.clone());
                            }
                            if ui
                                .small_button("✎")
                                .on_hover_text("Edit this note")
                                .clicked()
                            {
                                self.editing = Some((note.clone(), note.text.clone()));
                                self.confirm_delete = None;
                            }
                        });
                    });
                    // Cancel is applied after the match: `buffer` borrows
                    // `self.editing` until then.
                    let mut cancel = false;
                    match &mut self.editing {
                        Some((n, buffer)) if n == note => {
                            ui.add(
                                egui::TextEdit::multiline(buffer)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.horizontal(|ui| {
                                let empty = buffer.trim().is_empty();
                                if ui
                                    .add_enabled(!empty, egui::Button::new("Save"))
                                    .on_hover_text("Saved with today's date")
                                    .clicked()
                                {
                                    // An edited note is a current note: it
                                    // takes today's date.
                                    let date = crate::workspace::today();
                                    todo = Some((note.clone(), Some(bullet(Some(&date), buffer))));
                                }
                                if ui.button("Cancel").clicked() {
                                    cancel = true;
                                }
                            });
                        }
                        _ => {
                            ui.add(egui::Label::new(&note.text).wrap());
                        }
                    }
                    if cancel {
                        self.editing = None;
                    }
                }
            });

        if let Some((note, new)) = todo {
            match change(root, &note, new.as_deref()) {
                Ok(()) => self.error = None,
                Err(e) => self.error = Some(e),
            }
            self.editing = None;
            self.confirm_delete = None;
            self.reread();
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# Project memory\n\
                        \n\
                        Notes Kognit's assistant keeps between sessions.\n\
                        \n\
                        - 2026-11-06: Run tests with --no-fail-fast.\n\
                        - 2026-11-07: The build needs\n  \
                          two lines to explain.\n\
                        A paragraph someone wrote by hand.\n\
                        - Undated, by hand.\n";

    #[test]
    fn notes_are_bullets_with_their_dates_and_continuations() {
        let notes = parse(FILE);
        assert_eq!(notes.len(), 3);
        assert_eq!(notes[0].date.as_deref(), Some("2026-11-06"));
        assert_eq!(notes[0].text, "Run tests with --no-fail-fast.");
        assert_eq!(notes[1].text, "The build needs\ntwo lines to explain.");
        assert_eq!(notes[2].date, None);
        assert_eq!(notes[2].text, "Undated, by hand.");
        // No panic on a note that starts with a wide character.
        assert_eq!(split_date("é2026-11-06: x").0, None);
    }

    #[test]
    fn changes_touch_only_that_note() {
        let dir = std::env::temp_dir().join(format!("kognit-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".kognit")).unwrap();
        let path = dir.join(MEMORY_FILE);
        std::fs::write(&path, FILE).unwrap();
        let notes = parse(FILE);

        // Delete the two-line note: the paragraph and the rest stay.
        change(&dir, &notes[1], None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("two lines"), "{text}");
        assert!(text.contains("A paragraph someone wrote by hand.\n"));
        assert_eq!(parse(&text).len(), 2);

        // An agent adds a note above it; the edit still finds its note.
        std::fs::write(&path, text.replace("- 2026", "- 2026-11-08: New.\n- 2026")).unwrap();
        let new = bullet(Some("2026-11-08"), "Run tests\nwith --no-fail-fast.");
        change(&dir, &notes[0], Some(&new)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let after = parse(&text);
        assert_eq!(after[0].text, "New.");
        assert_eq!(after[1].text, "Run tests\nwith --no-fail-fast.");
        assert_eq!(after[1].date.as_deref(), Some("2026-11-08"));

        // A note that is gone is an error, not a change somewhere else.
        assert!(change(&dir, &notes[1], None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ages_in_words() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 8).unwrap();
        assert_eq!(age("2026-11-08", today).unwrap().0, "today");
        assert_eq!(age("2026-11-07", today).unwrap().0, "yesterday");
        assert_eq!(
            age("2026-10-01", today).unwrap(),
            ("38 days ago".into(), 38)
        );
        assert!(age("soon", today).is_none());
    }
}
