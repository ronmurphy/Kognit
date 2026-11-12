//! The Code map pane: the project's code map (`codemap.rs`) as lists to
//! click through.
//!
//! On the left, one of three lists: every function and type with how
//! often it is used, every code file, or the "possibly unused" suspects.
//! On the right, what the map knows about the one picked: for a name,
//! who uses it (each line is a link) and what it calls; for a file, what
//! it defines and which files it is tied to. Clicking through names and
//! files is how one walks the map.
//!
//! The map itself is read on a thread of its own (`codemap::shared`,
//! which the agent's `code_map` tool shares): when a folder is opened,
//! and then every few seconds while this pane is on screen, where a
//! check costs only a look at the files' sizes and times.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::bottom::Jump;
use crate::codemap::{CodeMap, Def, FileReport, NameReport};
use crate::theme::Palette;

/// How long between looks at the files while the pane is showing.
const REFRESH: Duration = Duration::from_secs(4);

/// Which list is on the left.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Names,
    Files,
    Unused,
}

/// What the user picked to see on the right. Kept as text (a name as
/// one asks the map for it, a path), not as a place in the map, so it
/// stays picked when the map is read again.
#[derive(Clone, PartialEq, Eq)]
enum Pick {
    Name {
        /// The name, as one asks the map for it: `load`, `Tree::new`.
        asked: String,
        /// The one definition meant, when a row or a link said which:
        /// its file and line. Several things may share the name.
        at: Option<(String, usize)>,
    },
    File(String),
}

impl Pick {
    /// The pick for one definition.
    fn def(map: &CodeMap, def: &Def) -> Pick {
        Pick::Name {
            asked: map.asked_as(def),
            at: Some((map.rel(def.file).to_owned(), def.line)),
        }
    }

    /// The report for a picked name. The exact definition if the pick
    /// says which and it is still there; else whatever has the name.
    fn name_report(
        map: &CodeMap,
        asked: &str,
        at: &Option<(String, usize)>,
    ) -> Result<NameReport, String> {
        // The bare name: `new` of `Tree::new` or `Tree.new`.
        let name = asked.rsplit([':', '.']).next().unwrap_or(asked);
        let exact = at
            .as_ref()
            .and_then(|(rel, line)| map.def_at(rel, *line, name));
        match exact {
            Some(id) => Ok(map.report_of(vec![id])),
            None => map.name_report(asked),
        }
    }
}

/// The right-hand side for the current pick, worked out once.
enum Shown {
    /// A name's report, or the sentence saying nothing has that name.
    Name(Result<NameReport, String>),
    /// A file's report; `None` if the file is not in the map (any more).
    File(Option<FileReport>),
}

/// A map and the lists made from it. Made on the worker thread: counting
/// every definition's uses takes a moment in a big project.
struct Loaded {
    map: Arc<CodeMap>,
    /// Every definition (its place in `map.defs`) with its uses, the
    /// most used first.
    names: Vec<(usize, u32)>,
    /// The code files (by number), in path order.
    files: Vec<usize>,
    /// The suspects (places in `map.defs`), by file and line.
    unused: Vec<usize>,
    /// The files nothing imports (by number), in path order.
    lone_files: Vec<usize>,
    /// The project's own definitions and code files, and the third-party
    /// ones (`vendor/`), for the line in the header.
    own: (usize, usize),
    others: (usize, usize),
}

impl Loaded {
    fn of(map: Arc<CodeMap>) -> Loaded {
        let mut names: Vec<(usize, u32)> = map
            .defs
            .iter()
            .enumerate()
            .map(|(id, def)| (id, map.uses_of(def)))
            .collect();
        // Most used first, then by name: `sort_by` on a pair of keys.
        names.sort_by(|a, b| {
            let by_name = || map.defs[a.0].name.cmp(&map.defs[b.0].name);
            b.1.cmp(&a.1).then_with(by_name)
        });
        let mut files = Vec::new();
        let (mut own, mut others) = ((0, 0), (0, 0));
        for (file, defs) in map.code_files() {
            files.push(file);
            let count = if map.is_third_party(file) {
                &mut others
            } else {
                &mut own
            };
            count.0 += defs;
            count.1 += 1;
        }
        files.sort_by(|a, b| map.rel(*a).cmp(map.rel(*b)));
        Loaded {
            unused: map.suspects(),
            lone_files: map.not_imported(),
            names,
            files,
            own,
            others,
            map,
        }
    }
}

