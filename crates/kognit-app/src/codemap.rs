//! A map of the project's code: what is defined where, and who uses it.
//!
//! Made the simple way, with no compiler (Brad's idea, from a tool he once
//! wrote the same way): find every definition by how its line starts (the
//! Outline's scanner, `outline.rs`), then count where each defined name
//! appears in the other code. That answers "who uses this?", "what does
//! this file lean on?" and "what is never mentioned?" in one step, for
//! every language the Outline knows.
//!
//! It matches **names**, not meanings, and its answers say so:
//!
//! - Two definitions with one name (`new`, `update`) cannot be told apart;
//!   they are reported together.
//! - "Possibly unused" means the name appears nowhere else in the files
//!   read. Code reached some other way is left out of that list where the
//!   way is known (tests, trait methods, an engine's callbacks, `main`),
//!   and the list is a set of suspects either way, never a verdict. For
//!   Rust the compiler's own dead-code warnings are exact; this is not.
//!
//! The map is built from the files on disk each time it is asked for,
//! which takes milliseconds for a project of ordinary size and means it
//! is never stale.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::workspace::{display_rel, walk_files};

/// Files larger than this are not read (generated code, data). Generous:
/// a hand-written source file of 40,000 lines is a megabyte and a half,
/// and leaving one out makes everything it uses look unused.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// No more than this much text is read in all.
const MAX_TOTAL_BYTES: u64 = 40 * 1024 * 1024;

/// Files that are not code but name code: a Godot scene connects a signal
/// to a function by its name, a web page calls a script's function. They
/// are read for mentions only.
const MENTION_ONLY: [&str; 15] = [
    "tscn", "tres", "godot", "html", "htm", "xaml", "cshtml", "razor", "vbhtml", "aspx", "jsp",
    "erb", "vue", "svelte",
    // Android's manifest and layouts name classes and click handlers.
    "xml",
];

/// Annotations, attributes and decorators that say something about the
/// code itself and do not mean a framework calls it. Code under any other
/// one is taken to be reached by whatever reads the annotation (a test
/// runner, a web framework, a base class) and is not called unused.
const PLAIN_ANNOTATIONS: &[&str] = &[
    "Composable",
    "JvmStatic",
    "JvmOverloads",
    "JvmName",
    "JvmField",
    "Suppress",
    "SuppressWarnings",
    "SuppressLint",
    "Deprecated",
    "Obsolete",
    "Throws",
    "Nullable",
    "NonNull",
    "NotNull",
    "OptIn",
    "RequiresApi",
    "TargetApi",
    "VisibleForTesting",
    "Synchronized",
    "SafeVarargs",
    "FunctionalInterface",
    "MethodImpl",
    "DebuggerStepThrough",
    "Serializable",
    "staticmethod",
    "classmethod",
    "property",
    "abstractmethod",
    "cache",
    "lru_cache",
    "wraps",
    "dataclass",
    "discardableResult",
    "inlinable",
    "MainActor",
];

/// Whether `line` starts with an annotation (`@Name`, `[Name(…)]`) that
/// means something may call the code under it: any but the plain ones.
fn calls_by_annotation(line: &str) -> bool {
    let line = line.trim_start();
    let Some(rest) = line.strip_prefix('@').or_else(|| line.strip_prefix('[')) else {
        return false;
    };
    // The annotation's name: up to `(`, `]`, a space; its last part
    // (`functools.wraps` is `wraps`).
    let name = rest
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .next()
        .unwrap_or("");
    let name = name.rsplit('.').next().unwrap_or(name);
    !name.is_empty() && !PLAIN_ANNOTATIONS.contains(&name)
}

/// One definition: a function, a type, a class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Def {
    /// Index into `CodeMap::files`.
    pub file: usize,
    /// 1-based line.
    pub line: usize,
    /// How far in it is nested (the Outline's depth), which says where
    /// its body ends: at the next definition no deeper than it.
    depth: usize,
    /// `fn`, `struct`, `class`, `func`... as written.
    pub keyword: String,
    pub name: String,
    /// Why it is left out of the "possibly unused" list, when it is:
    /// something other than a mention of its name reaches it.
    pub reached_by: Option<&'static str>,
    /// The names of the type or class a method belongs to: `Tree` for a
    /// function inside `impl Tree`; for a GDScript function, its script's
    /// `class_name` and file name (`Vault`, `vault`), since a script is a
    /// class. Its uses are only looked for in files that say one of
    /// them: `.size()` in a file that never mentions the vault is some
    /// other thing's. Empty for what stands alone.
    pub owners: Vec<String>,
    /// How a use of it is written: see [`Form`].
    form: Form,
}

impl Def {
    /// A function (its uses are calls) rather than a type, a module or a
    /// signal.
    fn is_function(&self) -> bool {
        matches!(self.form, Form::PlainCall | Form::AnyCall)
    }
}

/// How a use of a definition looks in the text. Telling these apart is
/// what keeps a project's own `push` from being credited with every
/// `list.push(x)` of the standard library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// A function that stands alone: `name(…)` or `module::name(…)`, but
    /// not `value.name(…)`, which is a method of something else.
    PlainCall,
    /// A method, or a GDScript function (a script is a class, so its
    /// functions are called both ways): any call, `name(…)` or `.name(…)`.
    AnyCall,
    /// A Rust macro: `name!(…)`.
    Macro,
    /// A module: `name::…`.
    Path,
    /// A type, class or signal: the name anywhere.
    Mention,
}

/// What comes after a word in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Follow {
    /// `(`, or `::<` (a call with its types written out).
    Call,
    /// `!`, as in `name!(…)`.
    Macro,
    /// `::`.
    Path,
    Other,
}

impl Form {
    /// Whether a word written this way is a use of this form: `dotted`
    /// says it came straight after a `.`.
    fn matches(self, dotted: bool, follow: Follow) -> bool {
        match self {
            Form::PlainCall => !dotted && follow == Follow::Call,
            Form::AnyCall => follow == Follow::Call,
            Form::Macro => follow == Follow::Macro,
            Form::Path => follow == Follow::Path,
            Form::Mention => true,
        }
    }
}

/// How often a name appears in one file, by how it is written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Count {
    /// Every appearance of the word.
    mentions: u32,
    /// Those not straight after a `.`.
    plain_mentions: u32,
    /// `name(…)` not after a `.`, and after one.
    plain_calls: u32,
    dot_calls: u32,
    /// `name!…` and `name::…`.
    macros: u32,
    paths: u32,
}

impl Count {
    /// The appearances that are uses of a definition of this form.
    fn of(&self, form: Form) -> u32 {
        match form {
            Form::PlainCall => self.plain_calls,
            Form::AnyCall => self.plain_calls + self.dot_calls,
            Form::Macro => self.macros,
            Form::Path => self.paths,
            Form::Mention => self.mentions,
        }
    }
}

/// One file that was read.
struct FileEntry {
    /// Its path inside the project, with `/` between the parts.
    rel: String,
    text: String,
    /// The marker that starts a comment in it, if it is code.
    comment: Option<&'static str>,
    /// Appearances of each *defined* name in this file (comments left out).
    words: HashMap<String, Count>,
}

