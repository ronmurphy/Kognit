//! The To do pane: a checklist the user and agents share, kept in
//! `TASKLIST.md` at the workspace root.
//!
//! Memory (`memory.rs`) is the agent's notebook: what is true about the
//! project. This is the plan: what is still to be done, which the user
//! and an agent may see differently, so both edit it. The user adds,
//! ticks, edits and deletes items here; agents edit the file with their
//! own tools, and every new conversation is told which items are open
//! (`open_items`, in the system prompt or the ACP preamble).
//!
//! The file is a plain Markdown checklist, so it reads well on GitHub and
//! can be committed for a team:
//!
//! ```markdown
//! # To do
//!
//! ## Git
//! - [ ] Add git2 for a Git pane
//! - [x] Show the branch in the editor header
//! ```
//!
//! An item is a bullet (`bullets.rs`), ticked when it starts `[x]`.
//! Headings below the title group items; other lines are left alone.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crate::bullets;
use crate::theme::Palette;

/// The checklist's file, in the workspace root.
pub const TODO_FILE: &str = "TASKLIST.md";
/// Open items given to each new conversation are capped at this size.
const MAX_OPEN_BYTES: usize = 8 * 1024;

/// One item of the checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub done: bool,
    pub text: String,
}

/// A bullet's body as an item: `[ ] text`, `[x] text`, or (a plain
/// bullet someone wrote) an open item.
fn item_of(body: &str) -> Item {
    for (mark, done) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
        if let Some(rest) = body.strip_prefix(mark) {
            return Item {
                done,
                text: rest.trim_start().to_owned(),
            };
        }
    }
    Item {
        done: false,
        text: body.to_owned(),
    }
}

/// An item as it is written in the file.
fn line_of(done: bool, text: &str) -> String {
    let mark = if done { "[x]" } else { "[ ]" };
    bullets::format(&format!("{mark} {}", text.trim()))
}

/// What the pane lists, in file order: section headings and items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Heading(String),
    Item(Item),
}

/// The rows of `TASKLIST.md`'s text. The `#` title is the file's name,
/// not a section, so only `##` and deeper headings are listed.
pub fn parse(text: &str) -> Vec<Row> {
    let items = bullets::bullets(text);
    let mut rows = Vec::new();
    let mut next = items.iter().peekable();
    for (i, line) in text.lines().enumerate() {
        // Items start on their first line; headings are single lines that
        // are not inside an item.
        if let Some(b) = next.next_if(|b| b.lines.start == i) {
            rows.push(Row::Item(item_of(&b.body)));
        } else if line.starts_with("##") {
            rows.push(Row::Heading(line.trim_start_matches('#').trim().to_owned()));
        }
    }
    rows
}

/// The open items, as Markdown lines, for an agent's context. None when
/// there is no list or nothing is open.
pub fn open_items(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(TODO_FILE)).ok()?;
    let mut out = String::new();
    for row in parse(&text) {
        match row {
            Row::Heading(h) => out.push_str(&format!("{h}:\n")),
            Row::Item(item) if !item.done => {
                out.push_str(&line_of(false, &item.text));
                out.push('\n');
            }
            Row::Item(_) => {}
        }
        if out.len() > MAX_OPEN_BYTES {
            out.push_str("... (more in TASKLIST.md)\n");
            break;
        }
    }
    // Headings alone (every item under them done) are not worth sending.
    out.lines()
        .any(|l| l.starts_with("- "))
        .then(|| drop_empty_headings(&out))
}