/// What the worker thread sends back.
enum Reply {
    /// A new map, for the folder it was read from.
    Loaded(PathBuf, Box<Loaded>),
    /// Nothing has changed since the map the pane already has.
    Unchanged,
}

pub struct CodeMapPane {
    /// The folder the state belongs to.
    root: Option<PathBuf>,
    loaded: Option<Loaded>,
    /// A read is out; another is not started meanwhile.
    loading: bool,
    checked_at: Option<Instant>,
    /// When the pane was last drawn: it only keeps itself fresh while it
    /// is on screen.
    drawn_at: Option<Instant>,
    tab: Tab,
    query: String,
    pick: Option<Pick>,
    /// The right-hand side for `pick`; `None` until worked out, and
    /// again whenever the pick or the map changes.
    shown: Option<Shown>,
    /// Put the keyboard in the search box on the next frame.
    focus_query: bool,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
}

impl Default for CodeMapPane {
    // Written out because a channel has no `Default`.
    fn default() -> Self {
        let (tx, rx) = channel();
        CodeMapPane {
            root: None,
            loaded: None,
            loading: false,
            checked_at: None,
            drawn_at: None,
            tab: Tab::Names,
            query: String::new(),
            pick: None,
            shown: None,
            focus_query: false,
            tx,
            rx,
        }
    }
}

