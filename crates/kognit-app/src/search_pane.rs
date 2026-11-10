//! The Search pane: find text in every file of the project.
//!
//! One line of controls (what to find, how, and in which files) over a
//! list of the lines that match, grouped by file. A click opens the
//! editor at the line. The search runs on a thread of its own, a moment
//! after the typing stops, over the files git tracks or would track (the
//! same list the code map reads), so build output and other ignored
//! folders are not searched.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::bottom::Jump;
use crate::theme::Palette;

/// How long after the last keystroke the search starts: long enough not
/// to search for every letter of a word being typed.
const TYPING_PAUSE: Duration = Duration::from_millis(250);

/// A search stops collecting after this many matching lines, and after
/// this many in one file: a word found everywhere is not worth listing.
const MAX_MATCHES: usize = 5000;
const MAX_PER_FILE: usize = 500;

/// Files larger than this are not searched (data, generated code).
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// How much of a long line is shown.
const MAX_LINE_CHARS: usize = 240;

/// What is being looked for, and how.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Ask {
    query: String,
    /// Which files: parts of a path, or patterns with `*`, separated by
    /// commas; one that starts with `!` leaves files out. Empty: all.
    files: String,
    /// Upper and lower case must match.
    case: bool,
    /// Only as a whole word: `load`, not `reload`.
    word: bool,
    /// The query is a regular expression.
    regex: bool,
}

/// One matching line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hit {
    /// 1-based.
    line: usize,
    /// The line, without its indentation, cut if very long.
    text: String,
    /// Where in `text` the matches are, as byte ranges.
    spans: Vec<(usize, usize)>,
}

/// What a search found.
#[derive(Debug, Default)]
struct Found {
    /// Each file with a match (its path from the project folder), in
    /// path order.
    files: Vec<(String, Vec<Hit>)>,
    /// Matching lines in all.
    matches: usize,
    /// The search stopped at [`MAX_MATCHES`]: there are more.
    cut: bool,
    /// The query could not be read as a regular expression.
    error: Option<String>,
    took: Duration,
}

/// One row of the list on screen.
enum Row {
    /// A file's heading: its place in `Found::files`.
    File(usize),
    /// A match: the file's place, and the hit's in that file.
    Hit(usize, usize),
}

pub struct SearchPane {
    root: Option<PathBuf>,
    ask: Ask,
    /// The search the list shows (or is waiting for).
    asked: Option<Ask>,
    /// When the controls last changed: the search starts a moment later.
    changed_at: Option<Instant>,
    /// Counts the searches started. A worker that finds this moved on
    /// gives up: its search has been replaced.
    generation: Arc<AtomicU64>,
    running: bool,
    found: Option<Found>,
    rows: Vec<Row>,
    /// Put the keyboard in the query box on the next frame.
    focus: bool,
    tx: Sender<(u64, Found)>,
    rx: Receiver<(u64, Found)>,
}

impl Default for SearchPane {
    // Written out because a channel has no `Default`.
    fn default() -> Self {
        let (tx, rx) = channel();
        SearchPane {
            root: None,
            ask: Ask::default(),
            asked: None,
            changed_at: None,
            generation: Arc::new(AtomicU64::new(0)),
            running: false,
            found: None,
            rows: Vec::new(),
            focus: false,
            tx,
            rx,
        }
    }
}

impl SearchPane {
    /// The pane was called up (Ctrl+Shift+F): put the keyboard in the
    /// box, and if text was selected in the editor, look for that.
    pub fn open(&mut self, selection: Option<String>) {
        self.focus = true;
        if let Some(text) = selection {
            let text = text.trim();
            // One line, of a length someone would search for.
            if !text.is_empty() && !text.contains('\n') && text.chars().count() <= 120 {
                self.ask.query = text.to_owned();
                // A selection is literal text, whatever it contains.
                self.ask.regex = false;
                self.changed_at = Some(Instant::now() - TYPING_PAUSE);
            }
        }
    }