/// The whole map.
pub struct CodeMap {
    files: Vec<FileEntry>,
    pub defs: Vec<Def>,
    /// Definitions by name: indexes into `defs`.
    by_name: BTreeMap<String, Vec<usize>>,
    /// Files left out for their size, or because the limit was reached:
    /// what they use is not seen, which every answer has to say.
    skipped: Vec<String>,
}

impl CodeMap {
    /// Read the project's files and build the map.
    pub fn build(root: &Path) -> CodeMap {
        let mut files = Vec::new();
        let mut skipped = Vec::new();
        let mut total = 0u64;
        for path in project_files(root) {
            let comment = crate::outline::code_comment(Some(&path));
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if comment.is_none() && !MENTION_ONLY.contains(&ext.as_str()) {
                continue;
            }
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if size > MAX_FILE_BYTES || total + size > MAX_TOTAL_BYTES {
                skipped.push(display_rel(root, &path));
                continue;
            }
            // Not text (or unreadable): not code Kognit can map.
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if is_minified(&display_rel(root, &path), &text) {
                continue; // a squeezed library: not the project's code
            }
            total += size;
            files.push(FileEntry {
                rel: display_rel(root, &path),
                text,
                comment,
                words: HashMap::new(),
            });
        }
        Self::from_files(files, skipped)
    }

    /// The map of a set of `(path, text)` files (what `build` reads from
    /// disk; tests hand them in directly).
    #[cfg(test)]
    pub fn of(sources: &[(&str, &str)]) -> CodeMap {
        let files = sources
            .iter()
            .map(|(rel, text)| FileEntry {
                rel: (*rel).to_owned(),
                text: (*text).to_owned(),
                comment: crate::outline::code_comment(Some(Path::new(rel))),
                words: HashMap::new(),
            })
            .collect();
        Self::from_files(files, Vec::new())
    }