impl CodeMapPane {
    /// Read the map on a thread of its own. `shared` hands back the map
    /// it kept if no file has changed, and then there is nothing to do.
    fn load(&mut self, ctx: &egui::Context, root: &Path) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.checked_at = Some(Instant::now());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let root = root.to_path_buf();
        let have = self.loaded.as_ref().map(|l| Arc::clone(&l.map));
        std::thread::spawn(move || {
            let map = crate::codemap::shared(&root);
            // `ptr_eq`: is it the very map the pane has, not just one
            // like it.
            let same = have.is_some_and(|have| Arc::ptr_eq(&have, &map));
            let reply = if same {
                Reply::Unchanged
            } else {
                Reply::Loaded(root, Box::new(Loaded::of(map)))
            };
            // The pane may be gone; then nobody is listening.
            let _ = tx.send(reply);
            ctx.request_repaint();
        });
    }

    /// Called every frame, whether or not the pane is on screen. Reads
    /// the map when a folder is opened (so the agent's first question is
    /// answered at once, and the pane has it when first shown), takes in
    /// what the worker sends, and while the pane is showing looks for
    /// changed files every few seconds.
    pub fn poll(&mut self, ctx: &egui::Context, root: Option<&Path>) {
        if self.root.as_deref() != root {
            // Another folder: start again. The search box and the picked
            // tab stay as they were.
            let (tab, query) = (self.tab, std::mem::take(&mut self.query));
            *self = CodeMapPane {
                root: root.map(Path::to_path_buf),
                tab,
                query,
                ..CodeMapPane::default()
            };
        }
        while let Ok(reply) = self.rx.try_recv() {
            self.loading = false;
            if let Reply::Loaded(for_root, loaded) = reply {
                if Some(for_root.as_path()) == root {
                    self.loaded = Some(*loaded);
                    self.shown = None; // worked out again from the new map
                }
            }
        }
        let Some(root) = root else {
            return;
        };
        let on_screen = self
            .drawn_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1));
        let due = self.checked_at.is_none_or(|t| t.elapsed() >= REFRESH);
        // The first read, as soon as there is a folder; after that only
        // while someone can see the result.
        let first = self.loaded.is_none() && self.checked_at.is_none();
        if first || (on_screen && due && ctx.input(|i| i.focused)) {
            self.load(ctx, root);
        }
        if on_screen {
            // egui draws only on input; wake up for the next look.
            ctx.request_repaint_after(REFRESH);
        }
    }

    /// Show who uses `name` (the word under the editor's cursor).
    pub fn ask(&mut self, name: &str) {
        self.tab = Tab::Names;
        self.query = name.to_owned();
        self.pick = Some(Pick::Name {
            asked: name.to_owned(),
            at: None,
        });
        self.shown = None;
    }

    /// Put the keyboard in the search box (the pane was just called up).
    pub fn focus_search(&mut self) {
        self.focus_query = true;
    }

    /// Whether the right-hand side is showing `row`: it is the pick, or
    /// the pick is a bare name (from Shift+F12) and this row has it.
    fn shows(&self, row: &Pick) -> bool {
        match (&self.pick, row) {
            (Some(pick), row) if pick == row => true,
            (Some(Pick::Name { asked, at: None }), Pick::Name { asked: rows, .. }) => {
                // `Tree::new` and `Tree.new` both end in the bare `new`.
                asked == rows || rows.rsplit([':', '.']).next() == Some(asked.as_str())
            }
            _ => false,
        }
    }

    fn set_pick(&mut self, pick: Pick) {
        if self.pick.as_ref() != Some(&pick) {
            self.pick = Some(pick);
            self.shown = None;
        }
    }

    /// Draw the pane. Returns the place to open in the editor, if a link
    /// was clicked.
    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Palette) -> Option<Jump> {
        self.drawn_at = Some(Instant::now());
        let Some(root) = self.root.clone() else {
            ui.label(egui::RichText::new("Open a folder to map its code.").color(p.muted));
            return None;
        };
        let mut refresh = false;
        self.header(ui, p, &mut refresh);
        if refresh {
            // Asked for by hand: look now, whatever the clock says.
            let ctx = ui.ctx().clone();
            self.load(&ctx, &root);
        }
        let Some(loaded) = &self.loaded else {
            ui.label(egui::RichText::new("Reading the project's code…").color(p.muted));
            return None;
        };
        if loaded.map.defs.is_empty() {
            ui.label(
                egui::RichText::new(
                    "No functions or types found: this folder has no code in a language \
                     Kognit maps (Rust, Python, GDScript, JavaScript, TypeScript, C#, \
                     Java, C, C++, Visual Basic, Go, Kotlin, Swift, PHP, Ruby, Lua, shell).",
                )
                .small()
                .color(p.muted),
            );
            return None;
        }
        // The right-hand side, worked out when the pick or the map is new.
        if self.shown.is_none() {
            self.shown = self.pick.as_ref().map(|pick| match pick {
                Pick::Name { asked, at } => Shown::Name(Pick::name_report(&loaded.map, asked, at)),
                Pick::File(rel) => Shown::File(loaded.map.file_report(rel)),
            });
        }
        // What a click asks for; applied after the drawing, which only
        // reads `self`.
        let mut clicked = Clicked::default();
        let area = ui.available_rect_before_wrap();
        // The list gets two fifths of the width, within reason.
        let list_width = (area.width() * 0.4).clamp(200.0, 460.0).min(area.width());
        let (list_area, detail_area) = area.split_left_right_at_x(area.left() + list_width);
        ui.scope_builder(egui::UiBuilder::new().max_rect(list_area), |ui| {
            self.list(ui, p, loaded, &mut clicked);
        });
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(detail_area.shrink2(egui::vec2(8.0, 0.0))),
            |ui| self.detail(ui, p, loaded, &mut clicked),
        );
        // The space is used up, whatever the two halves needed.
        ui.allocate_rect(area, egui::Sense::hover());
        if let Some(pick) = clicked.pick {
            self.set_pick(pick);
        }
        clicked.open.map(|(rel, line)| Jump {
            path: root.join(rel),
            line,
        })
    }

    /// The top line: the search box, the three lists, how much is mapped.
    fn header(&mut self, ui: &mut egui::Ui, p: &Palette, refresh: &mut bool) {
        ui.horizontal(|ui| {
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Find a function, type or file")
                    .desired_width(220.0),
            );
            if std::mem::take(&mut self.focus_query) {
                search.request_focus();
            }
            if !self.query.is_empty() && ui.small_button("×").on_hover_text("Clear").clicked() {
                self.query.clear();
            }
            let unused = self
                .loaded
                .as_ref()
                .map_or(0, |l| l.unused.len() + l.lone_files.len());
            for (tab, label, tip) in [
                (
                    Tab::Names,
                    "Names".to_owned(),
                    "Every function and type, the most used first",
                ),
                (Tab::Files, "Files".to_owned(), "Every code file"),
                (
                    Tab::Unused,
                    format!("Unused? ({unused})"),
                    "What nothing else names, and files nothing imports: suspects for \
                     dead code, to be checked before anything is removed",
                ),
            ] {
                if ui
                    .selectable_label(self.tab == tab, label)
                    .on_hover_text(tip)
                    .clicked()
                {
                    self.tab = tab;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.loading {
                    ui.spinner();
                } else if ui
                    // Font Awesome's refresh icon: the fonts have no ↻.
                    .small_button("\u{f021}")
                    .on_hover_text("Read the project's files again")
                    .clicked()
                {
                    *refresh = true;
                }
                if let Some(l) = &self.loaded {
                    let mut line = format!(
                        "{} definitions in {} files",
                        thousands(l.own.0),
                        thousands(l.own.1)
                    );
                    let mut tip = String::from(
                        "Found by matching names in the text, with no compiler: two \
                         things with one name are counted together, and a use is only \
                         seen where the name is written. Between JavaScript modules, \
                         `import`, `export` and `require` are followed; Python's and \
                         components' imports tie files too.",
                    );
                    if l.others.1 > 0 {
                        line.push_str(&format!(" (+{} third-party)", thousands(l.others.1)));
                        tip.push_str(&format!(
                            "\n\n{} more definitions are in third-party folders \
                             (vendor/, node_modules/): they are found by a search, and \
                             kept out of the lists otherwise.",
                            thousands(l.others.0)
                        ));
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).small().color(p.muted))
                            .truncate(),
                    )
                    .on_hover_text(tip);
                }
            });
        });
        ui.add_space(2.0);
    }

    /// The left-hand list for the tab that is picked.
    fn list(&self, ui: &mut egui::Ui, p: &Palette, loaded: &Loaded, clicked: &mut Clicked) {
        let map = &loaded.map;
        let query = self.query.trim().to_lowercase();
        // With nothing typed, third-party code is left out; a search
        // finds it too.
        let wanted = |file: usize, text: &str| {
            if query.is_empty() {
                !map.is_third_party(file)
            } else {
                text.to_lowercase().contains(&query)
            }
        };
        // The rows: what each says, what picking it shows, and where a
        // double click goes.
        let rows: Vec<Row> = match self.tab {
            Tab::Names => loaded
                .names
                .iter()
                .map(|&(id, uses)| (&map.defs[id], uses))
                .filter(|(def, _)| wanted(def.file, &map.asked_as(def)))
                .map(|(def, uses)| Row::of_def(map, def, plural(uses as usize, "use")))
                .collect(),
            Tab::Unused => loaded
                .unused
                .iter()
                .map(|&id| &map.defs[id])
                .filter(|def| {
                    query.is_empty()
                        || wanted(def.file, &map.asked_as(def))
                        || wanted(def.file, map.rel(def.file))
                })
                .map(|def| Row::of_def(map, def, String::new()))
                // Then the files nothing imports: entry points, or dead.
                .chain(
                    loaded
                        .lone_files
                        .iter()
                        .filter(|&&file| query.is_empty() || wanted(file, map.rel(file)))
                        .map(|&file| Row {
                            label: map.rel(file).to_owned(),
                            note: "nothing imports this file".to_owned(),
                            pick: Pick::File(map.rel(file).to_owned()),
                            open: (map.rel(file).to_owned(), 1),
                        }),
                )
                .collect(),
            Tab::Files => loaded
                .files
                .iter()
                .filter(|&&file| wanted(file, map.rel(file)))
                .map(|&file| Row {
                    label: map.rel(file).to_owned(),
                    note: String::new(),
                    pick: Pick::File(map.rel(file).to_owned()),
                    open: (map.rel(file).to_owned(), 1),
                })
                .collect(),
        };
        if rows.is_empty() {
            let nothing = match (self.tab, query.is_empty()) {
                (Tab::Unused, true) => "Nothing looks unused: every name appears somewhere else.",
                _ => "Nothing matches.",
            };
            ui.label(egui::RichText::new(nothing).small().color(p.muted));
            return;
        }
        if self.tab == Tab::Unused {
            ui.label(
                egui::RichText::new("Suspects, not proof: check each before removing it.")
                    .small()
                    .color(p.muted),
            );
        }
        // A list to read down, so closer set than buttons: the text's
        // height and the padding a row's label has, and little between.
        ui.spacing_mut().item_spacing.y = 1.0;
        let row_height =
            ui.text_style_height(&egui::TextStyle::Body) + 2.0 * ui.spacing().button_padding.y;
        egui::ScrollArea::vertical()
            .id_salt(("codemap_list", self.tab as u8))
            .auto_shrink([false, false])
            // Only the rows in view are laid out: a big project has
            // thousands.
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for row in &rows[range] {
                    ui.horizontal(|ui| {
                        let picked = self.shows(&row.pick);
                        let label = ui
                            .selectable_label(picked, &row.label)
                            .on_hover_text(format!(
                                "{}:{}\nClick for what the map knows; double-click to open it.",
                                row.open.0, row.open.1
                            ));
                        if label.double_clicked() {
                            clicked.open = Some(row.open.clone());
                        } else if label.clicked() {
                            clicked.pick = Some(row.pick.clone());
                        }
                        ui.add(
                            egui::Label::new(egui::RichText::new(&row.note).color(p.muted))
                                .truncate(),
                        );
                    });
                }
            });
    }

    /// The right-hand side: what the map knows about the pick.
    fn detail(&self, ui: &mut egui::Ui, p: &Palette, loaded: &Loaded, clicked: &mut Clicked) {
        let map = &loaded.map;
        egui::ScrollArea::vertical()
            .id_salt("codemap_detail")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                self.detail_rows(ui, p, map, clicked);
            });
    }

    /// The rows of the right-hand side.
    fn detail_rows(&self, ui: &mut egui::Ui, p: &Palette, map: &CodeMap, clicked: &mut Clicked) {
        match &self.shown {
            None => {
                ui.label(
                    egui::RichText::new(
                        "Pick a name to see who uses it and what it calls, or a file \
                             to see what it defines and which files it is tied to. Every \
                             line number is a link. Shift+F12 in the editor asks about \
                             the word at the cursor.",
                    )
                    .small()
                    .color(p.muted),
                );
            }
            Some(Shown::Name(Err(nothing))) => {
                ui.label(egui::RichText::new(nothing).color(p.muted));
            }
            Some(Shown::Name(Ok(report))) => name_detail(ui, p, map, report, clicked),
            Some(Shown::File(None)) => {
                ui.label(
                    egui::RichText::new("That file is not in the map (any more).").color(p.muted),
                );
            }
            Some(Shown::File(Some(report))) => file_detail(ui, p, map, report, clicked),
        }
    }
}