    /// Start the search for what the controls say, replacing any that is
    /// still running.
    fn start(&mut self, ctx: &egui::Context, root: &Path) {
        self.asked = Some(self.ask.clone());
        self.changed_at = None;
        // `fetch_add` returns the old count; this search is the next one.
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if self.ask.query.is_empty() {
            self.found = None;
            self.rows.clear();
            self.running = false;
            return;
        }
        self.running = true;
        let (ask, root) = (self.ask.clone(), root.to_path_buf());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let current = Arc::clone(&self.generation);
        std::thread::spawn(move || {
            let still_wanted = || current.load(Ordering::SeqCst) == generation;
            if let Some(found) = search(&root, &ask, still_wanted) {
                let _ = tx.send((generation, found));
                ctx.request_repaint();
            }
        });
    }

    /// Called every frame: take in a finished search, and start one when
    /// the typing has paused.
    pub fn poll(&mut self, ctx: &egui::Context, root: Option<&Path>) {
        if self.root.as_deref() != root {
            // Another folder: the results were the old one's.
            self.root = root.map(Path::to_path_buf);
            self.found = None;
            self.rows.clear();
            self.asked = None;
            self.running = false;
            self.generation.fetch_add(1, Ordering::SeqCst);
            if !self.ask.query.is_empty() {
                self.changed_at = Some(Instant::now());
            }
        }
        while let Ok((generation, found)) = self.rx.try_recv() {
            // Only the newest search's answer is wanted.
            if generation == self.generation.load(Ordering::SeqCst) {
                self.rows = rows_of(&found);
                self.found = Some(found);
                self.running = false;
            }
        }
        let (Some(root), Some(changed)) = (root, self.changed_at) else {
            return;
        };
        let waited = changed.elapsed();
        if waited >= TYPING_PAUSE {
            self.start(ctx, root);
        } else {
            // egui draws only on input; come back when the pause is over.
            ctx.request_repaint_after(TYPING_PAUSE - waited);
        }
    }

    /// Draw the pane. Returns the place to open in the editor, if a row
    /// was clicked.
    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette) -> Option<Jump> {
        let Some(root) = self.root.clone() else {
            ui.label(egui::RichText::new("Open a folder to search its files.").color(p.muted));
            return None;
        };
        let before = self.ask.clone();
        let mut now = false;
        self.controls(ui, p, &mut now);
        if now {
            // Enter, or the refresh button: search at once, also when
            // nothing was changed (the files may have).
            let ctx = ui.ctx().clone();
            self.start(&ctx, &root);
        } else if self.ask != before {
            self.changed_at = Some(Instant::now());
        }
        let Some(found) = &self.found else {
            let hint = if self.ask.query.is_empty() {
                "Type what to find. Aa: match upper and lower case. ab: whole words only. \
                 .*: a regular expression. \"In files\" narrows it: src/, *.rs, !*.md."
            } else {
                "Searching…"
            };
            ui.label(egui::RichText::new(hint).small().color(p.muted));
            return None;
        };
        if let Some(error) = &found.error {
            ui.label(
                egui::RichText::new(format!("Not a regular expression: {error}")).color(p.err),
            );
            return None;
        }
        if found.files.is_empty() {
            ui.label(egui::RichText::new("Nothing found.").color(p.muted));
            return None;
        }
        let mut open: Option<(String, usize)> = None;
        // A list to read down: closer set than buttons, and never wrapped.
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let row_height =
            ui.text_style_height(&egui::TextStyle::Body) + 2.0 * ui.spacing().button_padding.y;
        let mono = egui::FontId::monospace(ui.text_style_height(&egui::TextStyle::Small));
        egui::ScrollArea::vertical()
            .id_salt("search_rows")
            .auto_shrink([false, false])
            // Only the rows in view are laid out.
            .show_rows(ui, row_height, self.rows.len(), |ui, range| {
                for row in &self.rows[range] {
                    match *row {
                        Row::File(f) => {
                            let (rel, hits) = &found.files[f];
                            ui.horizontal(|ui| {
                                let name = egui::RichText::new(rel).strong();
                                if ui
                                    .selectable_label(false, name)
                                    .on_hover_text("Open at the first match")
                                    .clicked()
                                {
                                    open = Some((rel.clone(), hits[0].line));
                                }
                                ui.label(
                                    egui::RichText::new(hits.len().to_string()).color(p.muted),
                                );
                            });
                        }
                        Row::Hit(f, h) => {
                            let (rel, hits) = &found.files[f];
                            let hit = &hits[h];
                            let text = hit_text(hit, p, &mono);
                            if ui.selectable_label(false, text).clicked() {
                                open = Some((rel.clone(), hit.line));
                            }
                        }
                    }
                }
            });
        open.map(|(rel, line)| Jump {
            path: root.join(rel),
            line,
        })
    }

    /// The top line: the query, its three switches, the files to look in,
    /// and what was found. `now` is set when a search is asked for at
    /// once.
    fn controls(&mut self, ui: &mut egui::Ui, p: &Palette, now: &mut bool) {
        ui.horizontal(|ui| {
            let query = ui.add(
                egui::TextEdit::singleline(&mut self.ask.query)
                    .hint_text("Find in files")
                    .desired_width(260.0),
            );
            if std::mem::take(&mut self.focus) {
                query.request_focus();
            }
            // Enter leaves a box; that is the moment to search. (Read once,
            // here: a closure holding `ui` could not be kept while the
            // widgets below borrow it.)
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            *now |= enter && query.lost_focus();
            for (on, label, tip) in [
                (&mut self.ask.case, "Aa", "Match upper and lower case"),
                (&mut self.ask.word, "ab", "Whole words only"),
                (
                    &mut self.ask.regex,
                    ".*",
                    "The text is a regular expression",
                ),
            ] {
                if ui.selectable_label(*on, label).on_hover_text(tip).clicked() {
                    *on = !*on;
                }
            }
            let files = ui
                .add(
                    egui::TextEdit::singleline(&mut self.ask.files)
                        .hint_text("In files: src/, *.rs")
                        .desired_width(170.0),
                )
                .on_hover_text(
                    "Only files whose path has one of these in it, separated by commas. \
                     A * stands for anything (*.rs). A ! in front leaves files out (!*.md).",
                );
            *now |= enter && files.lost_focus();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.running {
                    ui.spinner();
                } else if ui
                    // Font Awesome's refresh icon: the fonts have no ↻.
                    .small_button("\u{f021}")
                    .on_hover_text("Search again (the files may have changed)")
                    .clicked()
                {
                    *now = true;
                }
                if let Some(found) = &self.found {
                    if found.error.is_none() && !found.files.is_empty() {
                        let more = if found.cut { " or more" } else { "" };
                        let line = format!(
                            "{}{more} in {} ({:.2} s)",
                            plural(found.matches, "line"),
                            plural(found.files.len(), "file"),
                            found.took.as_secs_f32()
                        );
                        ui.add(
                            egui::Label::new(egui::RichText::new(line).small().color(p.muted))
                                .truncate(),
                        );
                    }
                }
            });
        });
        ui.add_space(2.0);
    }
}