    fn from_files(mut files: Vec<FileEntry>, skipped: Vec<String>) -> CodeMap {
        // 1. Every definition, from the Outline's scanner.
        let mut defs = Vec::new();
        for (index, file) in files.iter().enumerate() {
            if file.comment.is_some() {
                definitions(index, file, &mut defs);
            }
        }
        let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, def) in defs.iter().enumerate() {
            by_name.entry(def.name.clone()).or_default().push(i);
        }
        // 2. Where each defined name appears. Only defined names (and the
        //    names of the types that own methods) are counted, so the
        //    tables stay small.
        let names: HashSet<&str> = by_name
            .keys()
            .map(String::as_str)
            .chain(
                defs.iter()
                    .flat_map(|d| d.owners.iter().map(String::as_str)),
            )
            .collect();
        for file in &mut files {
            file.words = count_words(&file.text, file.comment, &names);
        }
        CodeMap {
            files,
            defs,
            by_name,
            skipped,
        }
    }

    /// How often `def` is used in file `file`: appearances of its name
    /// written the way a use of it is (see [`Form`]), not counting the
    /// definitions of that name in the file themselves.
    fn uses_in(&self, def: &Def, file: usize) -> u32 {
        let words = &self.files[file].words;
        // A method is only looked for where its type is named.
        if !def.owners.is_empty()
            && file != def.file
            && !def.owners.iter().any(|o| words.contains_key(o))
        {
            return 0;
        }
        let seen = words.get(&def.name).map_or(0, |c| c.of(def.form));
        // A definition line reads like a use of its own name (`fn load(`
        // looks like a call): take those back off.
        let own = self.by_name[&def.name]
            .iter()
            .map(|&d| &self.defs[d])
            .filter(|d| d.file == file && def.form.matches(false, d.definition_follow()))
            .count() as u32;
        seen.saturating_sub(own)
    }

    /// Whether the name appears anywhere beyond its own definitions. A
    /// function passed by name (not called) counts, so the "possibly
    /// unused" list errs on the side of leaving things out. For a
    /// function that stands alone, an appearance after a `.` does not
    /// count: `list.push(x)` says nothing about the project's own `push`.
    fn mentioned_at_all(&self, def: &Def) -> bool {
        let defined = self.by_name[&def.name].len() as u32;
        let seen: u32 = self
            .files
            .iter()
            .filter_map(|f| f.words.get(&def.name))
            .map(|c| match def.form {
                Form::PlainCall => c.plain_mentions,
                _ => c.mentions,
            })
            .sum();
        seen > defined
    }

    /// The definitions nothing else mentions and nothing else is known to
    /// reach, in file and line order.
    pub fn possibly_unused(&self) -> Vec<&Def> {
        self.defs
            .iter()
            .filter(|d| d.reached_by.is_none() && !self.mentioned_at_all(d))
            // A class written in several parts (`Partial Class`), one of
            // them generated or otherwise reached, is one class.
            .filter(|d| {
                d.form != Form::Mention
                    || !self.by_name[&d.name]
                        .iter()
                        .any(|&other| self.defs[other].reached_by.is_some())
            })
            .collect()
    }

    /// A warning for the answers when files were left out: what those
    /// files use was not counted. Empty when everything was read.
    fn skipped_note(&self) -> String {
        if self.skipped.is_empty() {
            return String::new();
        }
        let names: Vec<&str> = self.skipped.iter().take(6).map(String::as_str).collect();
        let more = match self.skipped.len().saturating_sub(names.len()) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        format!(
            "Not read (too large): {}{more}. Uses inside them are not counted, so \
             something used only there looks unused.\n",
            names.join(", ")
        )
    }

    /// The overview: how much was read, the most used names, how many
    /// suspects.
    pub fn summary(&self) -> String {
        let code_files = self.files.iter().filter(|f| f.comment.is_some()).count();
        let mut out = format!(
            "Code map: {} definitions in {code_files} code files",
            self.defs.len()
        );
        out.push_str(".\n");
        out.push_str(&self.skipped_note());
        // Names with one definition only: the others cannot be ranked.
        let mut used: Vec<(u32, &Def)> = self
            .by_name
            .values()
            .filter(|ids| ids.len() == 1)
            .map(|ids| &self.defs[ids[0]])
            .map(|d| ((0..self.files.len()).map(|f| self.uses_in(d, f)).sum(), d))
            .filter(|(uses, _)| *uses > 0)
            .collect();
        used.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
        if !used.is_empty() {
            out.push_str("\nMost used:\n");
            for (uses, d) in used.iter().take(15) {
                out.push_str(&format!(
                    "- {} {} ({}:{}): {}\n",
                    d.keyword,
                    d.name,
                    self.files[d.file].rel,
                    d.line,
                    plural(*uses, "use")
                ));
            }
        }
        out.push_str(&format!(
            "\nPossibly unused: {} (ask with unused: true).\n\
             Ask with name: \"<a function or type>\" for its users, or file: \"<path>\" \
             for what a file defines and leans on.\n{CAVEAT}",
            self.possibly_unused().len()
        ));
        out
    }

    /// Everything about one name: where it is defined, who uses it (by
    /// file and by the function the use is in) and, for a function, what
    /// it calls in turn. `Tree::new` or `Tree.new` asks for the `new`
    /// that belongs to `Tree` only.
    pub fn about_name(&self, asked: &str) -> String {
        let asked = asked.trim();
        let (owner, name) = match asked.rsplit_once("::").or_else(|| asked.rsplit_once('.')) {
            Some((owner, name)) if !owner.is_empty() && !name.is_empty() => {
                // `a::b::Tree::new`: the owner is the last part, `Tree`.
                (Some(owner.rsplit(['.', ':']).next().unwrap_or(owner)), name)
            }
            _ => (None, asked),
        };
        let Some(all) = self.by_name.get(name) else {
            // Not a definition Kognit found: near misses help a typo.
            let near: Vec<&str> = self
                .by_name
                .keys()
                .filter(|k| k.to_lowercase().contains(&name.to_lowercase()))
                .take(12)
                .map(String::as_str)
                .collect();
            return if near.is_empty() {
                format!("No definition named `{name}` was found in the project's code.")
            } else {
                format!(
                    "No definition named `{name}`. Names containing it: {}.",
                    near.join(", ")
                )
            };
        };
        let ids: Vec<usize> = match owner {
            Some(owner) => all
                .iter()
                .copied()
                .filter(|&d| self.defs[d].owners.iter().any(|o| o == owner))
                .collect(),
            None => all.clone(),
        };
        if ids.is_empty() {
            // The owners there are, to ask again with.
            let mut owners: Vec<&str> = all
                .iter()
                .flat_map(|&d| self.defs[d].owners.first())
                .map(String::as_str)
                .collect();
            owners.sort();
            owners.dedup();
            return format!(
                "No `{name}` belongs to `{}`. `{name}` is defined {}, belonging to: {}.",
                owner.unwrap_or_default(),
                plural(all.len() as u32, "time"),
                if owners.is_empty() {
                    "nothing (it stands alone)".to_owned()
                } else {
                    owners.join(", ")
                }
            );
        }
        let mut out = String::new();
        for &id in &ids {
            let d = &self.defs[id];
            let of = match d.owners.first() {
                Some(owner) => format!(" (of {owner})"),
                None => String::new(),
            };
            out.push_str(&format!(
                "{} {}{of} is defined at {}:{}",
                d.keyword, d.name, self.files[d.file].rel, d.line
            ));
            if let Some(why) = d.reached_by {
                out.push_str(&format!(" ({why})"));
            }
            out.push('\n');
        }
        if ids.len() > 1 {
            out.push_str(&format!(
                "{} definitions share this name: the uses below are of any of them. \
                 Ask for `Owner::{name}` to look at one.\n",
                ids.len()
            ));
        }
        let first = &self.defs[ids[0]];
        let mut total = 0;
        let mut rows = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            // When several definitions share the name, a use in this file
            // may be of any of them: take the one that sees the most
            // here (each looks only where its own type is named).
            let Some((uses, best)) = ids
                .iter()
                .map(|&d| (self.uses_in(&self.defs[d], f), &self.defs[d]))
                .max_by_key(|(uses, _)| *uses)
                .filter(|(uses, _)| *uses > 0)
            else {
                continue;
            };
            total += uses;
            // The lines, grouped by the function each is in, so the agent
            // sees who calls it and can open the right place at once.
            let lines = lines_with(&file.text, file.comment, name, best.form)
                .into_iter()
                // The definition's own line is not a use.
                .filter(|l| {
                    !ids.iter()
                        .any(|&d| self.defs[d].file == f && self.defs[d].line == *l)
                });
            let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
            for line in lines.take(MAX_LINES_SHOWN) {
                let inside = self.function_at(f, line).map_or("at the top", |d| &d.name);
                match groups.last_mut() {
                    Some((last, list)) if *last == inside => list.push(line),
                    _ => groups.push((inside, vec![line])),
                }
            }
            let places: Vec<String> = groups
                .iter()
                .map(|(inside, list)| {
                    let list: Vec<String> = list.iter().map(|l| l.to_string()).collect();
                    let list = list.join(", ");
                    if *inside == "at the top" {
                        format!("at the top: {list}")
                    } else {
                        format!("in {inside}: {list}")
                    }
                })
                .collect();
            rows.push((
                uses,
                format!("- {}: {uses} ({})\n", file.rel, places.join("; ")),
            ));
        }
        if rows.is_empty() {
            let kind = if first.is_function() {
                "called"
            } else {
                "used"
            };
            out.push_str(&format!("Not {kind} anywhere in the files read."));
            if self.mentioned_at_all(first) {
                out.push_str(
                    " Its name does appear without a call (passed as a value, or in text).",
                );
            }
            out.push('\n');
        } else {
            rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            let word = if first.is_function() { "call" } else { "use" };
            out.push_str(&format!(
                "{} in {}:\n",
                plural(total, word),
                plural(rows.len() as u32, "file")
            ));
            for (_, row) in rows.iter().take(40) {
                out.push_str(row);
            }
            if rows.len() > 40 {
                out.push_str(&format!("(and {} more files)\n", rows.len() - 40));
            }
        }
        // The other direction, for one function: what it calls.
        if let [only] = ids[..] {
            let def = &self.defs[only];
            if def.is_function() {
                out.push_str(&self.calls_of(def));
            }
        }
        out.push_str(CAVEAT);
        out
    }

    /// The function a line of a file is in: the last function defined at
    /// or above it. (A line after a function's end, at the top level, is
    /// credited to that function: the scanner sees starts, not ends.)
    fn function_at(&self, file: usize, line: usize) -> Option<&Def> {
        // `rev` then `find`: the last one that fits, without walking the
        // whole list twice.
        self.defs
            .iter()
            .rev()
            .find(|d| d.file == file && d.is_function() && d.line <= line)
    }

    /// What `def`, a function, calls: the project's own functions and
    /// macros named in its body, which runs from its line to the next
    /// definition that is no deeper.
    fn calls_of(&self, def: &Def) -> String {
        let file = &self.files[def.file];
        let end = self
            .defs
            .iter()
            .filter(|d| d.file == def.file && d.line > def.line && d.depth <= def.depth)
            .map(|d| d.line)
            .min();
        let body: Vec<&str> = file
            .text
            .lines()
            .skip(def.line - 1)
            .take(end.map_or(usize::MAX, |e| e - def.line))
            .collect();
        let mut called: BTreeMap<&str, u32> = BTreeMap::new();
        each_word(
            &body.join("\n"),
            file.comment,
            |word, _line, dotted, follow| {
                // Its own name is its definition (on the first line), or
                // far more often another type's method of the same name
                // (`self.items.len()` inside `len`) than a call of itself.
                if word == def.name {
                    return;
                }
                let Some((name, ids)) = self.by_name.get_key_value(word) else {
                    return;
                };
                // A call of one of the project's functions, written the way
                // that function is called, where its type (if any) is known.
                let is_call = ids.iter().map(|&d| &self.defs[d]).any(|d| {
                    matches!(d.form, Form::PlainCall | Form::AnyCall | Form::Macro)
                        && d.form.matches(dotted, follow)
                        && (d.owners.is_empty()
                            || d.file == def.file
                            || d.owners.iter().any(|o| file.words.contains_key(o)))
                });
                if is_call {
                    *called.entry(name.as_str()).or_default() += 1;
                }
            },
        );
        if called.is_empty() {
            return "It calls none of the project's own functions.\n".to_owned();
        }
        let mut rows: Vec<(u32, &str)> = called.into_iter().map(|(n, c)| (c, n)).collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        let mut out = format!(
            "It calls {} of the project's own:\n",
            plural(rows.len() as u32, "function")
        );
        const MAX: usize = 30;
        for (count, name) in rows.iter().take(MAX) {
            let ids = &self.by_name[*name];
            let place = match ids[..] {
                [one] => {
                    let d = &self.defs[one];
                    format!("{}:{}", self.files[d.file].rel, d.line)
                }
                _ => format!("one of {} definitions", ids.len()),
            };
            out.push_str(&format!("- {name} ({place}): {count}\n"));
        }
        if rows.len() > MAX {
            out.push_str(&format!("(and {} more)\n", rows.len() - MAX));
        }
        out
    }

    /// One file: what it defines (and how used each is), which files it
    /// leans on, and which lean on it.
    pub fn about_file(&self, rel: &str) -> String {
        let wanted = rel.trim().trim_start_matches("./");
        let Some(index) = self.files.iter().position(|f| f.rel == wanted) else {
            return format!(
                "`{wanted}` is not among the files read (code, or a scene or page that \
                 names code). Give the path from the project folder."
            );
        };
        let mut out = format!("{}\n", self.files[index].rel);
        let mine: Vec<&Def> = self.defs.iter().filter(|d| d.file == index).collect();
        if mine.is_empty() {
            out.push_str("\nDefines nothing Kognit recognises.\n");
        } else {
            out.push_str(&format!("\nDefines {}:\n", mine.len()));
            for d in &mine {
                let uses: u32 = (0..self.files.len()).map(|f| self.uses_in(d, f)).sum();
                let mut note = plural(uses, "use");
                // A count that may belong to another definition of the
                // same name has to say so.
                let sharing = self.by_name[&d.name].len() - 1;
                if sharing > 0 {
                    note.push_str(&format!(
                        " of this name, shared with {}",
                        plural(sharing as u32, "other definition")
                    ));
                }
                if let Some(why) = d.reached_by {
                    note.push_str(&format!(", {why}"));
                }
                out.push_str(&format!(
                    "- line {}: {} {} ({note})\n",
                    d.line, d.keyword, d.name
                ));
            }
        }
        // Names with a single definition tie two files together; a name
        // defined in several places cannot say which file is meant.
        let mut leans_on: BTreeMap<usize, u32> = BTreeMap::new();
        let mut used_by: BTreeMap<usize, u32> = BTreeMap::new();
        for ids in self.by_name.values().filter(|ids| ids.len() == 1) {
            let d = &self.defs[ids[0]];
            // A module's name ties a file to wherever `mod x;` is written
            // (usually `main.rs`), not to the module's own file; that tie
            // shows through the things the module defines instead.
            if d.form == Form::Path {
                continue;
            }
            if d.file == index {
                for f in (0..self.files.len()).filter(|&f| f != index) {
                    let uses = self.uses_in(d, f);
                    if uses > 0 {
                        *used_by.entry(f).or_default() += uses;
                    }
                }
            } else {
                let uses = self.uses_in(d, index);
                if uses > 0 {
                    *leans_on.entry(d.file).or_default() += uses;
                }
            }
        }
        for (title, edges) in [("Uses code from", leans_on), ("Used by", used_by)] {
            if edges.is_empty() {
                out.push_str(&format!("\n{title}: no other file.\n"));
                continue;
            }
            let mut edges: Vec<(u32, &str)> = edges
                .into_iter()
                .map(|(f, n)| (n, self.files[f].rel.as_str()))
                .collect();
            edges.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
            out.push_str(&format!(
                "\n{title} {}:\n",
                plural(edges.len() as u32, "file")
            ));
            const MAX: usize = 30;
            for (n, rel) in edges.iter().take(MAX) {
                out.push_str(&format!("- {rel}: {}\n", plural(*n, "use")));
            }
            if edges.len() > MAX {
                out.push_str(&format!("(and {} more)\n", edges.len() - MAX));
            }
        }
        out.push_str(CAVEAT);
        out
    }

    /// The suspects: definitions nothing mentions, by file. `under` keeps
    /// only files whose path starts with it.
    pub fn unused_report(&self, under: Option<&str>) -> String {
        let under = under.map(|u| u.trim().trim_start_matches("./"));
        let all = self.possibly_unused();
        let shown: Vec<&&Def> = all
            .iter()
            .filter(|d| under.is_none_or(|u| self.files[d.file].rel.starts_with(u)))
            .collect();
        if shown.is_empty() {
            return format!(
                "Nothing looks unused: every definition's name appears somewhere else.\n{CAVEAT}"
            );
        }
        const MAX: usize = 150;
        let mut out = format!(
            "Possibly unused: {} definitions whose name appears nowhere else.\n{}",
            shown.len(),
            self.skipped_note()
        );
        let mut file = usize::MAX;
        for d in shown.iter().take(MAX) {
            if d.file != file {
                file = d.file;
                out.push_str(&format!("\n{}\n", self.files[file].rel));
            }
            out.push_str(&format!("- line {}: {} {}\n", d.line, d.keyword, d.name));
        }
        if shown.len() > MAX {
            out.push_str(&format!(
                "\n(and {} more: narrow it with `under`)\n",
                shown.len() - MAX
            ));
        }
        out.push_str(
            "\nThese are suspects, not proof: check each before removing it. Code can be \
             reached without its name appearing (through a trait or interface, by a \
             framework, from another project that uses this one as a library, by a name \
             built at run time). Left out already: tests, trait methods and overrides, \
             constructors, `main`, modules, generated code (a form designer's files), event \
             handlers with a `Handles` clause, code under an annotation a framework reads, \
             and names an engine calls (GDScript's `_ready`, Python's `__init__`).\n",
        );
        out.push_str(CAVEAT);
        out
    }
}