/// What a click in the pane asks for.
#[derive(Default)]
struct Clicked {
    /// Show this on the right.
    pick: Option<Pick>,
    /// Open this file (path from the project folder) at this line.
    open: Option<(String, usize)>,
}

/// One row of the left-hand list.
struct Row {
    label: String,
    /// Said after it, in small grey type.
    note: String,
    pick: Pick,
    open: (String, usize),
}

impl Row {
    /// The row for a definition: "fn load", then `note` and where it is.
    fn of_def(map: &CodeMap, def: &Def, note: String) -> Row {
        let rel = map.rel(def.file);
        // The file's own name is enough in the list; the whole path is
        // in the hover text.
        let file = rel.rsplit('/').next().unwrap_or(rel);
        let place = format!("{file}:{}", def.line);
        Row {
            label: format!("{} {}", def.keyword, map.asked_as(def)),
            note: if note.is_empty() {
                place
            } else {
                format!("{note} · {place}")
            },
            pick: Pick::def(map, def),
            open: (rel.to_owned(), def.line),
        }
    }
}

/// "1 use", "3 uses".
fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{} {word}s", thousands(n))
    }
}

/// 12345 as "12,345".
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        // A comma before every group of three, counted from the right.
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A piece of text that acts as a link: accent-coloured, underlined
/// under the pointer.
fn link(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.add(egui::Link::new(text.into()))
}