/// "1 line", "3 lines".
fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// The list's rows for what was found: each file's heading, then its hits.
fn rows_of(found: &Found) -> Vec<Row> {
    let mut rows = Vec::new();
    for (f, (_, hits)) in found.files.iter().enumerate() {
        rows.push(Row::File(f));
        rows.extend((0..hits.len()).map(|h| Row::Hit(f, h)));
    }
    rows
}

/// A hit as it is drawn: the line number, then the line with its matches
/// picked out.
fn hit_text(hit: &Hit, p: &Palette, font: &egui::FontId) -> egui::text::LayoutJob {
    let plain = |color: egui::Color32| egui::TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    let matched = egui::TextFormat {
        background: p.active,
        ..plain(p.text)
    };
    let mut job = egui::text::LayoutJob::default();
    // Right-aligned in five columns, so the text starts level.
    job.append(&format!("{:>5}  ", hit.line), 0.0, plain(p.muted));
    let mut at = 0;
    for &(start, end) in &hit.spans {
        if start > at {
            job.append(&hit.text[at..start], 0.0, plain(p.text));
        }
        job.append(&hit.text[start..end], 0.0, matched.clone());
        at = end;
    }
    job.append(&hit.text[at..], 0.0, plain(p.text));
    job
}

/// The regular expression for a search, or why the query is not one.
fn pattern(ask: &Ask) -> Result<regex::Regex, String> {
    // Plain text is searched for as written: `escape` takes the meaning
    // out of `.`, `(` and the rest.
    let mut text = if ask.regex {
        ask.query.clone()
    } else {
        regex::escape(&ask.query)
    };
    if ask.word {
        text = format!(r"\b(?:{text})\b");
    }
    regex::RegexBuilder::new(&text)
        .case_insensitive(!ask.case)
        .build()
        // The first line of regex's message says what is wrong.
        .map_err(|e| e.to_string().lines().last().unwrap_or("").trim().to_owned())
}