/// How many line numbers a file's row lists at most.
const MAX_LINES_SHOWN: usize = 12;

/// "1 use", "3 uses": a count with its word, plural when it should be.
fn plural(n: u32, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// What every answer ends with, so it is never mistaken for a compiler's.
const CAVEAT: &str = "(Found by matching names in the text, with no compiler: two things \
with one name are counted together, and a use is only seen where the name is written.)";

/// The definitions in one file, from the Outline's rows.
fn definitions(index: usize, file: &FileEntry, defs: &mut Vec<Def>) {
    let path = Path::new(&file.rel);
    let lines: Vec<&str> = file.text.lines().collect();
    let is_gdscript = file.rel.ends_with(".gd");
    let is_go = file.rel.ends_with(".go");
    let generated = is_generated(&file.rel);
    // JavaScript and TypeScript.
    let is_script = ["js", "mjs", "cjs", "ts", "tsx", "jsx"]
        .iter()
        .any(|ext| file.rel.ends_with(&format!(".{ext}")));
    // The types and classes the row being read is nested in, outermost
    // first: (depth, name, whether it is `impl Trait for Type`). A row
    // belongs to the last one that is shallower than it.
    let mut nest: Vec<(usize, String, bool)> = Vec::new();
    let items = crate::outline::outline(Some(path), &file.text);
    // A GDScript file is a class: its functions are that class's methods.
    // Other files know it by its `class_name`, or by its file name (in a
    // `preload` path, or as the variable holding one: `vault.size()`).
    let script_names: Vec<String> = if is_gdscript {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let class_name = items
            .iter()
            .find_map(|i| i.label.strip_prefix("class_name "))
            .map(str::to_owned);
        let mut names = vec![pascal_case(&stem), stem];
        names.extend(class_name);
        names.retain(|n| !n.is_empty());
        names.dedup();
        names
    } else {
        Vec::new()
    };
    for item in items {
        // "fn load", "struct Tree", "func (t *T) Walk", and "stop()" or
        // "Total()": a function listed by its shape, with no keyword.
        let (keyword, rest) = item
            .label
            .split_once(' ')
            .unwrap_or(("function", &item.label));
        // Leave the types this row is not inside of.
        nest.retain(|(depth, _, _)| *depth < item.depth);
        if keyword == "impl" {
            if let Some(name) = impl_type(rest) {
                nest.push((item.depth, name, rest.contains(" for ")));
            }
            continue;
        }
        // The name is the last word, without the `()` a function listed by
        // shape carries. `Type.name`, `module::name` and Go's receiver
        // `(t *Tree) Walk` say whose it is.
        let last = rest
            .rsplit(' ')
            .next()
            .unwrap_or(rest)
            .trim_end_matches("()");
        let (qualifier, name) = match last.rsplit_once(['.', ':']) {
            Some((q, n)) => (Some(q.trim_end_matches(':')), n),
            None => (None, last),
        };
        if name.is_empty() {
            continue;
        }
        let receiver = rest
            .strip_prefix('(')
            .and_then(|r| r.split_once(')'))
            .and_then(|(inside, _)| inside.split_whitespace().last())
            .map(|t| t.trim_start_matches('*'));
        let written_owner = qualifier
            .or(receiver)
            .and_then(|q| q.rsplit(['.', ':']).next())
            .filter(|q| !q.is_empty());
        // `window.load = …` and `exports.load = …` make a function every
        // file can reach, as `load(…)` or `window.load(…)`: it belongs to
        // no type, but is called both ways.
        let on_global = written_owner.is_some_and(|o| GLOBAL_OBJECTS.contains(&o));
        let written_owner = written_owner.filter(|_| !on_global);
        let source = lines.get(item.line - 1).copied().unwrap_or("");
        // What stands on the lines just above: attributes (`#[test]`,
        // `[Fact]`), annotations (`@Override`), decorators (`@app.route`).
        let above: Vec<&str> = (1..=3)
            .filter_map(|back| item.line.checked_sub(1 + back))
            .filter_map(|l| lines.get(l))
            .map(|l| l.trim_start())
            .take_while(|l| l.starts_with(['#', '@', '[']) || l.starts_with("///"))
            .collect();
        // `#[cfg(test)]` is not a test itself: it is code only tests use.
        let for_tests_only = above.iter().any(|l| l.starts_with("#[cfg(test"));
        let is_test = above
            .iter()
            // The attribute itself, up to its `]`: not a comment after it.
            .map(|l| l.split(']').next().unwrap_or(l))
            .any(|l| l.starts_with("#[") && l.contains("test") && !l.starts_with("#[cfg("))
            || name.starts_with("test_")
            || (is_go && name.starts_with("Test"));
        // An annotation above, or in front on the same line: a framework
        // or a base class finds this by it. (Rust's `#[…]` attributes are
        // not that, tests aside.)
        let annotated = above.iter().any(|l| calls_by_annotation(l)) || calls_by_annotation(source);
        let in_trait_impl = nest.last().is_some_and(|(_, _, of_trait)| *of_trait);
        let owner = nest.last().map(|(_, name, _)| name.clone());
        let reached_by = if generated {
            // A form designer's or a resource tool's output: its own
            // callers are written by the same tool, or by the compiler.
            Some("generated code")
        } else if matches!(keyword, "mod" | "namespace") {
            Some("a module")
        } else if is_test {
            Some("a test, run by the test runner")
        } else if for_tests_only {
            Some("built only for tests")
        } else if in_trait_impl {
            Some("a trait method, called through the trait")
        } else if matches!(name, "main" | "Main") || (is_go && name == "init") {
            Some("the program's entry point")
        } else if is_gdscript && name.starts_with('_') {
            Some("called by the engine")
        } else if name.starts_with("__") && name.ends_with("__") {
            Some("a special method, called by the language")
        } else if matches!(name, "New" | "constructor" | "initialize")
            || owner.as_deref() == Some(name)
        {
            Some("a constructor, called by making one")
        } else if annotated {
            Some("annotated: a framework or a base class may call it")
        } else if has_word(source, "override") || has_word(source, "Overrides") {
            Some("overrides a base method, called through the base")
        } else if has_word(source, "Handles") {
            Some("an event handler")
        } else if is_script
            && qualifier.is_some()
            && name
                .strip_prefix("on")
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_lowercase()))
        {
            // `reader.onload = () => {…}`, `request.onsuccess = …`.
            Some("an event handler, called by the browser")
        } else if is_go && name.starts_with(|c: char| c.is_uppercase()) {
            Some("exported from its package")
        } else {
            None
        };
        let is_function = matches!(
            keyword,
            "fn" | "def" | "func" | "function" | "fun" | "Sub" | "Function"
        );
        // Whose method it is: the type it is nested in, else the one its
        // own name is written with; a GDScript file's functions belong to
        // the script.
        let mut owners = match (&owner, written_owner) {
            (Some(owner), _) => vec![owner.clone()],
            (None, Some(written)) => vec![written.to_owned()],
            _ if is_gdscript && is_function => script_names.clone(),
            _ => Vec::new(),
        };
        // A `CombatSystem` is usually held in a variable called
        // `combatSystem`: a file that says either may be using its methods.
        if let [only] = &owners[..] {
            let mut chars = only.chars();
            if let Some(first) = chars.next().filter(|c| c.is_uppercase()) {
                let lower: String = first.to_lowercase().chain(chars).collect();
                owners.push(lower);
            }
        }
        // In JavaScript a function inside something (a class, or an object
        // written out as `{ load() {…} }`) is reached through that thing,
        // `api.load()`, whether or not the thing has a name to go by.
        let script_member = is_script && item.depth > 0;
        let form = match keyword {
            "macro_rules!" => Form::Macro,
            "mod" => Form::Path,
            // A method (or a GDScript function: a script is a class) is
            // called both ways, `name(…)` and `value.name(…)`.
            _ if is_function && (!owners.is_empty() || on_global || script_member) => Form::AnyCall,
            _ if is_function => Form::PlainCall,
            _ => Form::Mention,
        };
        defs.push(Def {
            file: index,
            line: item.line,
            depth: item.depth,
            keyword: keyword.to_owned(),
            name: name.to_owned(),
            reached_by,
            owners,
            form,
        });
        // A type or class opens a body of its own methods.
        if matches!(
            keyword,
            "class"
                | "struct"
                | "trait"
                | "interface"
                | "record"
                | "object"
                | "protocol"
                | "extension"
                | "module"
                | "Class"
                | "Module"
                | "Structure"
                | "Interface"
        ) {
            nest.push((item.depth, name.to_owned(), false));
        }
    }
}