/// A heading inside the right-hand side.
fn heading(ui: &mut egui::Ui, text: String) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(text).strong());
}

/// A name: where it is defined, who uses it, what it calls.
fn name_detail(
    ui: &mut egui::Ui,
    p: &Palette,
    map: &CodeMap,
    report: &NameReport,
    clicked: &mut Clicked,
) {
    let first = &map.defs[report.defs[0]];
    for &id in &report.defs {
        let def = &map.defs[id];
        let rel = map.rel(def.file);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!("{} {}", def.keyword, map.asked_as(def))).strong(),
            );
            if link(ui, format!("{rel}:{}", def.line))
                .on_hover_text("Open it")
                .clicked()
            {
                clicked.open = Some((rel.to_owned(), def.line));
            }
            if let Some(why) = def.reached_by {
                ui.label(
                    egui::RichText::new(format!("({why})"))
                        .small()
                        .color(p.muted),
                );
            }
        });
    }
    if report.defs.len() > 1 {
        ui.label(
            egui::RichText::new(format!(
                "{} definitions share this name: the uses below are of any of them.",
                report.defs.len()
            ))
            .small()
            .color(p.muted),
        );
    } else if report.sharing > 0 {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{} share this name; where they cannot be told apart, their uses \
                     are counted here too.",
                    plural(report.sharing, "other definition")
                ))
                .small()
                .color(p.muted),
            );
            if link(ui, "Show them all").clicked() {
                clicked.pick = Some(Pick::Name {
                    asked: first.name.clone(),
                    at: None,
                });
            }
        });
    }
    let (call, called) = if first.is_function() {
        ("call", "called")
    } else {
        ("use", "used")
    };
    if report.users.is_empty() {
        heading(ui, format!("Not {called} anywhere in the files read"));
        if !report.named.is_empty() {
            ui.label(
                egui::RichText::new(
                    "Its name is written without a call (passed as a value, or in text):",
                )
                .small()
                .color(p.muted),
            );
            for (file, lines) in &report.named {
                let rel = map.rel(*file);
                ui.horizontal_wrapped(|ui| {
                    file_link(ui, rel, clicked);
                    line_links(ui, rel, lines, clicked);
                });
            }
        }
    } else {
        heading(
            ui,
            format!(
                "{} in {}",
                plural(report.total_uses() as usize, call),
                plural(report.users.len(), "file")
            ),
        );
        for user in &report.users {
            let rel = map.rel(user.file);
            ui.horizontal_wrapped(|ui| {
                file_link(ui, rel, clicked);
                ui.label(egui::RichText::new(user.uses.to_string()).color(p.muted));
            });
            // Under the file, each function the uses are in, with its
            // lines.
            for place in &user.places {
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(14.0);
                    match place.inside {
                        Some(function) => {
                            let function = &map.defs[function];
                            if link(ui, format!("in {}", function.name))
                                .on_hover_text("Who uses this one?")
                                .clicked()
                            {
                                clicked.pick = Some(Pick::def(map, function));
                            }
                        }
                        None => {
                            ui.label(egui::RichText::new("at the top").color(p.muted));
                        }
                    }
                    line_links(ui, rel, &place.lines, clicked);
                });
            }
        }
    }
    if let Some(calls) = &report.calls {
        if calls.is_empty() {
            heading(ui, "Calls none of the project's own functions".to_owned());
        } else {
            heading(
                ui,
                format!(
                    "Calls {} of the project's own",
                    plural(calls.len(), "function")
                ),
            );
            for callee in calls {
                ui.horizontal_wrapped(|ui| {
                    // One definition: ask for exactly that one. Several:
                    // for the name they share.
                    let ask = match callee.defs[..] {
                        [one] => Pick::def(map, &map.defs[one]),
                        _ => Pick::Name {
                            asked: callee.name.clone(),
                            at: None,
                        },
                    };
                    if link(ui, &callee.name)
                        .on_hover_text("Who uses this one?")
                        .clicked()
                    {
                        clicked.pick = Some(ask);
                    }
                    let place = match callee.defs[..] {
                        [one] => {
                            let def = &map.defs[one];
                            format!("{}:{}", map.rel(def.file), def.line)
                        }
                        _ => format!("one of {} definitions", callee.defs.len()),
                    };
                    let times = if callee.count == 1 {
                        String::new()
                    } else {
                        format!("×{} · ", callee.count)
                    };
                    ui.label(egui::RichText::new(format!("{times}{place}")).color(p.muted));
                });
            }
        }
    }
}