/// Whether the file at `rel` is one the "In files" box asks for.
fn wanted(rel: &str, files: &str) -> bool {
    let parts: Vec<&str> = files
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "!")
        .collect();
    let fits = |part: &str| {
        if part.contains(['*', '?']) {
            glob(part).is_some_and(|g| g.is_match(rel))
        } else {
            rel.contains(part)
        }
    };
    // Left out by any `!part`; let in by any plain part (or by there
    // being none).
    let (leave_out, let_in): (Vec<&str>, Vec<&str>) =
        parts.iter().partition(|part| part.starts_with('!'));
    if leave_out.iter().any(|part| fits(&part[1..])) {
        return false;
    }
    let_in.is_empty() || let_in.iter().any(|part| fits(part))
}

/// A pattern with `*` (anything) and `?` (one character) as a regular
/// expression. `*.rs` fits a path that ends that way; `src/*` one that
/// starts that way; the pattern may also fit from any folder on.
fn glob(pattern: &str) -> Option<regex::Regex> {
    let mut text = String::from("(?:^|/)");
    for c in pattern.chars() {
        match c {
            '*' => text.push_str(".*"),
            '?' => text.push('.'),
            c => text.push_str(&regex::escape(&c.to_string())),
        }
    }
    text.push('$');
    regex::Regex::new(&text).ok()
}

/// Search the project's files. `still_wanted` is asked between files; when
/// it says no (a newer search was started) this one stops and returns
/// `None`.
fn search(root: &Path, ask: &Ask, still_wanted: impl Fn() -> bool) -> Option<Found> {
    let started = Instant::now();
    let mut found = Found::default();
    let pattern = match pattern(ask) {
        Ok(pattern) => pattern,
        Err(why) => {
            found.error = Some(why);
            return Some(found);
        }
    };
    let mut paths = crate::codemap::project_files(root);
    paths.sort();
    for path in paths {
        if !still_wanted() {
            return None;
        }
        let rel = crate::workspace::display_rel(root, &path);
        if !wanted(&rel, &ask.files) {
            continue;
        }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > MAX_FILE_BYTES {
            continue;
        }
        // Not text (a picture, a program): `read_to_string` refuses it.
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let hits = hits_in(&text, &pattern, MAX_MATCHES - found.matches);
        if hits.is_empty() {
            continue;
        }
        found.matches += hits.len();
        found.files.push((rel, hits));
        if found.matches >= MAX_MATCHES {
            found.cut = true;
            break;
        }
    }
    found.took = started.elapsed();
    Some(found)
}

/// The lines of `text` that `pattern` matches, `most` at most (and no more
/// than a file's share).
fn hits_in(text: &str, pattern: &regex::Regex, most: usize) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (index, line) in text.lines().enumerate() {
        // Most lines do not match: ask once before collecting.
        if !pattern.is_match(line) {
            continue;
        }
        // Shown without its indentation; the matches are then that much
        // further left.
        let shown = line.trim_start();
        let indent = line.len() - shown.len();
        let (shown, cut_at) = cut_long(shown);
        let spans = pattern
            .find_iter(line)
            // A pattern can match nothing at all (`x*`): not worth a mark.
            .filter(|m| m.end() > m.start())
            .filter_map(|m| {
                let start = m.start().checked_sub(indent)?;
                let end = (m.end() - indent).min(cut_at);
                (start < end).then_some((start, end))
            })
            .collect();
        hits.push(Hit {
            line: index + 1,
            text: shown.to_owned(),
            spans,
        });
        if hits.len() >= most.min(MAX_PER_FILE) {
            break;
        }
    }
    hits
}