/// The objects a JavaScript function is hung on to make it global.
const GLOBAL_OBJECTS: &[&str] = &[
    "window",
    "globalThis",
    "self",
    "global",
    "exports",
    "module",
];

/// Whether a file is minified: a library squeezed onto a few very long
/// lines, with one-letter names. It is someone else's code, and its
/// `function w` would otherwise top every list.
fn is_minified(rel: &str, text: &str) -> bool {
    rel.contains(".min.") || text.lines().take(50).any(|line| line.len() > 5000)
}

/// Whether a file is written by a tool, not by hand: a form designer's
/// half of a form (`Form1.Designer.vb`), generated resources and
/// settings (Visual Basic's `My Project/`), `*.g.cs`, `*.generated.*`.
fn is_generated(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.contains(".designer.")
        || lower.contains(".generated.")
        || lower.contains(".g.")
        || lower.starts_with("my project/")
        || lower.contains("/my project/")
}

/// Whether `word` stands in `line` as a word of its own.
fn has_word(line: &str, word: &str) -> bool {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == word)
}

impl Def {
    /// What follows the name on its own definition line, for telling that
    /// line from a use: `fn load(` reads like a call; `struct Tree {`,
    /// `mod x;` and `macro_rules! m {` like a plain mention.
    fn definition_follow(&self) -> Follow {
        if self.is_function() {
            Follow::Call
        } else {
            Follow::Other
        }
    }
}