/// A file: what it defines, the files it uses and the files that use it.
fn file_detail(
    ui: &mut egui::Ui,
    p: &Palette,
    map: &CodeMap,
    report: &FileReport,
    clicked: &mut Clicked,
) {
    let rel = map.rel(report.file);
    ui.horizontal_wrapped(|ui| {
        if link(ui, rel).on_hover_text("Open it").clicked() {
            clicked.open = Some((rel.to_owned(), 1));
        }
    });
    for (title, ties) in [
        ("Uses code from", &report.leans_on),
        ("Used by", &report.used_by),
    ] {
        if ties.is_empty() {
            heading(ui, format!("{title}: no other file"));
            continue;
        }
        heading(ui, format!("{title} {}", plural(ties.len(), "file")));
        for tie in ties {
            let other = map.rel(tie.file);
            ui.horizontal_wrapped(|ui| {
                if link(ui, other)
                    .on_hover_text("What the map knows about this file")
                    .clicked()
                {
                    clicked.pick = Some(Pick::File(other.to_owned()));
                }
                ui.label(egui::RichText::new(tie.text()).color(p.muted));
            });
        }
    }
    if !report.outside.is_empty() {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!(
                "Also imports from outside the files read (packages): {}",
                report.outside.join(", ")
            ))
            .small()
            .color(p.muted),
        );
    }
    if report.defines.is_empty() {
        heading(ui, "Defines nothing Kognit recognises".to_owned());
        return;
    }
    heading(ui, format!("Defines {}", report.defines.len()));
    for defined in &report.defines {
        let def = &map.defs[defined.def];
        ui.horizontal_wrapped(|ui| {
            if link(ui, def.line.to_string())
                .on_hover_text("Open this line")
                .clicked()
            {
                clicked.open = Some((rel.to_owned(), def.line));
            }
            if link(ui, format!("{} {}", def.keyword, def.name))
                .on_hover_text("Who uses this one?")
                .clicked()
            {
                clicked.pick = Some(Pick::def(map, def));
            }
            let mut note = defined.uses_text();
            if defined.sharing > 0 {
                note.push_str(" of this name, which others share");
            }
            if let Some(why) = def.reached_by {
                note.push_str(&format!(" · {why}"));
            }
            ui.label(egui::RichText::new(note).color(p.muted));
        });
    }
}