/// `line` cut to what is shown of a long one, and where it was cut (its
/// own length if it was not). The cut is made between two characters,
/// never inside one.
fn cut_long(line: &str) -> (&str, usize) {
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((at, _)) => (&line[..at], at),
        None => (line, line.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(query: &str) -> Ask {
        Ask {
            query: query.to_owned(),
            ..Ask::default()
        }
    }

    #[test]
    fn lines_are_found_with_where_the_matches_are() {
        let text = "fn load() {\n    let reload = Load::new();\n    reload.load();\n}\n";
        // Any case, anywhere in a word.
        let any = pattern(&ask("load")).unwrap();
        let hits = hits_in(text, &any, 100);
        assert_eq!(hits.iter().map(|h| h.line).collect::<Vec<_>>(), [1, 2, 3]);
        // The second line is shown without its indentation, and its two
        // matches are marked in what is shown.
        assert_eq!(hits[1].text, "let reload = Load::new();");
        let marked: Vec<&str> = hits[1]
            .spans
            .iter()
            .map(|&(a, b)| &hits[1].text[a..b])
            .collect();
        assert_eq!(marked, ["load", "Load"]);
        // Case and whole words narrow it.
        let exact = pattern(&Ask {
            case: true,
            word: true,
            ..ask("load")
        })
        .unwrap();
        let lines: Vec<usize> = hits_in(text, &exact, 100).iter().map(|h| h.line).collect();
        assert_eq!(lines, [1, 3]);
        // Plain text is literal; a regular expression is one when asked.
        assert!(hits_in("a.b\naxb\n", &pattern(&ask("a.b")).unwrap(), 9).len() == 1);
        let dot = Ask {
            regex: true,
            ..ask("a.b")
        };
        assert!(hits_in("a.b\naxb\n", &pattern(&dot).unwrap(), 9).len() == 2);
        let broken = Ask {
            regex: true,
            ..ask("(")
        };
        assert!(pattern(&broken).is_err());
        // No more than asked for.
        assert_eq!(
            hits_in("x\nx\nx\n", &pattern(&ask("x")).unwrap(), 2).len(),
            2
        );
    }

    #[test]
    fn a_long_line_is_cut_between_characters() {
        let long = "é".repeat(MAX_LINE_CHARS + 10);
        let (shown, at) = cut_long(&long);
        assert_eq!(shown.chars().count(), MAX_LINE_CHARS);
        assert_eq!(at, shown.len());
        // A match past the cut is not marked; one across it is cut short.
        let line = format!("{}needle", "a".repeat(MAX_LINE_CHARS - 3));
        let hits = hits_in(&line, &pattern(&ask("needle")).unwrap(), 9);
        assert_eq!(hits[0].spans, [(MAX_LINE_CHARS - 3, MAX_LINE_CHARS)]);
    }

    #[test]
    fn the_files_box_lets_in_and_leaves_out() {
        assert!(wanted("src/app.rs", ""));
        assert!(wanted("src/app.rs", "src/"));
        assert!(!wanted("docs/a.md", "src/"));
        assert!(wanted("src/app.rs", "*.rs"));
        assert!(!wanted("src/app.rs.bak", "*.rs"));
        assert!(wanted("crates/x/src/ui/a.rs", "src/*"));
        assert!(wanted("docs/a.md", "src/, *.md"));
        // Left out wins, and alone it means "all but".
        assert!(!wanted("docs/a.md", "*.md, !docs/"));
        assert!(wanted("src/app.rs", "!*.md"));
        assert!(!wanted("README.md", "!*.md"));
    }

    #[test]
    fn a_search_reads_the_projects_files_and_can_be_called_off() {
        let dir = std::env::temp_dir().join(format!("kognit-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn needle() {}\n// needle\n").unwrap();
        std::fs::write(dir.join("notes.md"), "no such thing\nNeedle here\n").unwrap();
        // Not text: passed over.
        std::fs::write(dir.join("pic.bin"), [0xff, 0xfe, 0x00, b'n']).unwrap();
        let found = search(&dir, &ask("needle"), || true).unwrap();
        assert_eq!(found.matches, 3);
        let files: Vec<(&str, usize)> = found
            .files
            .iter()
            .map(|(rel, hits)| (rel.as_str(), hits.len()))
            .collect();
        assert_eq!(files, [("notes.md", 1), ("src/a.rs", 2)]);
        // A heading per file, then its hits.
        assert_eq!(rows_of(&found).len(), 5);
        // Narrowed to some files.
        let only = Ask {
            files: "*.rs".to_owned(),
            ..ask("needle")
        };
        assert_eq!(search(&dir, &only, || true).unwrap().files.len(), 1);
        // Replaced by a newer search: it gives up.
        assert!(search(&dir, &ask("needle"), || false).is_none());
        // A query that is not a regular expression says so.
        let broken = Ask {
            regex: true,
            ..ask("(")
        };
        assert!(search(&dir, &broken, || true).unwrap().error.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