/// `dungeon_map` as `DungeonMap`: how a script's file name is usually
/// written as a class or autoload name.
fn pascal_case(snake: &str) -> String {
    snake
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            // The first letter in upper case, the rest as they are.
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect()
}

/// The project's files: those git tracks or would track, so that what
/// `.gitignore` leaves out (build output, vendored code, scratch copies)
/// is not counted as the project's code. Outside a repository, or
/// without git, every file under the folder but the usual noise.
fn project_files(root: &Path) -> Vec<std::path::PathBuf> {
    let listed = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        // Tracked files and untracked ones that are not ignored; `-z`
        // ends each name with a NUL, so odd names come through whole.
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .output();
    match listed {
        Ok(out) if out.status.success() && !out.stdout.is_empty() => out
            .stdout
            .split(|&b| b == 0)
            .filter(|name| !name.is_empty())
            .map(|name| root.join(String::from_utf8_lossy(name).as_ref()))
            // A file deleted but not yet committed is still listed.
            .filter(|path| path.is_file())
            .collect(),
        _ => walk_files(root),
    }
}

/// The type an `impl` block is for, from its header: `Tree` for
/// `<T: Debug> Tree<T>` and for `fmt::Display for Tree`.
fn impl_type(header: &str) -> Option<String> {
    // The type is what follows ` for `, if a trait is being implemented.
    let mut rest = header.rsplit(" for ").next()?.trim();
    // Skip the `impl`'s own type parameters, `<T: Bound<U>>`.
    if rest.starts_with('<') {
        let mut depth = 0;
        let end = rest.char_indices().find_map(|(i, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i)
        })?;
        rest = rest[end + 1..].trim_start();
    }
    // The path up to its own parameters, then its last part.
    let path = rest
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .next()?;
    let name = path.rsplit("::").next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// `line` without its comment, if `marker` starts one. `//` after a `:`
/// is left alone (an address, `https://…`).
fn without_comment<'a>(line: &'a str, marker: Option<&str>) -> &'a str {
    let Some(marker) = marker else {
        return line;
    };
    let mut from = 0;
    while let Some(found) = line[from..].find(marker) {
        let at = from + found;
        let before = line[..at].chars().next_back();
        let real = match marker {
            "//" => before != Some(':'),
            // Lua's `--`.
            "--" => true,
            // `#`, and Visual Basic's `'`: only at the start of the line
            // or after a space (not `"#fff"`, `$#`, or `it's` in a string),
            // and not Rust's `#[attribute]`.
            _ => before.is_none_or(char::is_whitespace) && !line[at..].starts_with("#["),
        };
        if real {
            return &line[..at];
        }
        from = at + marker.len();
    }
    line
}