/// A file's path as a link that shows what the map knows about it.
fn file_link(ui: &mut egui::Ui, rel: &str, clicked: &mut Clicked) {
    if link(ui, rel)
        .on_hover_text("What the map knows about this file")
        .clicked()
    {
        clicked.pick = Some(Pick::File(rel.to_owned()));
    }
}

/// Line numbers as links, each opening the file there.
fn line_links(ui: &mut egui::Ui, rel: &str, lines: &[usize], clicked: &mut Clicked) {
    /// More than this many in one place is a wall of numbers.
    const MAX: usize = 60;
    for &line in lines.iter().take(MAX) {
        if link(ui, line.to_string())
            .on_hover_text(format!("Open {rel} at line {line}"))
            .clicked()
        {
            clicked.open = Some((rel.to_owned(), line));
        }
    }
    if lines.len() > MAX {
        ui.label(format!("and {} more", lines.len() - MAX));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_get_their_commas() {
        assert_eq!(thousands(7), "7");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(plural(1, "use"), "1 use");
        assert_eq!(plural(5189, "definition"), "5,189 definitions");
    }

    #[test]
    fn the_lists_are_made_from_the_map() {
        let lib = "fn helper() {}\nfn spare() {}\nfn main() {\n    helper();\n    helper();\n}\n";
        let map = Arc::new(CodeMap::of(&[
            ("src/main.rs", lib),
            ("vendor/x/lib.rs", "fn theirs() {}\n"),
        ]));
        let loaded = Loaded::of(Arc::clone(&map));
        // The most used first; then by name.
        let names: Vec<(&str, u32)> = loaded
            .names
            .iter()
            .map(|&(id, uses)| (map.defs[id].name.as_str(), uses))
            .collect();
        assert_eq!(
            names,
            [("helper", 2), ("main", 0), ("spare", 0), ("theirs", 0)]
        );
        let unused: Vec<&str> = loaded
            .unused
            .iter()
            .map(|&id| map.defs[id].name.as_str())
            .collect();
        assert_eq!(unused, ["spare"]);
        // The project's own code and the vendored code are counted apart.
        assert_eq!(loaded.own, (3, 1));
        assert_eq!(loaded.others, (1, 1));
        assert_eq!(loaded.files.len(), 2);
    }
}