/// Remove `Heading:` lines with no open item after them.
fn drop_empty_headings(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let heading = !line.starts_with("- ") && !line.starts_with("  ");
        let has_items = lines.get(i + 1).is_some_and(|n| n.starts_with("- "));
        if !heading || has_items {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Add an open item at the end of the list, creating the file with a
/// title if there is none.
fn add(root: &Path, text: &str) -> Result<(), String> {
    let path = root.join(TODO_FILE);
    let mut out = std::fs::read_to_string(&path).unwrap_or_default();
    if out.trim().is_empty() {
        out = "# To do\n\n".to_owned();
    } else if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&line_of(false, text));
    out.push('\n');
    std::fs::write(&path, out).map_err(|e| e.to_string())
}

/// Replace `target` with `new`, or delete it when `new` is None.
fn set_item(root: &Path, target: &Item, new: Option<&str>) -> Result<(), String> {
    bullets::change_in_file(&root.join(TODO_FILE), |b| item_of(b) == *target, new)
}

/// Delete every ticked item.
fn clear_done(root: &Path) -> Result<usize, String> {
    let path = root.join(TODO_FILE);
    let mut text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut removed = 0;
    // Remove from the bottom up, so earlier line numbers stay right.
    for b in bullets::bullets(&text).iter().rev() {
        if item_of(&b.body).done {
            text = bullets::splice(&text, &b.lines, None);
            removed += 1;
        }
    }
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(removed)
}

/// What the pane asks the app to do.
pub enum Action {
    /// Open TASKLIST.md in the editor.
    OpenFile(PathBuf),
}

/// What to change once the list is drawn (it is borrowed while drawing).
enum Change {
    Add(String),
    Set(Item, Option<String>),
    ClearDone,
}

/// The pane's state between frames.
#[derive(Default)]
pub struct TodoPane {
    root: Option<PathBuf>,
    rows: Vec<Row>,
    read_mtime: Option<SystemTime>,
    checked_at: Option<Instant>,
    editing: Option<(Item, String)>,
    confirm_delete: Option<Item>,
    confirm_clear: bool,
    hide_done: bool,
    new_item: String,
    error: Option<String>,
}

impl TodoPane {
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
        let path = root.join(TODO_FILE);
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if same_root && mtime == self.read_mtime {
            return;
        }
        if !same_root {
            *self = TodoPane::default();
            self.root = Some(root.to_path_buf());
            self.checked_at = Some(Instant::now());
        }
        self.read_mtime = mtime;
        self.rows = parse(&std::fs::read_to_string(&path).unwrap_or_default());
    }

    /// `busy`: an agent turn is running. The list is then read-only: the
    /// file is in the workspace, so a change made now would show up in the
    /// agent's review at the end of the turn as if the agent had made it.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        root: Option<&Path>,
        busy: bool,
    ) -> Option<Action> {
        let Some(root) = root else {
            ui.label(egui::RichText::new("Open a folder to keep a to-do list.").color(p.muted));
            return None;
        };
        self.refresh(root);
        // egui draws only on input; look for an agent's edits now and then.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(2));
        let mut action = None;
        let mut todo: Option<Change> = None;

        let items = || {
            self.rows.iter().filter_map(|r| match r {
                Row::Item(i) => Some(i),
                Row::Heading(_) => None,
            })
        };
        let open = items().filter(|i| !i.done).count();
        let done = items().filter(|i| i.done).count();

        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(format!("{open} open")).strong());
            ui.label(egui::RichText::new(format!("· {done} done")).color(p.muted));
            ui.checkbox(&mut self.hide_done, "Hide done");
            if done > 0 {
                ui.add_enabled_ui(!busy, |ui| {
                    if self.confirm_clear {
                        if ui
                            .button(egui::RichText::new("Clear done").color(p.err))
                            .on_hover_text("Click again to delete every ticked item")
                            .clicked()
                        {
                            todo = Some(Change::ClearDone);
                        }
                    } else if ui
                        .small_button("Clear done…")
                        .on_hover_text("Delete the ticked items")
                        .clicked()
                    {
                        self.confirm_clear = true;
                    }
                });
            }
            if ui
                .small_button("Open TASKLIST.md")
                .on_hover_text("Edit the whole list in the editor")
                .clicked()
            {
                action = Some(Action::OpenFile(root.join(TODO_FILE)));
            }
        });
        if busy {
            ui.label(
                egui::RichText::new(
                    "The agent is working; the list can change when the turn ends.",
                )
                .small()
                .color(p.accent),
            );
        }

        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                let add =
                    ui.add_enabled(!self.new_item.trim().is_empty(), egui::Button::new("Add"));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.new_item)
                        .hint_text("Something to do…")
                        .desired_width(ui.available_width()),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (add.clicked() || entered) && !self.new_item.trim().is_empty() {
                    todo = Some(Change::Add(std::mem::take(&mut self.new_item)));
                }
            });
        });
        if let Some(e) = &self.error {
            ui.colored_label(p.err, e);
        }
        ui.add_space(4.0);

        if self.rows.iter().all(|r| matches!(r, Row::Heading(_))) {
            ui.label(
                egui::RichText::new(format!(
                    "Nothing to do yet. Items you add go in {TODO_FILE} in the folder \
                     root; agents can add and tick items too, and every new \
                     conversation is told which are open."
                ))
                .color(p.muted),
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt("todo_items")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // A copy to loop over: `item_row` needs `self` mutably.
                    let rows = self.rows.clone();
                    ui.add_enabled_ui(!busy, |ui| {
                        for row in &rows {
                            match row {
                                Row::Heading(h) => {
                                    ui.add_space(4.0);
                                    ui.label(egui::RichText::new(h).small().strong());
                                }
                                Row::Item(item) if item.done && self.hide_done => {}
                                Row::Item(item) => {
                                    if let Some(c) = self.item_row(ui, p, item) {
                                        todo = Some(c);
                                    }
                                }
                            }
                        }
                    });
                });
        }

        if let Some(change) = todo {
            let result = match change {
                Change::Add(text) => add(root, &text),
                Change::Set(item, new) => set_item(root, &item, new.as_deref()),
                Change::ClearDone => clear_done(root).map(|_| ()),
            };
            self.error = result.err();
            self.editing = None;
            self.confirm_delete = None;
            self.confirm_clear = false;
            // Read the file again on the next frame.
            self.checked_at = None;
            self.read_mtime = None;
        }
        action
    }

    /// One item: its checkbox, its text, and edit and delete buttons (or
    /// the edit box). Returns a change to make.
    fn item_row(&mut self, ui: &mut egui::Ui, p: &Palette, item: &Item) -> Option<Change> {
        let mut out = None;
        let editing = self.editing.as_ref().is_some_and(|(i, _)| i == item);
        ui.horizontal_top(|ui| {
            let mut ticked = item.done;
            if ui.checkbox(&mut ticked, "").changed() {
                out = Some(Change::Set(item.clone(), Some(line_of(ticked, &item.text))));
            }
            // The text gets what is left after the two buttons.
            let width = (ui.available_width() - 60.0).max(60.0);
            ui.vertical(|ui| {
                ui.set_max_width(width);
                let mut text = egui::RichText::new(&item.text);
                if item.done {
                    text = text.strikethrough().color(p.muted);
                }
                ui.add(egui::Label::new(text).wrap());
            });
            if editing {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if self.confirm_delete.as_ref() == Some(item) {
                    if ui
                        .button(egui::RichText::new("Delete").color(p.err))
                        .on_hover_text("Click again to delete this item")
                        .clicked()
                    {
                        out = Some(Change::Set(item.clone(), None));
                    }
                } else if ui
                    .small_button("✕")
                    .on_hover_text("Delete this item")
                    .clicked()
                {
                    self.confirm_delete = Some(item.clone());
                }
                if ui
                    .small_button("✎")
                    .on_hover_text("Edit this item")
                    .clicked()
                {
                    self.editing = Some((item.clone(), item.text.clone()));
                    self.confirm_delete = None;
                }
            });
        });
        // The edit box sits under the item. Cancel is applied after the
        // match: `buffer` borrows `self.editing` until then.
        let mut cancel = false;
        if let Some((i, buffer)) = &mut self.editing {
            if i == item {
                ui.add(
                    egui::TextEdit::multiline(buffer)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!buffer.trim().is_empty(), egui::Button::new("Save"))
                        .clicked()
                    {
                        out = Some(Change::Set(item.clone(), Some(line_of(item.done, buffer))));
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            }
        }
        if cancel {
            self.editing = None;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# To do\n\
                        \n\
                        Plans for Kognit.\n\
                        \n\
                        ## Git\n\
                        - [ ] Add git2 for a Git pane\n\
                        - [x] Show the branch\n\
                        ## Later\n\
                        - [X] Done long ago\n\
                        - A plain bullet,\n  \
                          on two lines.\n";

    #[test]
    fn rows_are_headings_and_items_in_order() {
        let rows = parse(FILE);
        let item = |done, text: &str| {
            Row::Item(Item {
                done,
                text: text.into(),
            })
        };
        assert_eq!(
            rows,
            vec![
                Row::Heading("Git".into()),
                item(false, "Add git2 for a Git pane"),
                item(true, "Show the branch"),
                Row::Heading("Later".into()),
                item(true, "Done long ago"),
                item(false, "A plain bullet,\non two lines."),
            ]
        );
    }

    #[test]
    fn add_tick_edit_delete_and_clear() {
        let root = std::env::temp_dir().join(format!("kognit-todo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(TODO_FILE);
        let items = |text: &str| -> Vec<Item> {
            parse(text)
                .into_iter()
                .filter_map(|r| match r {
                    Row::Item(i) => Some(i),
                    Row::Heading(_) => None,
                })
                .collect()
        };

        // The first item creates the file with a title.
        add(&root, "Write the tests").unwrap();
        add(&root, "Ship it").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# To do\n\n- [ ] Write the tests\n- [ ] Ship it\n");

        // Tick one, found by content.
        let first = items(&text)[0].clone();
        set_item(&root, &first, Some(&line_of(true, &first.text))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(items(&text)[0].done);

        // Clear done removes only the ticked item; the title stays.
        assert_eq!(clear_done(&root).unwrap(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# To do\n\n- [ ] Ship it\n");

        // Delete; an item that is gone is an error.
        let ship = items(&text)[0].clone();
        set_item(&root, &ship, None).unwrap();
        assert!(set_item(&root, &ship, None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_items_for_the_agent_skip_done_and_empty_sections() {
        let root = std::env::temp_dir().join(format!("kognit-todo-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(open_items(&root), None, "no file");
        std::fs::write(root.join(TODO_FILE), FILE).unwrap();
        assert_eq!(
            open_items(&root).unwrap(),
            "Git:\n- [ ] Add git2 for a Git pane\nLater:\n- [ ] A plain bullet,\n  on two lines.\n"
        );
        std::fs::write(root.join(TODO_FILE), "# To do\n\n## Done\n- [x] all\n").unwrap();
        assert_eq!(open_items(&root), None, "nothing open");
        let _ = std::fs::remove_dir_all(&root);
    }
}