/// Go through the words of `text` (runs of letters, digits and `_`),
/// outside comments, calling `seen(word, line, dotted, follow)` for each:
/// whether it came straight after a `.`, and what comes after it.
fn each_word(text: &str, comment: Option<&str>, mut seen: impl FnMut(&str, usize, bool, Follow)) {
    for (index, line) in text.lines().enumerate() {
        let line = without_comment(line, comment);
        let bytes = line.as_bytes();
        // Bytes of a word: ASCII letters, digits and `_`, and any byte of
        // a non-ASCII character (so a word is never cut inside one).
        let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
        let mut i = 0;
        while i < bytes.len() {
            if !is_word(bytes[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < bytes.len() && is_word(bytes[i]) {
                i += 1;
            }
            let dotted = start > 0 && bytes[start - 1] == b'.';
            // What follows the word, spaces skipped.
            let rest = line[i..].trim_start();
            let follow = if rest.starts_with('(') || rest.starts_with("::<") {
                Follow::Call
            } else if rest.starts_with("::") {
                Follow::Path
            } else if rest.starts_with('!') && !rest.starts_with("!=") {
                Follow::Macro
            } else {
                Follow::Other
            };
            seen(&line[start..i], index + 1, dotted, follow);
        }
    }
}

/// How often each of `names` appears in `text`, by how it is written.
fn count_words(text: &str, comment: Option<&str>, names: &HashSet<&str>) -> HashMap<String, Count> {
    let mut counts: HashMap<String, Count> = HashMap::new();
    each_word(text, comment, |word, _, dotted, follow| {
        if !names.contains(word) {
            return;
        }
        let count = counts.entry(word.to_owned()).or_default();
        count.mentions += 1;
        if !dotted {
            count.plain_mentions += 1;
        }
        match (follow, dotted) {
            (Follow::Call, false) => count.plain_calls += 1,
            (Follow::Call, true) => count.dot_calls += 1,
            (Follow::Macro, _) => count.macros += 1,
            (Follow::Path, _) => count.paths += 1,
            (Follow::Other, _) => {}
        }
    });
    counts
}

/// The lines of `text` where `name` is written as a use of `form`, each
/// once.
fn lines_with(text: &str, comment: Option<&str>, name: &str, form: Form) -> Vec<usize> {
    let mut lines = Vec::new();
    each_word(text, comment, |word, line, dotted, follow| {
        if word == name && form.matches(dotted, follow) && lines.last() != Some(&line) {
            lines.push(line);
        }
    });
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: &str = "\
pub struct Tree {
    size: usize,
}

impl Tree {
    pub fn new() -> Self {
        Tree { size: 0 }
    }

    pub fn grow(&mut self) {
        self.size += helper(1);
    }
}

impl std::fmt::Display for Tree {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, \"tree\")
    }
}

fn helper(n: usize) -> usize {
    n
}

fn forgotten() {}

// old_name() was renamed; forgotten() is mentioned only here.

#[cfg(test)]
mod tests {
    #[test]
    fn it_grows() {}
}
";

    const MAIN: &str = "\
mod lib;
use lib::Tree;

fn main() {
    let mut tree = Tree::new();
    tree.grow();
    tree.grow();
    let f = shout; // passed, not called
    println!(\"{tree}\");
}

fn shout() {}
";

    fn map() -> CodeMap {
        CodeMap::of(&[("src/lib.rs", LIB), ("src/main.rs", MAIN)])
    }

    #[test]
    fn definitions_are_found_with_how_they_are_reached() {
        let map = map();
        let found: Vec<(&str, &str, Option<&str>)> = map
            .defs
            .iter()
            .map(|d| (d.keyword.as_str(), d.name.as_str(), d.reached_by))
            .collect();
        assert_eq!(
            found,
            [
                ("struct", "Tree", None),
                ("fn", "new", None),
                ("fn", "grow", None),
                (
                    "fn",
                    "fmt",
                    Some("a trait method, called through the trait")
                ),
                ("fn", "helper", None),
                ("fn", "forgotten", None),
                ("mod", "tests", Some("a module")),
                ("fn", "it_grows", Some("a test, run by the test runner")),
                ("mod", "lib", Some("a module")),
                ("fn", "main", Some("the program's entry point")),
                ("fn", "shout", None),
            ]
        );
    }

    #[test]
    fn a_name_is_reported_with_its_callers_and_their_lines() {
        let map = map();
        let grow = map.about_name("grow");
        assert!(
            grow.contains("fn grow (of Tree) is defined at src/lib.rs:10"),
            "{grow}"
        );
        assert!(grow.contains("2 calls in 1 file:"), "{grow}");
        assert!(grow.contains("- src/main.rs: 2 (in main: 6, 7)"), "{grow}");
        // And the other way: what `grow` calls.
        assert!(
            grow.contains("It calls 1 function of the project's own:\n- helper (src/lib.rs:21): 1"),
            "{grow}"
        );
        assert!(
            map.about_name("helper")
                .contains("It calls none of the project's own"),
            "helper"
        );
        // `Tree::new` picks the `new` that belongs to `Tree`.
        let new = map.about_name("Tree::new");
        assert!(
            new.contains("fn new (of Tree) is defined at src/lib.rs:6"),
            "{new}"
        );
        assert!(new.contains("- src/main.rs: 1 (in main: 5)"), "{new}");
        let wrong = map.about_name("Bush::new");
        assert!(wrong.contains("No `new` belongs to `Bush`"), "{wrong}");
        assert!(wrong.contains("belonging to: Tree"), "{wrong}");
        // A type is counted by mentions, in its own file too (not its
        // definition line).
        let tree = map.about_name("Tree");
        assert!(
            tree.contains("struct Tree is defined at src/lib.rs:1"),
            "{tree}"
        );
        assert!(tree.contains("src/main.rs: 2"), "{tree}");
        assert!(tree.contains("src/lib.rs: 3"), "{tree}");
        // A function only passed by name is not called, but is not lost.
        let shout = map.about_name("shout");
        assert!(shout.contains("Not called anywhere"), "{shout}");
        assert!(shout.contains("appear without a call"), "{shout}");
        // A typo gets the near names.
        let miss = map.about_name("gro");
        assert!(miss.contains("Names containing it: grow"), "{miss}");
        assert!(map.about_name("zzz").contains("No definition named"));
    }

    #[test]
    fn only_what_nothing_mentions_is_a_suspect() {
        let map = map();
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        // `forgotten` is named only in a comment. Not suspects: `shout`
        // (passed by name), `fmt` and the test (reached another way),
        // `helper` (called).
        assert_eq!(suspects, ["forgotten"]);
        let report = map.unused_report(None);
        assert!(
            report.contains("src/lib.rs\n- line 25: fn forgotten"),
            "{report}"
        );
        assert!(report.contains("suspects, not proof"), "{report}");
        assert!(map
            .unused_report(Some("src/main"))
            .contains("Nothing looks unused"));
    }

    #[test]
    fn a_file_shows_what_it_defines_and_which_files_it_is_tied_to() {
        let map = map();
        let main = map.about_file("./src/main.rs");
        assert!(
            main.contains("- line 4: fn main (0 uses, the program's entry point)"),
            "{main}"
        );
        // main.rs uses Tree (twice), grow (twice) and new (once) from
        // lib.rs. `lib` itself is defined here, by `mod lib`.
        assert!(
            main.contains("Uses code from 1 file:\n- src/lib.rs: 5 uses"),
            "{main}"
        );
        assert!(main.contains("Used by: no other file."), "{main}");
        let lib = map.about_file("src/lib.rs");
        assert!(
            lib.contains("Used by 1 file:\n- src/main.rs: 5 uses"),
            "{lib}"
        );
        assert!(lib.contains("- line 21: fn helper (1 use)"), "{lib}");
        assert!(map
            .about_file("nope.rs")
            .contains("not among the files read"));
        let summary = map.summary();
        assert!(
            summary.contains("11 definitions in 2 code files"),
            "{summary}"
        );
        assert!(summary.contains("Possibly unused: 1"), "{summary}");
    }

    #[test]
    fn classes_own_their_methods_in_the_c_like_languages_and_basic() {
        let cart = "\
namespace Shop
{
    public class Cart
    {
        public Cart(int size)
        {
        }

        public int Total()
        {
            return Helper(1);
        }

        [Fact]
        public void Checked() {
        }

        private static int Helper(int x) => x;
        private void Spare() {
        }
    }
}
";
        let user = "class Till {\n    void Ring(Cart cart) {\n        cart.Total();\n    }\n}\n";
        let form = "Public Class Form1\n    Private Sub Save_Click(sender As Object) Handles Save.Click\n        Store(1)\n    End Sub\n    Private Sub Store(n As Integer)\n    End Sub\n    ' Unused(1) is only in this comment\n    Private Sub Unused(n As Integer)\n    End Sub\nEnd Class\n";
        let map = CodeMap::of(&[("Cart.cs", cart), ("Till.cs", user), ("Form1.vb", form)]);
        let total = map.about_name("Total");
        assert!(
            total.contains("function Total (of Cart) is defined at Cart.cs:9"),
            "{total}"
        );
        assert!(total.contains("- Till.cs: 1 (in Ring: 3)"), "{total}");
        assert!(total.contains("- Helper (Cart.cs:18): 1"), "{total}");
        // Not suspects: the constructor, the annotated test, the event
        // handler, and what is called. Suspects: what nothing names,
        // which in this small sample includes two classes nothing makes.
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(suspects, ["Spare", "Till", "Ring", "Form1", "Unused"]);
        // JavaScript: a method two spaces in belongs to its class and is
        // found through `this.` and `combat.`; a function in a written-out
        // object and one hung on `window` are found by any call.
        let js = "class Combat {\n  start() {\n    this.tick();\n  }\n  tick() {\n  }\n  spare() {\n  }\n}\nconst api = {\n  load() {\n  },\n};\nwindow.boot = () => {\n};\n";
        let page =
            "<body onload=\"boot()\"><script>api.load(); new Combat().start();</script></body>\n";
        let map = CodeMap::of(&[("js/combat.js", js), ("index.html", page)]);
        let tick = map.about_name("tick");
        assert!(tick.contains("function tick (of Combat)"), "{tick}");
        assert!(tick.contains("- js/combat.js: 1 (in start: 3)"), "{tick}");
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(suspects, ["spare"]);
        // A method is found through a variable named after its class
        // (`combat.start()`, in a file that never writes `Combat`), and a
        // function given to `on…` is the browser's to call.
        let user = "function go(combat) {\n  combat.start();\n  reader.onload = () => {\n  };\n}\n";
        let map = CodeMap::of(&[
            ("js/combat.js", js),
            ("js/user.js", user),
            ("index.html", "<script>go()</script>"),
        ]);
        let start = map.about_name("start");
        assert!(start.contains("- js/user.js: 1 (in go: 2)"), "{start}");
        let onload = map.about_name("onload");
        assert!(
            onload.contains("an event handler, called by the browser"),
            "{onload}"
        );
        assert!(is_minified("libs/three.min.js", "x"));
        assert!(is_minified("libs/big.js", &"a".repeat(6000)));
        assert!(!is_minified("src/app.js", "function a() {}\n"));
        // A designer's file and the class it is half of are not suspects;
        // a handler that lost its `Handles` clause is.
        let designer =
            "Partial Class Form2\n    Private Sub InitializeComponent()\n    End Sub\nEnd Class\n";
        let code = "Public Class Form2\n    Private Sub Ok_Click(sender As Object) Handles Ok.Click\n    End Sub\n    Private Sub Gone_Click(sender As Object)\n    End Sub\nEnd Class\n";
        let map = CodeMap::of(&[("Form2.Designer.vb", designer), ("Form2.vb", code)]);
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(suspects, ["Gone_Click"]);
        // An annotation only shields code a framework would call by it.
        assert!(calls_by_annotation("@Test"));
        assert!(calls_by_annotation("[HttpGet(\"/x\")]"));
        assert!(calls_by_annotation("@app.route(\"/\")"));
        assert!(!calls_by_annotation("@Composable"));
        assert!(!calls_by_annotation("@functools.lru_cache(maxsize=8)"));
        assert!(!calls_by_annotation("#[derive(Debug)]"));
        // A Kotlin composable nothing calls is a suspect; a class named in
        // the Android manifest is not.
        let kt = "@Composable\nfun Shown() {\n}\n@Composable\nfun Orphan() {\n}\nclass Screener\nfun use() {\n    Shown()\n}\n";
        let manifest =
            "<service android:name=\".Screener\" />\n<activity android:onClick=\"use\" />\n";
        let map = CodeMap::of(&[("App.kt", kt), ("AndroidManifest.xml", manifest)]);
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(suspects, ["Orphan"]);
    }

    #[test]
    fn scenes_count_as_mentions_and_engine_callbacks_are_not_suspects() {
        let gd = "extends Node\n\nfunc _ready():\n\tpass\n\nfunc _on_button_pressed():\n\tpass\n\nfunc used_by_scene():\n\tpass\n\nfunc orphan():\n\tpass # orphan() again, in a comment\n";
        let scene =
            "[connection signal=\"pressed\" from=\"Button\" to=\".\" method=\"used_by_scene\"]\n";
        let map = CodeMap::of(&[("ui/menu.gd", gd), ("ui/menu.tscn", scene)]);
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(
            suspects,
            ["orphan"],
            "the scene's method and `_` names are reached"
        );
        // A script's functions are looked for where the script is named:
        // by its class_name, or its file name as a word.
        let vault = "class_name Vault\n\nfunc size():\n\treturn 1\n";
        let user = "var vault = Vault.new()\nfunc _ready():\n\tprint(vault.size())\n";
        let other = "func _ready():\n\tprint([1, 2].size())\n";
        let map = CodeMap::of(&[
            ("sim/vault.gd", vault),
            ("ui/user.gd", user),
            ("ui/other.gd", other),
        ]);
        let size = map.about_name("size");
        assert!(size.contains("1 call in 1 file:"), "{size}");
        // Two things with one name: a use is found whichever it is of,
        // and each file's list says the name is shared.
        let a = "struct A;\nimpl A {\n    fn run(&self) {}\n}\n";
        let b = "struct B;\nimpl B {\n    fn run(&self) {}\n}\nfn go(b: B) {\n    b.run();\n}\n";
        let map = CodeMap::of(&[("a.rs", a), ("b.rs", b)]);
        let run = map.about_name("run");
        assert!(run.contains("2 definitions share this name"), "{run}");
        assert!(run.contains("- b.rs: 1 (in go: 6)"), "{run}");
        assert!(run.contains("Ask for `Owner::run` to look at one"), "{run}");
        let of_b = map.about_name("B.run");
        assert!(
            of_b.contains("fn run (of B) is defined at b.rs:3"),
            "{of_b}"
        );
        assert!(!of_b.contains("a.rs"), "{of_b}");
        let file = map.about_file("a.rs");
        assert!(
            file.contains("fn run (0 uses of this name, shared with 1 other definition)"),
            "{file}"
        );
        assert!(size.contains("- ui/user.gd: 1 (in _ready: 3)"), "{size}");
        assert_eq!(pascal_case("dungeon_map"), "DungeonMap");
        assert_eq!(impl_type("<T: Debug> Tree<T>").as_deref(), Some("Tree"));
        assert_eq!(
            impl_type("fmt::Display for sim::Tree").as_deref(),
            Some("Tree")
        );
        // Comments are told from code, addresses and attributes.
        assert_eq!(without_comment("a // b", Some("//")), "a ");
        assert_eq!(
            without_comment("see https://x.y/z", Some("//")),
            "see https://x.y/z"
        );
        assert_eq!(without_comment("#[test] # no", Some("#")), "#[test] ");
        assert_eq!(without_comment("x = \"#fff\"", Some("#")), "x = \"#fff\"");
    }
}
