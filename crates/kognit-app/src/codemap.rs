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
//! One tie between files is read, not guessed: in JavaScript and
//! TypeScript written as modules (`import`/`export`, or CommonJS's
//! `require`/`module.exports`), a top-level name is counted in another
//! file only where that file imports it (`imports.rs`), and the files a
//! file leans on are the ones it imports from. The imports of Python
//! files and of Vue and Svelte components are read too, but only as ties
//! between files: names in them are still matched as they are. Files
//! that nothing imports are listed with the suspects (entry points, or
//! dead files).
//!
//! The map is read from the files on disk, which takes milliseconds for
//! a project of ordinary size. [`shared`] keeps the last one, for the
//! agent's tool and the Code map pane alike, and hands it out again for
//! as long as no file has changed (their paths, sizes and times are
//! compared), so an answer is never stale and seldom waits.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::imports::Module;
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
    /// A top-level function, class or variable of a JavaScript module:
    /// another JavaScript file reaches it only by importing it.
    in_module: bool,
}

impl Def {
    /// A function (its uses are calls) rather than a type, a module or a
    /// signal.
    pub fn is_function(&self) -> bool {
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
    /// A variable a module exports: the name anywhere but after a `.`
    /// (`state`, not `this.state`).
    Value,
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
            Form::Value => !dotted,
        }
    }

    /// The form of a use through a name for the whole module, `store.load(…)`
    /// after `import * as store`: the `.` is then part of the use.
    fn through_a_name(self) -> Form {
        match self {
            Form::PlainCall => Form::AnyCall,
            Form::Value => Form::Mention,
            other => other,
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
            Form::Value => self.plain_mentions,
        }
    }

    /// Every appearance of the name that could be a definition of this
    /// form being called, passed along or named: for a function or a
    /// variable that stands alone, an appearance after a `.` is not one
    /// (`list.push(x)` says nothing about the project's own `push`).
    fn naming(&self, form: Form) -> u32 {
        match form {
            Form::PlainCall | Form::Value => self.plain_mentions,
            _ => self.mentions,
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
    /// Appearances of each *defined* name in this file (comments left
    /// out, and the lists of names in `import` and `export` statements).
    words: HashMap<String, Count>,
    /// Its `import` and `export` statements, for JavaScript and
    /// TypeScript.
    module: Option<Module>,
    /// What its imports let it use from the project's other modules.
    sight: Sight,
    /// Someone else's code kept inside the project (`vendor/`): mapped,
    /// so that calls into it can be answered, but not ranked or suspected.
    third_party: bool,
    /// Its definitions: this part of `CodeMap::defs`.
    defs: std::ops::Range<usize>,
}

/// What a JavaScript file can use from the project's modules, from its
/// own `import` statements.
#[derive(Default)]
struct Sight {
    /// By name. For each file it takes names from: the name there, and
    /// the name here (`import { load as fetchAll }` is `load`, `fetchAll`).
    /// A name handed on by a file in between (`export … from`) is listed
    /// under the file that really defines it.
    named: HashMap<usize, HashMap<String, String>>,
    /// The files it has whole, behind one name: `import * as store`,
    /// `import('./store.js')`.
    whole: HashSet<usize>,
    /// Names imported from somewhere that is not a file that was read (a
    /// package, a path the bundler rewrites): the name there, and here.
    /// Such an import may still be of one of the project's own things.
    loose: HashMap<String, String>,
}

impl FileEntry {
    fn new(rel: String, text: String) -> FileEntry {
        FileEntry {
            comment: crate::outline::code_comment(Some(Path::new(&rel))),
            module: imports_of(&rel, &text),
            third_party: is_third_party(&rel),
            sight: Sight::default(),
            words: HashMap::new(),
            defs: 0..0,
            rel,
            text,
        }
    }

    /// Its `import` and `export` statements, if it has any: a JavaScript
    /// file without them is an old-style script whose functions are
    /// global.
    fn as_module(&self) -> Option<&Module> {
        self.module.as_ref().filter(|m| m.is_module)
    }

    /// Whether the import rule applies to the names this file uses: a
    /// JavaScript or TypeScript file, which brings in another module's
    /// things only by importing them. A component (`.vue`, `.svelte`) or
    /// a Python file has its imports read, but they only tie files: Nuxt
    /// hands components things unasked, and Python reaches code in ways
    /// the text does not show.
    fn imports_rule(&self) -> bool {
        self.module.is_some() && is_script(&self.rel)
    }
}

/// The imports of the file at `rel`, read from `text`, for the languages
/// whose imports are read: JavaScript and TypeScript, the `<script>` of a
/// Vue or Svelte component, and Python.
fn imports_of(rel: &str, text: &str) -> Option<Module> {
    if is_script(rel) {
        Some(crate::imports::scan(text))
    } else if rel.ends_with(".vue") || rel.ends_with(".svelte") {
        let mut module = crate::imports::scan(&crate::imports::script_part(text));
        // What a component exports is the component itself; the import
        // rule is not applied to what it uses either (see `imports_rule`).
        module.is_module = false;
        Some(module)
    } else if rel.ends_with(".py") {
        Some(crate::imports::scan_python(text))
    } else {
        None
    }
}

/// How one JavaScript file can reach a top-level thing of a module.
enum Reach<'a> {
    /// The import rule does not apply (another language, an old-style
    /// script, the thing's own file): the name is looked for as it is.
    Unruled,
    /// Not at all: the file imports nothing that gives it.
    No,
    /// Under this name: `import { load }`, `import { load as fetchAll }`.
    Named(&'a str),
    /// Through a name for the whole module: `store.load(…)`.
    Whole,
}

/// How far a name is followed from file to file through `export … from`.
const MAX_HOPS: usize = 8;

/// Where the name `asked`, as file `file` exports it, is really defined:
/// the file and the name it has there. A file may only hand on what
/// another defines (`export { load } from './store.js'`), so this follows
/// the name to its home. The name comes back empty for a default export
/// that has none (`export default { … }`).
fn origin<'a>(
    files: &'a [FileEntry],
    file: usize,
    asked: &str,
    hops: usize,
) -> Option<(usize, &'a str)> {
    let module = files[file].module.as_ref()?;
    if hops > MAX_HOPS {
        return None; // files that hand a name round in a circle
    }
    if let Some((_, local)) = module.exports.iter().find(|(e, _)| e == asked) {
        // Exported from here; but it may have been imported first:
        // `import { load } from './store.js'; export { load };`.
        let brought = module
            .imports
            .iter()
            .filter(|i| !i.reexport && !local.is_empty())
            .find_map(|i| {
                let (theirs, _) = i.names.iter().find(|(_, ours)| ours == local)?;
                Some((i.target?, theirs.as_str()))
            });
        return match brought {
            Some((target, theirs)) => origin(files, target, theirs, hops + 1),
            None => Some((file, local.as_str())),
        };
    }
    for import in module.imports.iter().filter(|i| i.reexport) {
        let Some(target) = import.target else {
            continue;
        };
        let found = if import.whole {
            // `export * from` hands on everything but the default.
            (asked != "default")
                .then(|| origin(files, target, asked, hops + 1))
                .flatten()
        } else {
            import
                .names
                .iter()
                .find(|(_, ours)| ours == asked)
                .and_then(|(theirs, _)| origin(files, target, theirs, hops + 1))
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// What file `user` can use from the project's modules: see [`Sight`].
fn sight_of(files: &[FileEntry], user: usize) -> Sight {
    let mut sight = Sight::default();
    let Some(module) = &files[user].module else {
        return sight;
    };
    for import in module.imports.iter().filter(|i| !i.reexport) {
        let Some(target) = import.target else {
            for (theirs, ours) in &import.names {
                sight.loose.insert(theirs.clone(), ours.clone());
            }
            continue;
        };
        for (theirs, ours) in &import.names {
            match origin(files, target, theirs, 0) {
                // A default export with no name: the file's functions are
                // reached through the name the import gave it.
                Some((home, "")) => {
                    sight.whole.insert(home);
                }
                Some((home, name)) => {
                    sight
                        .named
                        .entry(home)
                        .or_default()
                        .insert(name.to_owned(), ours.clone());
                }
                None => {}
            }
        }
        if import.whole {
            // The file itself, and every file it hands names on from.
            let mut todo = vec![target];
            while let Some(file) = todo.pop() {
                if !sight.whole.insert(file) {
                    continue; // seen already
                }
                let handed_on = files[file].module.iter().flat_map(|m| &m.imports);
                todo.extend(handed_on.filter(|i| i.reexport).filter_map(|i| i.target));
            }
        }
    }
    sight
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

/// Everything about one name: see [`CodeMap::name_report`].
pub struct NameReport {
    /// The definitions asked about (places in `CodeMap::defs`). Several
    /// when they share the name: the uses are then of any of them.
    pub defs: Vec<usize>,
    /// How many more definitions have the same name and were not asked
    /// about. Where they cannot be told apart (no owner, no import to go
    /// by), their uses are counted here too.
    pub sharing: usize,
    /// The files that use it, the one with the most uses first.
    pub users: Vec<FileUses>,
    /// For a function nothing calls: the files that write its name with
    /// no call (handed over by name, or named in text), and the lines.
    pub named: Vec<(usize, Vec<usize>)>,
    /// For one function: the project's functions it calls, the most
    /// called first.
    pub calls: Option<Vec<Callee>>,
}

impl NameReport {
    /// The uses in all the files together.
    pub fn total_uses(&self) -> u32 {
        self.users.iter().map(|u| u.uses).sum()
    }
}

/// One file's uses of a name.
pub struct FileUses {
    /// The file, by number.
    pub file: usize,
    pub uses: u32,
    /// Where: the lines, grouped by the function they are in (the first
    /// few hundred).
    pub places: Vec<Place>,
}

/// Lines of one file that are in one function.
pub struct Place {
    /// The function (its place in `CodeMap::defs`); `None` for code at
    /// the top of the file.
    pub inside: Option<usize>,
    pub lines: Vec<usize>,
}

/// A function of the project that another one calls.
pub struct Callee {
    pub name: String,
    /// Its definitions (places in `CodeMap::defs`): several when the
    /// name is shared and the call may be of any of them.
    pub defs: Vec<usize>,
    /// How many times it is called.
    pub count: u32,
}

/// Everything about one file: see [`CodeMap::file_report`].
pub struct FileReport {
    /// The file, by number.
    pub file: usize,
    pub defines: Vec<Defined>,
    /// The files it uses code from, and the files that use its code.
    pub leans_on: Vec<Tie>,
    pub used_by: Vec<Tie>,
    /// What it imports that is not a file that was read: packages.
    pub outside: Vec<String>,
}

/// One definition in a file's report.
pub struct Defined {
    /// Its place in `CodeMap::defs`.
    pub def: usize,
    pub uses: u32,
    /// For a function: how often its name is written with no call.
    pub passed: u32,
    /// How many other definitions have the same name (the uses may be
    /// theirs).
    pub sharing: usize,
}

impl Defined {
    /// "3 uses", or for a function that is only handed over by name,
    /// "0 calls, but named 1 time".
    pub fn uses_text(&self) -> String {
        if self.uses == 0 && self.passed > 0 {
            format!("0 calls, but named {}", plural(self.passed, "time"))
        } else {
            plural(self.uses, "use")
        }
    }
}

/// A tie between two files.
pub struct Tie {
    /// The other file, by number.
    pub file: usize,
    pub uses: u32,
    /// The names a JavaScript `import` takes ("everything" for the whole
    /// file). Empty for a tie found by name alone.
    pub names: Vec<String>,
}

impl Tie {
    /// "5 uses (imports load, save)".
    pub fn text(&self) -> String {
        let imports = match self.names.len() {
            0 => String::new(),
            n if n > MAX_NAMES_SHOWN => format!(
                "imports {} and {} more",
                self.names[..MAX_NAMES_SHOWN].join(", "),
                n - MAX_NAMES_SHOWN
            ),
            _ => format!("imports {}", self.names.join(", ")),
        };
        match (self.uses, imports.is_empty()) {
            // `import './setup.js'`: loaded, and nothing taken.
            (0, true) => "imported for what it does when loaded".to_owned(),
            (_, true) => plural(self.uses, "use"),
            // Imported, and nothing of it seen in use: a variable Kognit
            // does not follow, or an import left behind.
            (0, false) => imports,
            (_, false) => format!("{} ({imports})", plural(self.uses, "use")),
        }
    }
}

impl CodeMap {
    /// Read the project's files and build the map.
    pub fn build(root: &Path) -> CodeMap {
        Self::build_from(root, project_files(root))
    }

    /// Build the map from a list of the project's files (`project_files`).
    fn build_from(root: &Path, paths: Vec<std::path::PathBuf>) -> CodeMap {
        let mut files = Vec::new();
        let mut skipped = Vec::new();
        let mut total = 0u64;
        for path in paths {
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
            files.push(FileEntry::new(display_rel(root, &path), text));
        }
        Self::from_files(files, skipped)
    }

    /// The map of a set of `(path, text)` files (what `build` reads from
    /// disk; tests hand them in directly).
    #[cfg(test)]
    pub fn of(sources: &[(&str, &str)]) -> CodeMap {
        let files = sources
            .iter()
            .map(|(rel, text)| FileEntry::new((*rel).to_owned(), (*text).to_owned()))
            .collect();
        Self::from_files(files, Vec::new())
    }

    fn from_files(mut files: Vec<FileEntry>, skipped: Vec<String>) -> CodeMap {
        // 0. JavaScript's imports: which file each one names, then what
        //    each file can use through them. Worked out into lists first,
        //    because looking a path up reads every file's name while the
        //    answer is written into one of them.
        let by_path: HashMap<&str, usize> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.rel.as_str(), i))
            .collect();
        let targets: Vec<Vec<Option<usize>>> = files
            .iter()
            .map(|f| {
                let imports = f.module.iter().flat_map(|m| &m.imports);
                imports
                    .map(|i| {
                        if f.rel.ends_with(".py") {
                            crate::imports::resolve_python(&f.rel, &i.source, &by_path)
                        } else {
                            crate::imports::resolve(&f.rel, &i.source, &by_path)
                        }
                    })
                    .collect()
            })
            .collect();
        for (file, targets) in files.iter_mut().zip(targets) {
            let imports = file.module.iter_mut().flat_map(|m| &mut m.imports);
            for (import, target) in imports.zip(targets) {
                import.target = target;
            }
        }
        let sights: Vec<Sight> = (0..files.len()).map(|f| sight_of(&files, f)).collect();
        for (file, sight) in files.iter_mut().zip(sights) {
            file.sight = sight;
        }
        // 1. Every definition, from the Outline's scanner.
        let mut defs = Vec::new();
        for (index, file) in files.iter_mut().enumerate() {
            let first = defs.len();
            if file.comment.is_some() {
                definitions(index, file, &mut defs);
            }
            file.defs = first..defs.len();
        }
        let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, def) in defs.iter().enumerate() {
            by_name.entry(def.name.clone()).or_default().push(i);
        }
        // 2. Where each defined name appears. Only defined names (the
        //    names of the types that own methods, and the names imports
        //    give things: `load as fetchAll`) are counted, so the tables
        //    stay small.
        let import_names: Vec<String> = files
            .iter()
            .flat_map(|f| f.module.iter().flat_map(|m| &m.imports))
            .flat_map(|i| i.names.iter().map(|(_, ours)| ours.clone()))
            .collect();
        let names: HashSet<&str> = by_name
            .keys()
            .map(String::as_str)
            .chain(
                defs.iter()
                    .flat_map(|d| d.owners.iter().map(String::as_str)),
            )
            .chain(import_names.iter().map(String::as_str))
            .collect();
        for file in &mut files {
            file.words = count_words(file, &names, &defs[file.defs.clone()]);
        }
        let mut map = CodeMap {
            files,
            defs,
            by_name,
            skipped,
        };
        map.mark_what_entry_points_export();
        map
    }

    /// A module no file here imports is an entry point: a page, a
    /// configuration file, a library's front door. What it exports is for
    /// whoever loads it (a framework, another project), so those are not
    /// suspects; nor is what it only hands on from other files.
    fn mark_what_entry_points_export(&mut self) {
        let mut imported = vec![false; self.files.len()];
        for (f, file) in self.files.iter().enumerate() {
            let targets = file.module.iter().flat_map(|m| &m.imports);
            for target in targets.filter_map(|i| i.target).filter(|t| *t != f) {
                imported[target] = true;
            }
        }
        // What the entry points offer: (file, name there) of each thing,
        // followed to where it is really defined, since an entry point
        // often only hands on what other files define.
        let mut offered: HashSet<(usize, &str)> = HashSet::new();
        let mut seen: HashSet<usize> = HashSet::new();
        let entries =
            (0..self.files.len()).filter(|&f| self.files[f].as_module().is_some() && !imported[f]);
        // `export * from` adds a whole file's exports to the entry point's.
        let mut todo: Vec<usize> = entries.collect();
        while let Some(f) = todo.pop() {
            if !seen.insert(f) {
                continue;
            }
            let Some(module) = &self.files[f].module else {
                continue;
            };
            let handed_on = module.imports.iter().filter(|i| i.reexport);
            let names = module.exports.iter().map(|(exported, _)| exported).chain(
                handed_on
                    .clone()
                    .flat_map(|i| i.names.iter().map(|(_, ours)| ours)),
            );
            for name in names {
                if let Some(home) = origin(&self.files, f, name, 0) {
                    offered.insert(home);
                }
            }
            todo.extend(handed_on.filter(|i| i.whole).filter_map(|i| i.target));
        }
        // (Worked out as a list first: `offered` borrows the files.)
        let reached: Vec<Option<&'static str>> = self
            .defs
            .iter()
            .map(|d| {
                let offered = d.in_module && offered.contains(&(d.file, d.name.as_str()));
                match (offered, imported[d.file]) {
                    (false, _) => None,
                    (true, false) => {
                        Some("exported from a file nothing here imports: an entry point")
                    }
                    (true, true) => Some("exported through an entry point"),
                }
            })
            .collect();
        for (def, reached) in self.defs.iter_mut().zip(reached) {
            def.reached_by = def.reached_by.or(reached);
        }
    }

    /// How file `user` can reach `def`: see [`Reach`].
    fn reach(&self, def: &Def, user: usize) -> Reach<'_> {
        let file = &self.files[user];
        if !def.in_module || user == def.file || !file.imports_rule() {
            return Reach::Unruled;
        }
        let by_name = file.sight.named.get(&def.file);
        if let Some(local) = by_name.and_then(|names| names.get(&def.name)) {
            return Reach::Named(local);
        }
        let Some(home) = &self.files[def.file].module else {
            return Reach::Unruled;
        };
        let exported = home.exported_as(&def.name).next().is_some();
        if file.sight.whole.contains(&def.file) && (exported || home.default_is_unnamed()) {
            return Reach::Whole;
        }
        // An import Kognit could not follow to a file, of a name this
        // thing is exported under: it may be this.
        let loose = home
            .exported_as(&def.name)
            .find_map(|exported| file.sight.loose.get(exported));
        match loose {
            Some(local) => Reach::Named(local),
            None => Reach::No,
        }
    }

    /// Whether a name in file `user` may be taken as a tie to file `home`.
    /// Between two JavaScript files where `home` is a module it may only
    /// if `user` imports from it: a method there is otherwise matched by
    /// its name alone (`.get(…)`), which says too little to tie two files.
    fn may_tie(&self, home: usize, user: usize) -> bool {
        let sight = &self.files[user].sight;
        home == user
            || self.files[home].as_module().is_none()
            || !self.files[user].imports_rule()
            || sight.named.contains_key(&home)
            || sight.whole.contains(&home)
    }

    /// Whether `def` is a function inside something with no name (another
    /// function, an object written in place) in a JavaScript module that
    /// file `user` imports nothing from. Such a function is matched by
    /// its bare name, `.push(…)`, and a file with no tie to its module is
    /// almost surely calling something else of that name.
    fn out_of_sight(&self, def: &Def, user: usize) -> bool {
        def.depth > 0
            && def.owners.is_empty()
            && def.form == Form::AnyCall
            && !self.may_tie(def.file, user)
    }

    /// How a use of `def` is written in file `file`: the name to look for
    /// and its form. `None` when the file cannot reach it.
    fn written_as<'a>(&'a self, def: &'a Def, file: usize) -> Option<(&'a str, Form)> {
        match self.reach(def, file) {
            // Python's `import app.views` (or `from app import views`)
            // and then `views.show()`: with the whole file imported, a use
            // after a `.` counts, as it does for a JavaScript module.
            Reach::Unruled
                if def.depth == 0
                    && file != def.file
                    && self.files[file].sight.whole.contains(&def.file) =>
            {
                Some((&def.name, def.form.through_a_name()))
            }
            Reach::Unruled => Some((&def.name, def.form)),
            Reach::No => None,
            Reach::Named(local) => Some((local, def.form)),
            Reach::Whole => Some((&def.name, def.form.through_a_name())),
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
        if self.out_of_sight(def, file) {
            return 0;
        }
        // Between JavaScript modules, only where it is imported, and
        // under the name the import gives it.
        let Some((name, form)) = self.written_as(def, file) else {
            return 0;
        };
        words.get(name).map_or(0, |c| c.of(form))
    }

    /// How often `def`'s name is written anywhere it could mean `def`:
    /// called, or passed along by name. (A name on its own definition
    /// line is never counted: see `count_words`.)
    fn named_elsewhere(&self, def: &Def) -> u32 {
        let in_file = |f: usize| {
            let (name, form) = self.written_as(def, f)?;
            Some(self.files[f].words.get(name)?.naming(form))
        };
        (0..self.files.len()).filter_map(in_file).sum()
    }

    /// How often a function's name is written with no call: handed over
    /// by name (`addEventListener('click', save)`), or named in text.
    fn passed_by_name(&self, def: &Def) -> u32 {
        let in_file = |f: usize| {
            let (name, form) = self.written_as(def, f)?;
            let count = self.files[f].words.get(name)?;
            Some(count.naming(form).saturating_sub(count.of(form)))
        };
        (0..self.files.len()).filter_map(in_file).sum()
    }

    /// Whether the name appears anywhere beyond its own definitions. A
    /// function passed by name (not called) counts, so the "possibly
    /// unused" list errs on the side of leaving things out. For a
    /// function that stands alone, an appearance after a `.` does not
    /// count: `list.push(x)` says nothing about the project's own `push`.
    fn mentioned_at_all(&self, def: &Def) -> bool {
        self.named_elsewhere(def) > 0
    }

    /// The files nothing here imports, in path order: entry points (a
    /// page, a script a command runs, a configuration file) or dead files.
    /// Only among files whose imports are read (JavaScript and TypeScript
    /// modules, components, Python), and for each of those languages only
    /// once some file in it is imported: a project of loose scripts has no
    /// such ties to miss. Tests, `__init__.py` and `__main__.py`, type
    /// declarations (`.d.ts`) and third-party code are left out.
    pub fn not_imported(&self) -> Vec<usize> {
        // Two families: a JavaScript file may import a component and the
        // other way round; Python stands alone.
        let python = |f: usize| self.files[f].rel.ends_with(".py");
        let mut imported = vec![false; self.files.len()];
        let mut family_tied = [false, false]; // [JavaScript's, Python's]
        for (f, file) in self.files.iter().enumerate() {
            let targets = file.module.iter().flat_map(|m| &m.imports);
            for target in targets.filter_map(|i| i.target).filter(|t| *t != f) {
                imported[target] = true;
                family_tied[python(target) as usize] = true;
            }
        }
        (0..self.files.len())
            .filter(|&f| !imported[f] && family_tied[python(f) as usize])
            .filter(|&f| {
                let file = &self.files[f];
                // An old-style script (no import, no export) is loaded by
                // a page, not imported.
                let counted = file.as_module().is_some() || !is_script(&file.rel);
                counted && file.module.is_some() && !file.third_party && !is_left_out(&file.rel)
            })
            .collect()
    }

    /// The definitions nothing else mentions and nothing else is known to
    /// reach, in file and line order.
    pub fn possibly_unused(&self) -> Vec<&Def> {
        self.suspects().into_iter().map(|d| &self.defs[d]).collect()
    }

    /// The same, as places in `defs`.
    pub fn suspects(&self) -> Vec<usize> {
        let is_suspect = |d: &Def| {
            d.reached_by.is_none()
                && !self.mentioned_at_all(d)
                // A class written in several parts (`Partial Class`), one
                // of them generated or otherwise reached, is one class.
                && (d.form != Form::Mention
                    || !self.by_name[&d.name]
                        .iter()
                        .any(|&other| self.defs[other].reached_by.is_some()))
        };
        (0..self.defs.len())
            .filter(|&d| is_suspect(&self.defs[d]))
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
        let is_code = |f: &&FileEntry| f.comment.is_some();
        let code_files = self.files.iter().filter(is_code).count();
        let others_files = self.files.iter().filter(|f| f.third_party).count();
        let others_defs: usize = self
            .files
            .iter()
            .filter(|f| f.third_party)
            .map(|f| f.defs.len())
            .sum();
        let mut out = format!(
            "Code map: {} definitions in {} code files",
            self.defs.len() - others_defs,
            code_files - others_files
        );
        if others_files > 0 {
            out.push_str(&format!(
                ", and {others_defs} more in {} of third-party code ({}), which are \
                 mapped but not ranked or suspected",
                plural(others_files as u32, "file"),
                THIRD_PARTY_FOLDERS
                    .iter()
                    .filter(|folder| self.files.iter().any(|f| in_folder(&f.rel, folder)))
                    .map(|folder| format!("{folder}/"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out.push_str(".\n");
        out.push_str(&self.skipped_note());
        // Names with one definition only: the others cannot be ranked.
        let mut used: Vec<(u32, &Def)> = self
            .by_name
            .values()
            .filter(|ids| ids.len() == 1)
            .map(|ids| &self.defs[ids[0]])
            .filter(|d| !self.files[d.file].third_party)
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

    /// The definitions `asked` names: `load`, or `Tree::new` (`Tree.new`)
    /// for the `new` that belongs to `Tree` only. When there is none, the
    /// error says what was found instead.
    fn definitions_named(&self, asked: &str) -> Result<Vec<usize>, String> {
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
            return Err(if near.is_empty() {
                format!("No definition named `{name}` was found in the project's code.")
            } else {
                format!(
                    "No definition named `{name}`. Names containing it: {}.",
                    near.join(", ")
                )
            });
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
            return Err(format!(
                "No `{name}` belongs to `{}`. `{name}` is defined {}, belonging to: {}.",
                owner.unwrap_or_default(),
                plural(all.len() as u32, "time"),
                if owners.is_empty() {
                    "nothing (it stands alone)".to_owned()
                } else {
                    owners.join(", ")
                }
            ));
        }
        Ok(ids)
    }

    /// Everything about one name, as data: where it is defined, who uses
    /// it (by file and by the function the use is in) and, for a
    /// function, what it calls in turn. `Tree::new` or `Tree.new` asks
    /// for the `new` that belongs to `Tree` only. The error is a sentence
    /// saying that nothing has that name, with the near misses.
    pub fn name_report(&self, asked: &str) -> Result<NameReport, String> {
        Ok(self.report_of(self.definitions_named(asked)?))
    }

    /// The report for the definitions `ids` (places in `defs`, at least
    /// one, all of one name): for one of several that share a name, when
    /// it is known which is meant.
    pub fn report_of(&self, ids: Vec<usize>) -> NameReport {
        let mut users = Vec::new();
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
            // What to look for here: a JavaScript import may give it
            // another name.
            let Some((written, form)) = self.written_as(best, f) else {
                continue;
            };
            let text_lines: Vec<&str> = file.text.lines().collect();
            // The lines, grouped by the function each is in, so the reader
            // sees who calls it and can open the right place at once.
            let lines = lines_with(file, written, |dotted, follow| form.matches(dotted, follow))
                .into_iter()
                // The definition's own line is not a use.
                .filter(|l| {
                    !ids.iter()
                        .any(|&d| self.defs[d].file == f && self.defs[d].line == *l)
                });
            let mut places: Vec<Place> = Vec::new();
            for line in lines.take(MAX_LINES_KEPT) {
                let inside = self.function_at(f, &text_lines, line);
                match places.last_mut() {
                    Some(last) if last.inside == inside => last.lines.push(line),
                    _ => places.push(Place {
                        inside,
                        lines: vec![line],
                    }),
                }
            }
            users.push(FileUses {
                file: f,
                uses,
                places,
            });
        }
        // Most uses first; then by path, so the order never shifts.
        users.sort_by(|a, b| {
            let paths = || self.files[a.file].rel.cmp(&self.files[b.file].rel);
            b.uses.cmp(&a.uses).then_with(paths)
        });
        // A function handed over by name (`addEventListener('click',
        // save)`) is used without ever being called in the text.
        let named = if users.is_empty() {
            self.named_without_a_call(&ids)
        } else {
            Vec::new()
        };
        // The other direction, for one function: what it calls.
        let calls = match ids[..] {
            [only] if self.defs[only].is_function() => Some(self.calls_of(&self.defs[only])),
            _ => None,
        };
        // Definitions of the same name that were not asked about.
        let sharing = self.by_name[&self.defs[ids[0]].name].len() - ids.len();
        NameReport {
            defs: ids,
            sharing,
            users,
            named,
            calls,
        }
    }

    /// [`CodeMap::name_report`] written out, for the agent's tool and the
    /// terminal.
    pub fn about_name(&self, asked: &str) -> String {
        let report = match self.name_report(asked) {
            Ok(report) => report,
            Err(nothing) => return nothing,
        };
        let mut out = String::new();
        for &id in &report.defs {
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
        let first = &self.defs[report.defs[0]];
        if report.defs.len() > 1 {
            out.push_str(&format!(
                "{} definitions share this name: the uses below are of any of them. \
                 Ask for `Owner::{}` to look at one.\n",
                report.defs.len(),
                first.name
            ));
        }
        if report.users.is_empty() {
            let kind = if first.is_function() {
                "called"
            } else {
                "used"
            };
            out.push_str(&format!("Not {kind} anywhere in the files read.\n"));
            if !report.named.is_empty() {
                out.push_str(
                    "Its name is written without a call (passed as a value, or in text):\n",
                );
                for (file, lines) in report.named.iter().take(10) {
                    let lines = lines.iter().take(MAX_LINES_SHOWN);
                    let lines: Vec<String> = lines.map(|l| l.to_string()).collect();
                    out.push_str(&format!(
                        "- {}: {}\n",
                        self.files[*file].rel,
                        lines.join(", ")
                    ));
                }
                if report.named.len() > 10 {
                    out.push_str(&format!("(and {} more files)\n", report.named.len() - 10));
                }
            }
        } else {
            let word = if first.is_function() { "call" } else { "use" };
            out.push_str(&format!(
                "{} in {}:\n",
                plural(report.total_uses(), word),
                plural(report.users.len() as u32, "file")
            ));
            for user in report.users.iter().take(40) {
                // The first dozen lines of the file, in their groups. (The
                // report holds more, for the pane.)
                let mut left = MAX_LINES_SHOWN;
                let mut places: Vec<String> = Vec::new();
                for place in &user.places {
                    if left == 0 {
                        break;
                    }
                    let lines: Vec<String> = place
                        .lines
                        .iter()
                        .take(left)
                        .map(|l| l.to_string())
                        .collect();
                    left -= lines.len();
                    let lines = lines.join(", ");
                    places.push(match place.inside {
                        Some(function) => format!("in {}: {lines}", self.defs[function].name),
                        None => format!("at the top: {lines}"),
                    });
                }
                out.push_str(&format!(
                    "- {}: {} ({})\n",
                    self.files[user.file].rel,
                    user.uses,
                    places.join("; ")
                ));
            }
            if report.users.len() > 40 {
                out.push_str(&format!("(and {} more files)\n", report.users.len() - 40));
            }
        }
        match &report.calls {
            Some(calls) if calls.is_empty() => {
                out.push_str("It calls none of the project's own functions.\n");
            }
            Some(calls) => {
                out.push_str(&format!(
                    "It calls {} of the project's own:\n",
                    plural(calls.len() as u32, "function")
                ));
                const MAX: usize = 30;
                for callee in calls.iter().take(MAX) {
                    let place = match callee.defs[..] {
                        [one] => {
                            let d = &self.defs[one];
                            format!("{}:{}", self.files[d.file].rel, d.line)
                        }
                        _ => format!("one of {} definitions", callee.defs.len()),
                    };
                    out.push_str(&format!("- {} ({place}): {}\n", callee.name, callee.count));
                }
                if calls.len() > MAX {
                    out.push_str(&format!("(and {} more)\n", calls.len() - MAX));
                }
            }
            None => {}
        }
        out.push_str(CAVEAT);
        out
    }

    /// Where a function's name is written with no call, for the functions
    /// `ids`: each file with the line numbers.
    fn named_without_a_call(&self, ids: &[usize]) -> Vec<(usize, Vec<usize>)> {
        let mut rows = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            // The first of the definitions this file can reach.
            let reached = ids.iter().find_map(|&d| {
                let def = &self.defs[d];
                self.written_as(def, f)
                    .map(|(name, form)| (def, name, form))
            });
            let Some((def, name, form)) = reached else {
                continue;
            };
            // The lines that name it and do not call it, less the
            // definitions' own. After a `.` it is something else's, for a
            // function that stands alone.
            let named = |dotted: bool, follow: Follow| {
                follow != Follow::Call && !(dotted && form == Form::PlainCall)
            };
            let lines: Vec<usize> = lines_with(file, name, named)
                .into_iter()
                .filter(|l| {
                    !self.defs[file.defs.clone()]
                        .iter()
                        .any(|d| d.line == *l && d.name == def.name)
                })
                .take(MAX_LINES_KEPT)
                .collect();
            if !lines.is_empty() {
                rows.push((f, lines));
            }
        }
        rows
    }

    /// The function line `line` of a file is in. `lines` is the file's
    /// text by line. The scanner sees where a function starts, not where
    /// it ends, so the end is read from the indentation: a function holds
    /// the line if every line between them is indented deeper than the
    /// function's own first line. That finds the outer function for a
    /// line after an inner one has ended, and none at all for code at the
    /// top of the file.
    fn function_at(&self, file: usize, lines: &[&str], line: usize) -> Option<usize> {
        // The file's definitions, as places in `defs`.
        let ids = self.files[file].defs.clone();
        let indent_at = |l: usize| lines.get(l - 1).map_or(0, |text| indent_of(text));
        // A function written on one line holds its own line.
        let on_the_line = |id: &usize| self.defs[*id].line == line && self.defs[*id].is_function();
        if let Some(id) = ids.clone().find(on_the_line) {
            return Some(id);
        }
        // Walk up from the line. `floor` is the least indentation seen on
        // the way: a function whose first line is not left of all of it
        // has ended before the line.
        let mut floor = indent_at(line);
        let mut above = line;
        for id in ids.rev().filter(|&id| self.defs[id].line < line) {
            let def = &self.defs[id];
            for l in (def.line + 1..above).rev() {
                let text = lines.get(l - 1).copied().unwrap_or("");
                if counts_for_indentation(text, self.files[file].comment) {
                    floor = floor.min(indent_of(text));
                }
            }
            above = def.line;
            if floor == 0 {
                return None; // nothing can be left of the left edge
            }
            let indent = indent_at(def.line);
            if def.is_function() && indent < floor {
                return Some(id);
            }
            floor = floor.min(indent);
        }
        None
    }

    /// What `def`, a function, calls: the project's own functions and
    /// macros named in its body, which runs from its line to the next
    /// definition that is no deeper.
    fn calls_of(&self, def: &Def) -> Vec<Callee> {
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
                        && !self.out_of_sight(d, def.file)
                        && (d.owners.is_empty()
                            || d.file == def.file
                            || d.owners.iter().any(|o| file.words.contains_key(o)))
                });
                if is_call {
                    *called.entry(name.as_str()).or_default() += 1;
                }
            },
        );
        let mut calls: Vec<Callee> = called
            .into_iter()
            .map(|(name, count)| Callee {
                name: name.to_owned(),
                defs: self.by_name[name].clone(),
                count,
            })
            .collect();
        // Most called first (`Reverse` turns the order round); the sort
        // keeps the names in order within one count.
        calls.sort_by_key(|callee| std::cmp::Reverse(callee.count));
        calls
    }

    /// One file, as data: what it defines (and how used each is), which
    /// files it leans on, and which lean on it. `None` if `rel` is not a
    /// file that was read.
    pub fn file_report(&self, rel: &str) -> Option<FileReport> {
        let wanted = rel.trim().trim_start_matches("./");
        let index = self.files.iter().position(|f| f.rel == wanted)?;
        let defines = self.files[index]
            .defs
            .clone()
            .map(|id| {
                let d = &self.defs[id];
                Defined {
                    def: id,
                    uses: self.uses_of(d),
                    // A function never called in the text may still be
                    // handed over by name (`addEventListener('click', save)`).
                    passed: if d.is_function() {
                        self.passed_by_name(d)
                    } else {
                        0
                    },
                    // A count that may belong to another definition of
                    // the same name has to say so.
                    sharing: self.by_name[&d.name].len() - 1,
                }
            })
            .collect();
        // Names with a single definition tie two files together; a name
        // defined in several places cannot say which file is meant. (A
        // JavaScript module's own things can: the import says which.)
        // For each other file: how many uses, and the names imported.
        type Ties<'a> = BTreeMap<usize, (u32, Vec<&'a str>)>;
        let mut leans_on: Ties = BTreeMap::new();
        let mut used_by: Ties = BTreeMap::new();
        let ties_files = |d: &&Def| d.in_module || self.by_name[&d.name].len() == 1;
        for d in self.defs.iter().filter(ties_files) {
            // A module's name ties a file to wherever `mod x;` is written
            // (usually `main.rs`), not to the module's own file; that tie
            // shows through the things the module defines instead.
            if d.form == Form::Path {
                continue;
            }
            if d.file == index {
                for f in (0..self.files.len()).filter(|&f| f != index) {
                    if !self.may_tie(d.file, f) {
                        continue;
                    }
                    let uses = self.uses_in(d, f);
                    if uses > 0 {
                        used_by.entry(f).or_default().0 += uses;
                    }
                }
            } else if self.may_tie(d.file, index) {
                let uses = self.uses_in(d, index);
                if uses > 0 {
                    leans_on.entry(d.file).or_default().0 += uses;
                }
            }
        }
        // What the `import` statements say, for JavaScript: a tie that is
        // written down, whether or not a use was counted.
        let mut outside: Vec<String> = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            for import in file.module.iter().flat_map(|m| &m.imports) {
                let names = match import.target {
                    Some(target) if f == index && target != index => {
                        &mut leans_on.entry(target).or_default().1
                    }
                    Some(target) if target == index && f != index => {
                        &mut used_by.entry(f).or_default().1
                    }
                    // (A guess that led to no file is not a package.)
                    None if f == index && !import.optional => {
                        outside.push(import.source.clone());
                        continue;
                    }
                    _ => continue,
                };
                names.extend(import.names.iter().map(|(theirs, _)| theirs.as_str()));
                if import.whole {
                    names.push("everything");
                }
            }
        }
        outside.sort();
        outside.dedup();
        // Most uses first; then by path.
        let in_order = |ties: Ties| {
            let mut ties: Vec<Tie> = ties
                .into_iter()
                .map(|(file, (uses, mut names))| {
                    names.sort();
                    names.dedup();
                    let names = names.into_iter().map(str::to_owned).collect();
                    Tie { file, uses, names }
                })
                .collect();
            ties.sort_by(|a, b| {
                let paths = || self.files[a.file].rel.cmp(&self.files[b.file].rel);
                b.uses.cmp(&a.uses).then_with(paths)
            });
            ties
        };
        Some(FileReport {
            file: index,
            defines,
            leans_on: in_order(leans_on),
            used_by: in_order(used_by),
            outside,
        })
    }

    /// [`CodeMap::file_report`] written out, for the agent's tool and the
    /// terminal.
    pub fn about_file(&self, rel: &str) -> String {
        let Some(report) = self.file_report(rel) else {
            return format!(
                "`{}` is not among the files read (code, or a scene or page that \
                 names code). Give the path from the project folder.",
                rel.trim().trim_start_matches("./")
            );
        };
        let mut out = format!("{}\n", self.files[report.file].rel);
        if report.defines.is_empty() {
            out.push_str("\nDefines nothing Kognit recognises.\n");
        } else {
            out.push_str(&format!("\nDefines {}:\n", report.defines.len()));
            for defined in &report.defines {
                let d = &self.defs[defined.def];
                let mut note = defined.uses_text();
                if defined.sharing > 0 {
                    note.push_str(&format!(
                        " of this name, shared with {}",
                        plural(defined.sharing as u32, "other definition")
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
        for (title, ties) in [
            ("Uses code from", &report.leans_on),
            ("Used by", &report.used_by),
        ] {
            if ties.is_empty() {
                out.push_str(&format!("\n{title}: no other file.\n"));
                continue;
            }
            out.push_str(&format!(
                "\n{title} {}:\n",
                plural(ties.len() as u32, "file")
            ));
            const MAX: usize = 30;
            for tie in ties.iter().take(MAX) {
                out.push_str(&format!("- {}: {}\n", self.files[tie.file].rel, tie.text()));
            }
            if ties.len() > MAX {
                out.push_str(&format!("(and {} more)\n", ties.len() - MAX));
            }
        }
        if !report.outside.is_empty() {
            let more = match report.outside.len().saturating_sub(MAX_NAMES_SHOWN) {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            let shown: Vec<&str> = report
                .outside
                .iter()
                .take(MAX_NAMES_SHOWN)
                .map(String::as_str)
                .collect();
            out.push_str(&format!(
                "\nAlso imports from outside the files read (packages): {}{more}.\n",
                shown.join(", ")
            ));
        }
        out.push_str(CAVEAT);
        out
    }

    /// How often `def` is used, in all the files together.
    pub fn uses_of(&self, def: &Def) -> u32 {
        (0..self.files.len()).map(|f| self.uses_in(def, f)).sum()
    }

    /// The path of file number `file`, from the project folder.
    pub fn rel(&self, file: usize) -> &str {
        &self.files[file].rel
    }

    /// Whether file number `file` is someone else's code (`vendor/`).
    pub fn is_third_party(&self, file: usize) -> bool {
        self.files[file].third_party
    }

    /// The files that are code, by number, with how many definitions
    /// each has.
    pub fn code_files(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let is_code = |(_, f): &(usize, &FileEntry)| f.comment.is_some();
        self.files
            .iter()
            .enumerate()
            .filter(is_code)
            .map(|(index, f)| (index, f.defs.len()))
    }

    /// The names that pick `def` out when asked for: `Tree::new` for a
    /// method, its bare name for what stands alone.
    pub fn asked_as(&self, def: &Def) -> String {
        // Written the way the language writes it: `Tree::new` in Rust
        // and C++, `Tree.new` elsewhere. Either is understood.
        let rel = &self.files[def.file].rel;
        let colons = [".rs", ".cpp", ".cc", ".hpp", ".h"]
            .iter()
            .any(|ext| rel.ends_with(ext));
        match def.owners.first() {
            Some(owner) if colons => format!("{owner}::{}", def.name),
            Some(owner) => format!("{owner}.{}", def.name),
            None => def.name.clone(),
        }
    }

    /// The definition called `name` on line `line` of the file `rel`,
    /// as a place in `defs`.
    pub fn def_at(&self, rel: &str, line: usize, name: &str) -> Option<usize> {
        let file = self.files.iter().position(|f| f.rel == rel)?;
        self.files[file]
            .defs
            .clone()
            .find(|&id| self.defs[id].line == line && self.defs[id].name == name)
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
        let lone_files: Vec<&str> = self
            .not_imported()
            .into_iter()
            .map(|f| self.files[f].rel.as_str())
            .filter(|rel| under.is_none_or(|u| rel.starts_with(u)))
            .collect();
        let lone_part = || {
            if lone_files.is_empty() {
                return String::new();
            }
            const MAX_FILES: usize = 60;
            let mut part = format!(
                "\nFiles nothing here imports ({}): entry points (a page, a script a \
                 command runs, a configuration file, a component a framework finds by \
                 itself) or dead files.\n",
                lone_files.len()
            );
            for rel in lone_files.iter().take(MAX_FILES) {
                part.push_str(&format!("- {rel}\n"));
            }
            if lone_files.len() > MAX_FILES {
                part.push_str(&format!("(and {} more)\n", lone_files.len() - MAX_FILES));
            }
            part
        };
        if shown.is_empty() {
            return format!(
                "Nothing looks unused: every definition's name appears somewhere else.\n{}{CAVEAT}",
                lone_part()
            );
        }
        const MAX: usize = 150;
        let mut out = format!(
            "Possibly unused: {} that nothing else names (between JavaScript modules: \
             that no file imports and uses).\n{}",
            plural(shown.len() as u32, "definition"),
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
             names an engine calls (GDScript's `_ready`, Python's `__init__`, Unity's \
             `Update`), a test runner's set-up and hooks (`setUp`, `pytest_…`, Go's \
             benchmarks), Django's hooks (`get_queryset`, `clean_<field>`, `Meta`), the \
             lifecycle methods of web components, React, Vue, Angular and Lit, third-party \
             code (`vendor/`), and what a JavaScript file that nothing imports exports (a \
             page, a configuration file, a library's front door).\n",
        );
        out.push_str(&lone_part());
        out.push_str(CAVEAT);
        out
    }
}

/// The map last built, and what it was built from.
struct Kept {
    root: std::path::PathBuf,
    /// The files' paths, sizes and times, as one number: see
    /// [`fingerprint`].
    fingerprint: u64,
    map: Arc<CodeMap>,
}

/// How many projects' maps are kept: the one that is open. (A map holds
/// the text of every file it read, so an old folder's is let go. The
/// tests run side by side on many folders and must not push each other's
/// out, so there the number is large.)
const KEEP: usize = if cfg!(test) { 64 } else { 1 };

/// The kept maps. A `Mutex` because the agent's tool and the pane ask
/// from different threads; it is held while a map is built, so two that
/// ask at once get the same one and not two.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// The code map of the project in `root`: the one kept from last time if
/// no file has changed since, else a new one (which is then kept). An
/// `Arc` is a shared pointer: every caller holds the same map, and it
/// lives until the last of them lets go.
pub fn shared(root: &Path) -> Arc<CodeMap> {
    let paths = project_files(root);
    let print = fingerprint(&paths);
    // A thread that panicked while holding the lock leaves it "poisoned";
    // what it guards is still a whole value, so carry on with it.
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kept.iter().find(|k| k.root == root) {
        if k.fingerprint == print {
            return Arc::clone(&k.map);
        }
    }
    let map = Arc::new(CodeMap::build_from(root, paths));
    // In place of this folder's old one, and of the oldest if that makes
    // too many.
    kept.retain(|k| k.root != root);
    kept.push(Kept {
        root: root.to_path_buf(),
        fingerprint: print,
        map: Arc::clone(&map),
    });
    if kept.len() > KEEP {
        kept.remove(0);
    }
    map
}

/// One number that changes when any of `paths` is added, removed, resized
/// or written: a hash of each file's path, size and modification time.
/// Far cheaper than reading the files, and enough to know a kept map is
/// still true.
fn fingerprint(paths: &[std::path::PathBuf]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for path in paths {
        path.hash(&mut hasher);
        if let Ok(meta) = std::fs::metadata(path) {
            meta.len().hash(&mut hasher);
            meta.modified().ok().hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// How many line numbers a file's row lists at most, in the text for the
/// agent; and how many a report keeps, for the pane to show.
const MAX_LINES_SHOWN: usize = 12;
const MAX_LINES_KEPT: usize = 400;

/// How many imported names a file's row lists at most.
const MAX_NAMES_SHOWN: usize = 12;

/// Folders that hold someone else's code inside a project. Only names
/// that mean nothing else: `lib` and `addons` are often the project's own.
const THIRD_PARTY_FOLDERS: [&str; 6] = [
    "vendor",
    "vendors",
    "node_modules",
    "third_party",
    "third-party",
    "bower_components",
];

/// Whether the file at `rel` is inside a folder called `folder`, at any
/// depth.
fn in_folder(rel: &str, folder: &str) -> bool {
    // All the parts but the last, which is the file's own name.
    let mut parts: Vec<&str> = rel.split('/').collect();
    parts.pop();
    parts.contains(&folder)
}

/// Whether a file is someone else's code kept inside the project.
fn is_third_party(rel: &str) -> bool {
    THIRD_PARTY_FOLDERS
        .iter()
        .any(|folder| in_folder(rel, folder))
}

/// Whether a file is one no other file is expected to import: a test
/// (`tests/`, `test_x.py`, `x.test.ts`), a Python package's own files,
/// a TypeScript declaration file.
fn is_left_out(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    ["test", "tests", "__tests__", "spec", "__mocks__"]
        .iter()
        .any(|folder| in_folder(rel, folder))
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with(".d.ts")
        || name == "__init__.py"
        || name == "__main__.py"
        || name == "conftest.py"
}

/// Whether a file is JavaScript or TypeScript.
fn is_script(rel: &str) -> bool {
    ["js", "mjs", "cjs", "ts", "tsx", "jsx", "mts", "cts"]
        .iter()
        .any(|ext| rel.ends_with(&format!(".{ext}")))
}

/// How far a line is indented, in columns (a tab counts as four).
fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Whether a line's indentation says where a block ends. Blank lines,
/// comments, and lines that only close or carry on what is above them
/// (`}`, `) -> u32 {`, `where`, a `#` directive) do not.
fn counts_for_indentation(line: &str, comment: Option<&str>) -> bool {
    let text = line.trim_start();
    if text.is_empty() || comment.is_some_and(|marker| text.starts_with(marker)) {
        return false;
    }
    !(text.starts_with(['}', ')', ']', '{', '#', '*'])
        || text.starts_with("/*")
        || text.starts_with("where")
        || text.starts_with("end"))
}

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
    // Where this file's definitions start in the list.
    let first = defs.len();
    let is_gdscript = file.rel.ends_with(".gd");
    let is_go = file.rel.ends_with(".go");
    let generated = is_generated(&file.rel);
    // JavaScript and TypeScript, and whether this file is a module: one
    // with `import` or `export` statements.
    let is_script = is_script(&file.rel);
    let module = file.as_module();
    // The types and classes the row being read is nested in, outermost
    // first: (depth, name, and why its methods are reached without being
    // named, if they are: `impl Trait for Type`, a TypeScript interface).
    // A row belongs to the last one that is shallower than it.
    let mut nest: Vec<(usize, String, Option<&'static str>)> = Vec::new();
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
                let through_trait = rest
                    .contains(" for ")
                    .then_some("a trait method, called through the trait");
                nest.push((item.depth, name, through_trait));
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
            // `module.exports = (…) => {`: the file's own function, which
            // a file that `require`s it calls by the name it gives it.
            Some(("module", "exports")) if is_script => (None, "exports"),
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
        let through_owner = nest.last().and_then(|(_, _, why)| *why);
        let owner = nest.last().map(|(_, name, _)| name.clone());
        let reached_by = if file.third_party {
            Some("third-party code")
        } else if file.rel.ends_with(".d.ts") {
            // It describes code for whoever uses it; nothing calls it.
            Some("declared in a type declaration file")
        } else if generated {
            // A form designer's or a resource tool's output: its own
            // callers are written by the same tool, or by the compiler.
            Some("generated code")
        } else if matches!(keyword, "mod" | "namespace") {
            Some("a module")
        } else if is_test {
            Some("a test, run by the test runner")
        } else if for_tests_only {
            Some("built only for tests")
        } else if through_owner.is_some() {
            through_owner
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
        } else if let Some(why) = crate::called_for_you::reason(&crate::called_for_you::Spot {
            rel: &file.rel,
            text: &file.text,
            keyword,
            name,
            in_class: item.depth > 0,
        }) {
            // A name a framework, an engine or a test runner calls for you.
            Some(why)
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
            // At the top of a module: other files get it by importing it.
            in_module: module.is_some() && item.depth == 0 && qualifier.is_none(),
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
            // A TypeScript interface only describes: what it lists is
            // written, and called, on whatever implements it.
            let described = (is_script && keyword == "interface")
                .then_some("an interface's member, implemented elsewhere");
            nest.push((item.depth, name.to_owned(), described));
        }
    }
    // The variables a module exports (`export const state = …`) are part
    // of what other files take from it, so they are mapped too. One that
    // holds a function is listed already.
    for value in module.iter().flat_map(|m| &m.values) {
        if defs[first..].iter().any(|d| d.line == value.line) {
            continue;
        }
        defs.push(Def {
            file: index,
            line: value.line,
            depth: 0,
            keyword: value.keyword.to_owned(),
            name: value.name.clone(),
            reached_by: file.third_party.then_some("third-party code"),
            owners: Vec::new(),
            form: Form::Value,
            in_module: true,
        });
    }
    // Back into line order, which the rest relies on.
    defs[first..].sort_by_key(|d| d.line);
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
pub fn project_files(root: &Path) -> Vec<std::path::PathBuf> {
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
            // After a `.`, but not after JavaScript's spread `...`:
            // `...lines(x)` is a call of `lines`, not a method.
            let spread = start >= 3 && &bytes[start - 3..start] == b"...";
            let dotted = start > 0 && bytes[start - 1] == b'.' && !spread;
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
/// Lines inside a JavaScript `import` or `export { … }` list are left
/// out: a name written there is brought in or handed on, not used.
/// A name on its own definition line is left out too, once: `fn load(`
/// reads like a call of `load`, and is not one. `own` is the file's
/// definitions.
fn count_words(file: &FileEntry, names: &HashSet<&str>, own: &[Def]) -> HashMap<String, Count> {
    let mut counts: HashMap<String, Count> = HashMap::new();
    // The lines that define something, and which of the definitions
    // (by place in `own`) have had their name passed over already.
    let defining: HashSet<usize> = own.iter().map(|d| d.line).collect();
    let mut passed: HashSet<usize> = HashSet::new();
    each_word(&file.text, file.comment, |word, line, dotted, follow| {
        let listed = file.module.as_ref().is_some_and(|m| m.lists_names_at(line));
        if !names.contains(word) || listed {
            return;
        }
        if defining.contains(&line) {
            let defined_here = |d: &Def| d.line == line && d.name == word;
            if let Some(which) = own.iter().position(defined_here) {
                // `insert` says whether it was new: only the first time.
                if passed.insert(which) {
                    return;
                }
            }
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

/// The lines of `file` where `name` is written in a way `is_use` accepts
/// (it is told whether the name follows a `.`, and what follows it), each
/// once (and, as in `count_words`, not in a list of imported names).
fn lines_with(file: &FileEntry, name: &str, is_use: impl Fn(bool, Follow) -> bool) -> Vec<usize> {
    let mut lines = Vec::new();
    each_word(&file.text, file.comment, |word, line, dotted, follow| {
        let listed = file.module.as_ref().is_some_and(|m| m.lists_names_at(line));
        if word == name && !listed && is_use(dotted, follow) && lines.last() != Some(&line) {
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
        assert!(shout.contains("written without a call"), "{shout}");
        assert!(shout.contains("- src/main.rs: 8"), "{shout}");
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
    fn names_a_framework_or_test_runner_calls_are_not_suspects() {
        let views = "from django.views.generic import ListView\n\nclass Shop(ListView):\n    def get_queryset(self):\n        return []\n\n    def tidy(self):\n        pass\n\n    class Meta:\n        ordering = []\n";
        let tests = "import unittest\n\nclass TestShop(unittest.TestCase):\n    def setUp(self):\n        pass\n\n    def test_open(self):\n        pass\n";
        let unity = "using UnityEngine;\n\npublic class Player : MonoBehaviour\n{\n    void Update()\n    {\n    }\n\n    void Jump()\n    {\n    }\n}\n";
        let bench = "package sort\n\nfunc BenchmarkSort(b *testing.B) {\n}\n\nfunc helper() {\n}\n";
        let map = CodeMap::of(&[
            ("shop/views.py", views),
            ("shop/test_shop.py", tests),
            ("Assets/Player.cs", unity),
            ("sort/sort_test.go", bench),
        ]);
        let suspects: Vec<&str> = map
            .possibly_unused()
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        // Only the project's own unused names; `Shop` and `Player` are
        // classes nothing names, as before.
        assert_eq!(suspects, ["Shop", "tidy", "Player", "Jump", "helper"]);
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

    /// A small project of JavaScript modules: a store, an app that
    /// imports from it, a folder whose `index.js` hands a class on, a
    /// page nothing imports, an old-style script, and a vendored library.
    fn modules() -> CodeMap {
        let store = "\
export let state = { n: 0 };
export function saveState() {}
export function clearAll() {}
export const byId = (list, id) => list.find((x) => x.id === id);
function hidden() {}
function helper() { return 1; }
export function total() { return helper() + state.n; }
export function leftBehind() {}
export default function boot() {}
";
        let app = "\
import boot, { state, saveState as save, byId, leftBehind } from './store.js';
import * as covers from './covers.js';
import { Button } from './ui';
import './setup.js';
import { html } from 'lit';

function hidden() { return 2; }
function start() {
  const inner = () => {
    save();
  };
  inner();
  save();
  hidden();
  covers.fetchCover(byId(state.list, 1));
  document.addEventListener('click', onClick);
  new Button();
  boot();
}
function onClick() {}
start();
";
        let covers = "\
export function fetchCover(x) { return x; }
export function unusedCover() {}
";
        let button = "\
export default class Button {}
export function size() {}
";
        let index = "export { default as Button } from './button.js';\n";
        let page = "\
import { total } from './store.js';
export function render() { return total(); }
";
        // No imports: it cannot reach the store's `saveState`.
        let other = "function old() { saveState(); clearAll(); }\nold();\n";
        CodeMap::of(&[
            ("js/store.js", store),
            ("js/app.js", app),
            ("js/covers.js", covers),
            ("js/ui/button.js", button),
            ("js/ui/index.js", index),
            ("js/setup.js", "console.log('ready');\n"),
            ("js/page.js", page),
            ("js/other.js", other),
            ("vendor/lib/tool.js", "export function vendored() {}\n"),
            (
                "index.html",
                "<script type=\"module\" src=\"js/app.js\"></script>\n",
            ),
        ])
    }

    #[test]
    fn between_javascript_modules_a_use_needs_an_import() {
        let map = modules();
        // Called under the name the import gave it, and not credited with
        // the old-style script's call of some other `saveState`.
        let save = map.about_name("saveState");
        assert!(save.contains("2 calls in 1 file:"), "{save}");
        assert!(
            save.contains("- js/app.js: 2 (in inner: 10; in start: 13)"),
            "{save}"
        );
        assert!(!save.contains("other.js"), "{save}");
        // An exported variable is mapped: here and where it is imported.
        let state = map.about_name("state");
        assert!(
            state.contains("let state is defined at js/store.js:1"),
            "{state}"
        );
        assert!(state.contains("2 uses in 2 files:"), "{state}");
        // An arrow function's own line is not a call of it.
        assert!(map.about_name("byId").contains("1 call in 1 file:"));
        // Through a name for the whole file, through the default export,
        // and through a folder's `index.js` that only hands it on.
        let fetch = map.about_name("fetchCover");
        assert!(fetch.contains("- js/app.js: 1 (in start: 15)"), "{fetch}");
        assert!(map
            .about_name("boot")
            .contains("- js/app.js: 1 (in start: 18)"));
        let button = map.about_name("Button");
        assert!(
            button.contains("class Button is defined at js/ui/button.js:1"),
            "{button}"
        );
        assert!(button.contains("- js/app.js: 1 (in start: 17)"), "{button}");
        // Two files each have a `hidden` of their own.
        let hidden = map.about_name("hidden");
        assert!(hidden.contains("- js/app.js: 1 (in start: 14)"), "{hidden}");
        assert!(!hidden.contains("- js/store.js"), "{hidden}");
        // Code at the left edge is in no function; a function handed over
        // by name is not called, and is not lost.
        let start = map.about_name("start");
        assert!(start.contains("- js/app.js: 1 (at the top: 21)"), "{start}");
        // A function inside another is called in its own file.
        assert!(map
            .about_name("inner")
            .contains("- js/app.js: 1 (in start: 12)"));
        let click = map.about_name("onClick");
        assert!(click.contains("Not called anywhere"), "{click}");
        assert!(click.contains("- js/app.js: 16"), "{click}");
    }

    #[test]
    fn what_no_module_imports_and_uses_is_a_suspect() {
        let map = modules();
        let mut suspects: Vec<(&str, &str)> = map
            .possibly_unused()
            .iter()
            .map(|d| (map.files[d.file].rel.as_str(), d.name.as_str()))
            .collect();
        suspects.sort();
        assert_eq!(
            suspects,
            [
                // Exported, and no file takes it (the old-style script's
                // `clearAll()` is not this one).
                ("js/covers.js", "unusedCover"),
                ("js/store.js", "clearAll"),
                // Not exported, and its own file does not call it (the
                // app's `hidden()` is the app's own).
                ("js/store.js", "hidden"),
                // Imported by the app, which never uses it.
                ("js/store.js", "leftBehind"),
                ("js/ui/button.js", "size"),
            ]
        );
        // What a file nothing imports exports is for whoever loads it.
        let render = map.about_name("render");
        assert!(render.contains("an entry point"), "{render}");
        // Vendored code is mapped, and kept out of the lists.
        let summary = map.summary();
        assert!(
            summary.contains("and 1 more in 1 file of third-party code (vendor/)"),
            "{summary}"
        );
        assert!(!summary.contains("vendored"), "{summary}");
        assert!(map.about_name("vendored").contains("third-party code"));
    }

    #[test]
    fn a_module_leans_on_the_files_it_imports_from() {
        let map = modules();
        let app = map.about_file("js/app.js");
        assert!(app.contains("Uses code from 5 files:"), "{app}");
        assert!(
            app.contains(
                "- js/store.js: 5 uses (imports byId, default, leftBehind, saveState, state)"
            ),
            "{app}"
        );
        assert!(
            app.contains("- js/covers.js: 1 use (imports everything)"),
            "{app}"
        );
        // The class comes from `button.js`, by way of the folder's index.
        assert!(app.contains("- js/ui/button.js: 1 use\n"), "{app}");
        assert!(app.contains("- js/ui/index.js: imports Button\n"), "{app}");
        assert!(
            app.contains("- js/setup.js: imported for what it does when loaded"),
            "{app}"
        );
        assert!(
            app.contains("Also imports from outside the files read (packages): lit."),
            "{app}"
        );
        assert!(
            app.contains("function onClick (0 calls, but named 1 time)"),
            "{app}"
        );
        let store = map.about_file("js/store.js");
        assert!(store.contains("Used by 2 files:"), "{store}");
        assert!(
            store.contains("- js/page.js: 1 use (imports total)"),
            "{store}"
        );
        assert!(!store.contains("other.js"), "{store}");
    }

    #[test]
    fn the_kept_map_is_handed_out_until_a_file_changes() {
        let dir = std::env::temp_dir().join(format!("kognit-codemap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.rs"), "fn one() {}\n").unwrap();
        let first = shared(&dir);
        assert_eq!(first.defs.len(), 1);
        // Nothing changed: the very same map (`ptr_eq` compares the
        // pointers, not what they point at).
        assert!(Arc::ptr_eq(&first, &shared(&dir)));
        // A file grew: a new map, which is then the kept one.
        std::fs::write(dir.join("a.rs"), "fn one() {}\nfn two() {}\n").unwrap();
        let second = shared(&dir);
        assert_eq!(second.defs.len(), 2);
        assert!(Arc::ptr_eq(&second, &shared(&dir)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_is_in_the_function_whose_indentation_holds_it() {
        let rust = "\
fn outer() {
    fn inner() {
        helper();
    }
    helper();
}

fn make<T: Default>() -> T {
    T::default()
}

static READY: bool = helper();

fn helper() -> bool {
    let _n: u8 = make::<u8>();
    true
}
";
        let map = CodeMap::of(&[("src/lib.rs", rust)]);
        let helper = map.about_name("helper");
        assert!(
            helper.contains("- src/lib.rs: 3 (in inner: 3; in outer: 5; at the top: 12)"),
            "{helper}"
        );
        // A function with type parameters: its own line is not a call,
        // and the call that writes the type out is.
        let make = map.about_name("make");
        assert!(make.contains("- src/lib.rs: 1 (in helper: 15)"), "{make}");
    }

    /// CommonJS, Python and Vue, side by side.
    fn mixed() -> CodeMap {
        CodeMap::of(&[
            (
                "lib/store.js",
                "\
function load() {}
function save() {}
function unusedCjs() {}
module.exports = { load, save, unusedCjs };
",
            ),
            (
                "server.js",
                "\
const store = require('./lib/store');
const { save } = require('./lib/store');
store.load();
save();
",
            ),
            // An old-style script: it requires nothing, so its call is of
            // some other `unusedCjs`.
            ("old.js", "function old() { unusedCjs(); }\nold();\n"),
            ("app/__init__.py", ""),
            (
                "app/models.py",
                "class Note:\n    pass\n\n\ndef orphan():\n    pass\n",
            ),
            (
                "app/views.py",
                "from .models import Note\n\n\ndef show():\n    return Note()\n",
            ),
            ("main.py", "from app import views\n\nviews.show()\n"),
            ("tests/test_views.py", "from app.views import show\n"),
            ("scripts/dead.py", "import os\n"),
            (
                "lib/fmt.js",
                "export function fmt(x) { return x; }\nexport function nobody() {}\n",
            ),
            (
                "components/Card.vue",
                "\
<template>
  <p>{{ fmt(item) }}</p>
</template>
<script setup>
import { fmt } from '../lib/fmt.js'
</script>
",
            ),
            // Nuxt brings `useAuto` in unasked: no import, and still a use.
            (
                "pages/index.vue",
                "<template><Card :x=\"useAuto()\" /></template>\n",
            ),
            ("lib/auto.js", "export function useAuto() {}\n"),
        ])
    }

    #[test]
    fn commonjs_python_and_components_tie_files_by_their_imports() {
        let map = mixed();
        // `require` and `module.exports` follow the import rule.
        let load = map.about_name("load");
        assert!(load.contains("- server.js: 1"), "{load}");
        let server = map.about_file("server.js");
        assert!(
            server.contains("- lib/store.js: 2 uses (imports default, everything, save)"),
            "{server}"
        );
        let mut suspects: Vec<(&str, &str)> = map
            .possibly_unused()
            .iter()
            .map(|d| (map.files[d.file].rel.as_str(), d.name.as_str()))
            .collect();
        suspects.sort();
        assert_eq!(
            suspects,
            [
                ("app/models.py", "orphan"),
                ("lib/fmt.js", "nobody"),
                ("lib/store.js", "unusedCjs"),
            ]
        );
        // Python: `from .models import Note`, and the module `views` of
        // the package `app`. A guess that led nowhere is not a package.
        let views = map.about_file("app/views.py");
        // (In Python the import line itself counts: see `scan_python`.)
        assert!(
            views.contains("- app/models.py: 2 uses (imports Note)"),
            "{views}"
        );
        assert!(views.contains("- main.py: 1 use"), "{views}");
        assert!(!views.contains("packages"), "{views}");
        assert!(map
            .about_file("scripts/dead.py")
            .contains("(packages): os."));
        // A component's import ties it to the file it names.
        let card = map.about_file("components/Card.vue");
        assert!(
            card.contains("- lib/fmt.js: 1 use (imports fmt)"),
            "{card}"
        );
    }

    #[test]
    fn files_nothing_imports_are_listed() {
        let map = mixed();
        let lone: Vec<&str> = map
            .not_imported()
            .into_iter()
            .map(|f| map.rel(f))
            .collect();
        // Not the old-style script, the package's `__init__.py`, or a test.
        assert_eq!(
            lone,
            [
                "server.js",
                "main.py",
                "scripts/dead.py",
                "components/Card.vue",
                "pages/index.vue",
                "lib/auto.js",
            ]
        );
        let report = map.unused_report(None);
        assert!(report.contains("Files nothing here imports (6)"), "{report}");
        assert!(report.contains("- scripts/dead.py\n"), "{report}");
        let under = map.unused_report(Some("scripts"));
        assert!(under.contains("Files nothing here imports (1)"), "{under}");
        // A project with no ties of that kind has no such list.
        let loose = CodeMap::of(&[("a.py", "def a():\n    b()\n"), ("b.py", "def b():\n    a()\n")]);
        assert!(loose.not_imported().is_empty());
    }

    #[test]
    fn a_function_given_to_module_exports_is_reached_by_require() {
        let map = CodeMap::of(&[
            (
                "utils/ping.js",
                "module.exports = async (opts) => {\n  return opts;\n};\n",
            ),
            (
                "utils/flags.js",
                "const relax = (c) => ({ ...c });\nmodule.exports.relax = relax;\n",
            ),
            (
                "cmd.js",
                "\
const ping = require('./utils/ping');
const { relax } = require('./utils/flags');
const all = { ...relax(1) };
ping(all);
",
            ),
        ]);
        let ping = map.about_file("utils/ping.js");
        assert!(ping.contains("function exports (1 use)"), "{ping}");
        // A spread, `...relax(1)`, is a call of `relax`, not a method.
        assert!(map.about_name("relax").contains("- cmd.js: 1"));
        assert!(map.possibly_unused().is_empty());
    }
}
