//! `import` and `export` in JavaScript and TypeScript, Node's older
//! `require` and `module.exports` (CommonJS), the `<script>` of Vue and
//! Svelte components, and Python's `import` and `from … import`.
//!
//! A file written as a module says exactly what it takes from other files
//! (`import { load } from './store.js'`) and what it offers them
//! (`export function load`). The code map reads those statements so that,
//! between such files, a use is counted only where the name was really
//! brought in: that is a tie the text states, not one guessed from two
//! files happening to say the same word.
//!
//! This is still a reader of text, not a JavaScript parser: it knows the
//! statements as they are normally written, at the left edge of a line.
//!
//! CommonJS counts as a module only when every `module.exports` in the
//! file could be read: the import rule then hides a file's things from
//! files that do not `require` it, so an export missed would make its
//! code look unused. Python's imports, and a component's, are kept as
//! ties between files only (`is_module` stays false): Python reaches code
//! in ways text does not show (`getattr`, a framework naming a function
//! in a string), and Nuxt brings things into a component unasked.

use std::collections::HashMap;

/// One `import` statement, one `export … from`, or one `import('…')`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The file or package, as written: `./store.js`, `lit`.
    pub source: String,
    /// The names brought in: what the other file calls each, and what
    /// this file calls it (`load as fetchAll` is `("load", "fetchAll")`).
    /// The other file's default export goes by the name `default`.
    pub names: Vec<(String, String)>,
    /// Everything the other file exports, behind one name or none:
    /// `import * as store`, `export * from`, `import('./store.js')`.
    pub whole: bool,
    /// `export … from`: handed on to whoever imports this file, and not
    /// used here.
    pub reexport: bool,
    /// The project's file `source` names (its index in the code map),
    /// once the map has looked it up. `None` for a package, or a path
    /// that leads to no file that was read.
    pub target: Option<usize>,
    /// A guess that may lead nowhere, and is then forgotten rather than
    /// listed as a package: Python's `from pkg import mod` may take the
    /// file `pkg/mod.py` or only a name defined in `pkg`.
    pub optional: bool,
}

/// A variable a module exports: `export const origin = …`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    /// `const`, `let` or `var`.
    pub keyword: &'static str,
    pub name: String,
    /// 1-based.
    pub line: usize,
}

/// What one file's `import` and `export` statements say.
#[derive(Debug, Default)]
pub struct Module {
    /// Whether the file has such statements at all. One without them is
    /// an old-style script, whose functions are global: the import rule
    /// does not apply to it.
    pub is_module: bool,
    pub imports: Vec<Import>,
    /// What the file exports: the name other files ask for, and the name
    /// it has in this file. They differ in `export { a as b }` (`b`, `a`)
    /// and `export default function load` (`default`, `load`). The local
    /// name is empty for a default export with no name of its own
    /// (`export default { … }`).
    pub exports: Vec<(String, String)>,
    /// The exported variables.
    pub values: Vec<Value>,
    /// The lines (1-based, first and last) of the statements that only
    /// list names: imports, `export { a, b }`, `export default a;`. A
    /// name written there is not a use of it.
    pub lists: Vec<(usize, usize)>,
}

impl Module {
    /// Whether `line` is inside a statement that only lists names.
    pub fn lists_names_at(&self, line: usize) -> bool {
        self.lists
            .iter()
            .any(|&(first, last)| (first..=last).contains(&line))
    }

    /// The names under which this file exports its own `local`.
    pub fn exported_as<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a str> {
        self.exports
            .iter()
            .filter(move |(_, l)| l == local)
            .map(|(exported, _)| exported.as_str())
    }

    /// Whether the default export is something with no name (an object
    /// or a call written in place): its user reaches the file's functions
    /// through the one name it gave the import, `api.load()`.
    pub fn default_is_unnamed(&self) -> bool {
        self.exports
            .iter()
            .any(|(exported, local)| exported == "default" && local.is_empty())
    }
}

/// How many lines one statement may run over before the reader gives up
/// on it (a bundler's `export { … }` can list hundreds of names).
const MAX_STATEMENT_LINES: usize = 600;

/// Read the `import` and `export` statements of a JavaScript or
/// TypeScript file.
pub fn scan(text: &str) -> Module {
    let lines: Vec<&str> = text.lines().collect();
    let mut module = Module::default();
    let mut at = 0;
    while at < lines.len() {
        // These statements belong to the file itself, so they start at
        // the left edge. (That also keeps out an indented line of text in
        // a string that happens to begin with "import".)
        let used = if let Some(rest) = after_keyword(lines[at], "import") {
            import_statement(&lines, at, rest, &mut module)
        } else if let Some(rest) = after_keyword(lines[at], "export") {
            export_statement(&lines, at, rest, &mut module)
        } else {
            0
        };
        // `used` is 0 when the line was not such a statement after all.
        at += used.max(1);
    }
    dynamic_imports(text, &mut module);
    commonjs(&lines, &mut module);
    module
}

/// `line` after `word`, if the line starts with that word (and not with a
/// longer one: `importer` is not `import`).
fn after_keyword<'a>(line: &'a str, word: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(word)?;
    let next = rest.chars().next();
    let in_a_name = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    (!next.is_some_and(in_a_name)).then_some(rest)
}

/// `piece` up to a `//` comment. A `//` after a quote is left alone: it
/// is part of an address, `'https://…'`.
fn code_of(piece: &str) -> &str {
    match (piece.find("//"), piece.find(['"', '\''])) {
        (Some(comment), Some(quote)) if quote < comment => piece,
        (Some(comment), _) => &piece[..comment],
        (None, _) => piece,
    }
}

/// The text between the quote `text` starts with and the next one like it.
fn quoted(text: &str) -> Option<String> {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inside = &text[1..];
    inside.find(quote).map(|end| inside[..end].to_owned())
}

/// Whether `clause` could be the names part of an import or export list:
/// names, commas, braces, `*`, and nothing else. This is what tells a
/// real statement from a sentence that starts with the word "import".
fn is_name_list(clause: &str) -> bool {
    clause
        .chars()
        .all(|c| c.is_alphanumeric() || c.is_whitespace() || "_$,{}*".contains(c))
}

/// The names between braces: `a, b as c, type D` as `(a, a)`, `(b, c)`,
/// `(D, D)`.
fn listed_names(inside: &str) -> Vec<(String, String)> {
    inside
        .split(',')
        .map(str::trim)
        // TypeScript marks a type in the list: `{ type Point, load }`.
        .map(|item| item.strip_prefix("type ").unwrap_or(item).trim())
        .filter(|item| !item.is_empty())
        .map(|item| match item.split_once(" as ") {
            Some((theirs, ours)) => (theirs.trim().to_owned(), ours.trim().to_owned()),
            None => (item.to_owned(), item.to_owned()),
        })
        .collect()
}

/// An `import` statement starting on line `at`, whose text after the word
/// is `rest`. Returns how many lines it took, or 0 if this is not one.
fn import_statement(lines: &[&str], at: usize, rest: &str, module: &mut Module) -> usize {
    // `import('./x.js')` and `import.meta` are expressions, not this.
    if rest.trim_start().starts_with(['(', '.']) {
        return 0;
    }
    // Gather the statement up to its string: the names may be spread
    // over several lines.
    let mut clause = String::new();
    let pieces = std::iter::once(rest).chain(lines[at + 1..].iter().copied());
    for (n, piece) in pieces.take(MAX_STATEMENT_LINES).enumerate() {
        let piece = code_of(piece);
        let Some(quote) = piece.find(['"', '\'']) else {
            clause.push_str(piece);
            clause.push(' ');
            if !is_name_list(&clause) {
                return 0;
            }
            continue;
        };
        clause.push_str(&piece[..quote]);
        let Some(source) = quoted(&piece[quote..]) else {
            return 0;
        };
        let clause = clause.trim();
        // `import './setup.js'` brings in no names; anything else ends
        // with `from`.
        let names_part = if clause.is_empty() {
            ""
        } else {
            match clause.strip_suffix("from") {
                Some(names) if is_name_list(names) => names,
                _ => return 0,
            }
        };
        let (names, whole) = import_clause(names_part);
        module.imports.push(Import {
            source,
            names,
            whole,
            reexport: false,
            target: None,
            optional: false,
        });
        module.lists.push((at + 1, at + 1 + n));
        module.is_module = true;
        return n + 1;
    }
    0
}

/// The names part of an import: `Circle, { load, save as store }` or
/// `* as shapes`. Returns the names and whether the whole module is
/// taken under one name.
fn import_clause(clause: &str) -> (Vec<(String, String)>, bool) {
    let clause = clause.trim();
    // `import type { Point } from …` (TypeScript).
    let clause = clause
        .strip_prefix("type ")
        .filter(|rest| rest.trim_start().starts_with(['{', '*']) || rest.contains(','))
        .unwrap_or(clause);
    let (outside, inside) = match (clause.find('{'), clause.rfind('}')) {
        (Some(open), Some(close)) if open < close => (
            format!("{}{}", &clause[..open], &clause[close + 1..]),
            &clause[open + 1..close],
        ),
        _ => (clause.to_owned(), ""),
    };
    let mut names = listed_names(inside);
    let mut whole = false;
    for part in outside.split(',').map(str::trim) {
        if part.starts_with('*') {
            whole = true; // `* as shapes`
        } else if !part.is_empty() {
            // A bare name is the other file's default export.
            names.push(("default".to_owned(), part.to_owned()));
        }
    }
    (names, whole)
}

/// An `export` statement starting on line `at`. Returns how many lines it
/// took (never 0: a line starting with `export` is one).
fn export_statement(lines: &[&str], at: usize, rest: &str, module: &mut Module) -> usize {
    let rest = rest.trim_start();
    // `export type { Point }` (TypeScript) is a list like any other.
    let list = after_keyword(rest, "type")
        .map(str::trim_start)
        .filter(|after| after.starts_with(['{', '*']))
        .unwrap_or(rest);
    if list.starts_with(['{', '*']) {
        return export_list(lines, at, list, module).max(1);
    }
    // A declaration: `export [default] [async] function name`, `export
    // const name`, and so on.
    let (rest, is_default) = match after_keyword(rest, "default") {
        Some(after) => (after.trim_start(), true),
        None => (rest, false),
    };
    let mut rest = rest;
    for modifier in ["declare", "abstract", "async"] {
        if let Some(after) = after_keyword(rest, modifier) {
            rest = after.trim_start();
        }
    }
    const KEYWORDS: [&str; 9] = [
        "function",
        "class",
        "const",
        "let",
        "var",
        "interface",
        "type",
        "enum",
        "namespace",
    ];
    let declared = KEYWORDS
        .iter()
        .find_map(|k| after_keyword(rest, k).map(|after| (*k, after)));
    let Some((keyword, after)) = declared else {
        if is_default {
            // `export default App;` names something of this file; any
            // other expression (`{ … }`, `defineConfig(…)`) has no name.
            let word = rest.trim_end().trim_end_matches(';');
            let is_name = !word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || c == '_');
            if is_name {
                module.exports.push(("default".to_owned(), word.to_owned()));
                module.lists.push((at + 1, at + 1));
            } else {
                module.exports.push(("default".to_owned(), String::new()));
            }
            module.is_module = true;
        }
        // Anything else is not a statement this reader knows; it may be
        // a line of text in a string that starts with the word "export".
        return 1;
    };
    module.is_module = true;
    // `export const enum Colour` (TypeScript) is an enum.
    let const_enum = after_keyword(after.trim_start(), "enum");
    let after = const_enum.unwrap_or(after);
    // `function* walk`: a generator's star is not part of the name.
    let after = after.trim_start().trim_start_matches('*').trim_start();
    let end = after
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(after.len());
    // `export default class extends Base`: a class with no name.
    let name = Some(&after[..end])
        .filter(|n| *n != "extends")
        .unwrap_or("");
    let exported = if is_default { "default" } else { name };
    if name.is_empty() && !is_default {
        return 1; // `export const { a, b } = …`: not followed here
    }
    module.exports.push((exported.to_owned(), name.to_owned()));
    let variable = ["const", "let", "var"]
        .into_iter()
        // (`const enum` is a type, not a variable.)
        .find(|k| *k == keyword && const_enum.is_none());
    if let (Some(keyword), false) = (variable, name.is_empty()) {
        module.values.push(Value {
            keyword,
            name: name.to_owned(),
            line: at + 1,
        });
    }
    1
}

/// `export { a, b as c }`, with or without `from '…'`, and `export * from
/// '…'`. Returns how many lines it took, or 0 if it could not be read.
fn export_list(lines: &[&str], at: usize, rest: &str, module: &mut Module) -> usize {
    let star = rest.starts_with('*');
    let mut clause = String::new();
    let pieces = std::iter::once(rest).chain(lines[at + 1..].iter().copied());
    for (n, piece) in pieces.take(MAX_STATEMENT_LINES).enumerate() {
        let piece = code_of(piece);
        // The list ends at its `}`; `export *` has none and is one line.
        let (list_end, tail) = match piece.find('}') {
            Some(close) => (&piece[..close], &piece[close + 1..]),
            None if star => ("", piece),
            None => {
                clause.push_str(piece);
                clause.push(' ');
                if !is_name_list(&clause) {
                    return 0;
                }
                continue;
            }
        };
        clause.push_str(list_end);
        if !is_name_list(&clause) {
            return 0;
        }
        let names = listed_names(clause.trim_start_matches('{'));
        // What follows the list: `from '…'` hands another file's names on.
        let source = tail.find(['"', '\'']).and_then(|q| quoted(&tail[q..]));
        match source {
            Some(source) => module.imports.push(Import {
                source,
                names: if star { Vec::new() } else { names },
                whole: star,
                reexport: true,
                target: None,
                optional: false,
            }),
            None if star => return 0,
            None => {
                for (local, exported) in names {
                    module.exports.push((exported, local));
                }
            }
        }
        module.lists.push((at + 1, at + 1 + n));
        module.is_module = true;
        return n + 1;
    }
    0
}

/// `import('./page.js')` anywhere in the text: the file is loaded when
/// that line runs, and everything it exports comes with it.
fn dynamic_imports(text: &str, module: &mut Module) {
    let mut from = 0;
    while let Some(found) = text[from..].find("import(") {
        let at = from + found;
        from = at + "import(".len();
        // `reimport(` is some function's name.
        let before = text[..at].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.') {
            continue;
        }
        if let Some(source) = quoted(text[from..].trim_start()) {
            module.imports.push(Import {
                source,
                names: Vec::new(),
                whole: true,
                reexport: false,
                target: None,
                optional: false,
            });
        }
    }
}

// ---- CommonJS: `require` and `module.exports` ---------------------------

/// Node's `require(…)` and `module.exports`. Read on any line (a `require`
/// is often inside a function); the file becomes a module only if it uses
/// them and every `module.exports` could be read.
fn commonjs(lines: &[&str], module: &mut Module) {
    let mut used = false;
    let mut unclear = false;
    let mut at = 0;
    while at < lines.len() {
        let taken = match commonjs_statement(lines, at, module) {
            Some(Cjs::Read(n)) => {
                used = true;
                n
            }
            Some(Cjs::Unclear) => {
                unclear = true;
                1
            }
            None => {
                // `Object.assign(module.exports, …)` and the like: exports
                // this reader cannot list.
                let line = code_of(lines[at]);
                if line.contains("module.exports") || line.contains("(exports") {
                    unclear = true;
                }
                1
            }
        };
        at += taken.max(1);
    }
    if used && !unclear {
        module.is_module = true;
    }
}

/// What reading one line as CommonJS gave.
enum Cjs {
    /// A statement, this many lines long.
    Read(usize),
    /// `module.exports = …` with something this reader cannot list.
    Unclear,
}

/// A name, as JavaScript writes one: letters, digits, `_`, `$`.
fn js_name(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(text.len());
    &text[..end]
}

/// `require('x')` at the start of `text`: the path, and what follows
/// the closing bracket.
fn require_call(text: &str) -> Option<(String, &str)> {
    let inner = text
        .strip_prefix("require")?
        .trim_start()
        .strip_prefix('(')?
        .trim_start();
    let source = quoted(inner)?;
    // Past the two quotes and the path.
    let after = inner[source.len() + 2..].trim_start().strip_prefix(')')?;
    Some((source, after))
}

/// From `rest` (which starts with `{`) and the lines after line `at`:
/// what is between that brace and its partner, what follows the partner
/// on its line, and how many lines it took.
fn braced(lines: &[&str], at: usize, rest: &str) -> Option<(String, String, usize)> {
    let mut inside = String::new();
    let mut depth = 0usize;
    let pieces = std::iter::once(rest).chain(lines[at + 1..].iter().copied());
    for (n, piece) in pieces.take(MAX_STATEMENT_LINES).enumerate() {
        let piece = code_of(piece);
        for (i, c) in piece.char_indices() {
            match c {
                '{' => {
                    depth += 1;
                    if depth == 1 {
                        continue; // the opening brace itself
                    }
                }
                '}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some((inside, piece[i + 1..].to_owned(), n + 1));
                    }
                }
                _ => {}
            }
            if depth >= 1 {
                inside.push(c);
            }
        }
        inside.push('\n');
    }
    None
}

/// `text` split at the commas that are not inside brackets of its own.
fn top_level_items(text: &str) -> Vec<String> {
    let mut items = vec![String::new()];
    let mut depth = 0i32;
    for c in text.chars() {
        match c {
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                items.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = items.last_mut() {
            last.push(c);
        }
    }
    items
        .into_iter()
        .map(|i| i.trim().to_owned())
        .filter(|i| !i.is_empty())
        .collect()
}

/// Every `require('x')` in `text`, each as an import of the whole file
/// (no name for it is written where it is). Whether there was one.
fn requires_in(text: &str, module: &mut Module) -> bool {
    let mut found = false;
    for (i, _) in text.match_indices("require") {
        let before = text[..i].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.') {
            continue; // `myrequire(…)`, `this.require(…)`
        }
        if let Some((source, _)) = require_call(&text[i..]) {
            module.imports.push(Import {
                source,
                names: Vec::new(),
                whole: true,
                reexport: false,
                target: None,
                optional: false,
            });
            found = true;
        }
    }
    found
}

fn commonjs_statement(lines: &[&str], at: usize, module: &mut Module) -> Option<Cjs> {
    let line = code_of(lines[at]).trim();
    // `const store = require('./store')`, `const { load } = require(…)`,
    // and TypeScript's `import store = require('./store')`.
    let declared = ["const", "let", "var", "import"]
        .iter()
        .find_map(|k| after_keyword(line, k))
        .map(str::trim_start);
    if let Some(rest) = declared {
        if !rest.contains("require") && !rest.starts_with('{') {
            return None;
        }
        let (pattern, tail, taken) = if rest.starts_with('{') {
            let (inside, tail, taken) = braced(lines, at, rest)?;
            (Some(inside), tail, taken)
        } else {
            let name = js_name(rest);
            (None, rest[name.len()..].to_owned(), 1)
        };
        let value = tail.trim_start().strip_prefix('=')?.trim_start();
        let (source, after) = require_call(value)?;
        let (names, whole) = match pattern {
            // `{ load, save: store, ...rest }`
            Some(inside) => {
                let mut whole = false;
                let mut names = Vec::new();
                for item in top_level_items(&inside) {
                    if item.starts_with("...") {
                        whole = true;
                        continue;
                    }
                    // `load = fallback` gives a default; the name is `load`.
                    let item = item.split('=').next().unwrap_or("").trim();
                    let (theirs, ours) = match item.split_once(':') {
                        Some((t, o)) => (t.trim(), o.trim()),
                        None => (item, item),
                    };
                    if !theirs.is_empty() && js_name(ours) == ours {
                        names.push((theirs.to_owned(), ours.to_owned()));
                    }
                }
                (names, whole)
            }
            None => {
                let name = js_name(rest).to_owned();
                match after.strip_prefix('.').map(js_name) {
                    // `const load = require('./store').load`
                    Some(prop) if !prop.is_empty() => (vec![(prop.to_owned(), name)], false),
                    // The whole of what the file exports, under one name:
                    // its default (a function, a class) or an object of
                    // its functions, reached as `store.load()`.
                    _ => (vec![("default".to_owned(), name)], true),
                }
            }
        };
        module.imports.push(Import {
            source,
            names,
            whole,
            reexport: false,
            target: None,
            optional: false,
        });
        module.lists.push((at + 1, at + taken));
        return Some(Cjs::Read(taken));
    }
    // `require('./setup')` for what it does when loaded, or a `require`
    // inside other code: `app.use(require('./routes'))`. (`module.exports`
    // lines are read below.)
    if !line.starts_with("module.exports") && requires_in(line, module) {
        return Some(Cjs::Read(1));
    }
    // `module.exports.load = …` and `exports.load = …`
    let one = line
        .strip_prefix("module.exports.")
        .or_else(|| line.strip_prefix("exports."));
    if let Some(rest) = one {
        let name = js_name(rest);
        let value = rest[name.len()..].trim_start().strip_prefix('=')?;
        if value.starts_with('=') || name.is_empty() {
            return None; // `==`: a comparison
        }
        let value = value.trim().trim_end_matches(';').trim();
        requires_in(value, module); // `exports.db = require('./db')`
        // `exports.load = load` names this file's `load`; anything else
        // (`= function () {…}`) defines it right there.
        let local = if !value.is_empty() && js_name(value) == value {
            module.lists.push((at + 1, at + 1));
            value
        } else {
            name
        };
        module.exports.push((name.to_owned(), local.to_owned()));
        return Some(Cjs::Read(1));
    }
    let rest = line.strip_prefix("module.exports")?.trim_start();
    let value = rest.strip_prefix('=')?;
    if value.starts_with('=') {
        return None;
    }
    let value = value.trim_start();
    if value.starts_with('{') {
        // `module.exports = { load, save: store, check() { … } }`
        let (inside, _, taken) = braced(lines, at, value)?;
        requires_in(&inside, module); // `{ db: require('./db') }`
        let mut only_names = true;
        for item in top_level_items(&inside) {
            if item.starts_with("...") {
                return Some(Cjs::Unclear); // another object's things, unlisted
            }
            let mut item = item.as_str();
            for word in ["async", "get", "set", "static"] {
                if let Some(after) = after_keyword(item, word) {
                    item = after.trim_start();
                }
            }
            let item = item.trim_start_matches('*').trim_start();
            let key = match quoted(item) {
                Some(k) => k,
                None => js_name(item).to_owned(),
            };
            if key.is_empty() {
                return Some(Cjs::Unclear);
            }
            let after_key = item[item.find(&key).unwrap_or(0) + key.len()..].trim_start();
            let after_key = after_key.trim_start_matches(['"', '\'']).trim_start();
            let local = match after_key.strip_prefix(':').map(str::trim) {
                Some(v) if !v.is_empty() && js_name(v) == v => v.to_owned(),
                Some(_) => {
                    only_names = false;
                    key.clone()
                }
                None if after_key.is_empty() => key.clone(), // shorthand
                None => {
                    only_names = false; // a method with its body
                    key.clone()
                }
            };
            module.exports.push((key, local));
        }
        // What `require` returns is the object itself, with no name.
        module.exports.push(("default".to_owned(), String::new()));
        // A list of names only: none of them is a use here. (With bodies
        // in it, the lines hold real code and stay counted.)
        if only_names {
            module.lists.push((at + 1, at + taken));
        }
        return Some(Cjs::Read(taken));
    }
    // `module.exports = require('./other')`: hands that file on.
    if let Some((source, _)) = require_call(value) {
        module.imports.push(Import {
            source,
            names: Vec::new(),
            whole: true,
            reexport: true,
            target: None,
            optional: false,
        });
        return Some(Cjs::Read(1));
    }
    let mut decl = value;
    if let Some(after) = after_keyword(decl, "async") {
        decl = after.trim_start();
    }
    for keyword in ["function", "class"] {
        if let Some(after) = after_keyword(decl, keyword) {
            // `module.exports = function load(…)`: named or not. With no
            // name, the Outline lists it as `exports`, so that is its name.
            let name = js_name(after.trim_start().trim_start_matches('*').trim_start());
            let name = if name.is_empty() { "exports" } else { name };
            module.exports.push(("default".to_owned(), name.to_owned()));
            return Some(Cjs::Read(1));
        }
    }
    let word = value.trim_end().trim_end_matches(';');
    if !word.is_empty() && js_name(word) == word {
        // `module.exports = load;`
        module.exports.push(("default".to_owned(), word.to_owned()));
        module.lists.push((at + 1, at + 1));
        return Some(Cjs::Read(1));
    }
    if value.starts_with('(') || value.contains("=>") {
        // An arrow function: no name of its own. The Outline lists it as
        // `exports`, so that is the name it is found by.
        module.exports.push(("default".to_owned(), "exports".to_owned()));
        return Some(Cjs::Read(1));
    }
    Some(Cjs::Unclear) // `= makeRouter(…)`: what it holds is not written here
}

// ---- Vue and Svelte -------------------------------------------------------

/// A component's `<script>` blocks, with every other line left empty, so
/// line numbers stay those of the file. Its lines are taken from their
/// left edge (Svelte's are usually indented) for the import reader.
pub fn script_part(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if !inside && lower.starts_with("<script") {
            inside = !lower.contains("</script");
        } else if inside && lower.starts_with("</script") {
            inside = false;
        } else if inside {
            out.push_str(trimmed);
        }
        out.push('\n');
    }
    out
}

// ---- Python ---------------------------------------------------------------

/// `line` up to a `#` comment (one after a quote is left alone).
fn python_code(line: &str) -> &str {
    match (line.find('#'), line.find(['"', '\''])) {
        (Some(comment), Some(quote)) if quote < comment => line,
        (Some(comment), _) => &line[..comment],
        (None, _) => line,
    }
}

/// `a.b.c`, `.`, `..models`: a module path as Python writes one.
fn is_dotted(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
}

/// Read a Python file's `import` and `from … import` statements. They
/// tie files together; the import rule is not applied (see the top).
pub fn scan_python(text: &str) -> Module {
    let lines: Vec<&str> = text.lines().collect();
    let mut module = Module::default();
    let mut at = 0;
    while at < lines.len() {
        at += python_statement(&lines, at, &mut module).max(1);
    }
    module
}

/// The statement starting on line `at`, gathered over the lines a `(`
/// or a closing `\` carries it to. Returns it and how many lines it took.
fn python_lines(lines: &[&str], at: usize) -> (String, usize) {
    let mut text = String::new();
    let mut open = 0i32;
    for (n, line) in lines[at..].iter().take(MAX_STATEMENT_LINES).enumerate() {
        let code = python_code(line).trim();
        open += code.matches('(').count() as i32 - code.matches(')').count() as i32;
        let (code, more) = match code.strip_suffix('\\') {
            Some(c) => (c, true),
            None => (code, open > 0),
        };
        text.push_str(code);
        text.push(' ');
        if !more {
            return (text, n + 1);
        }
    }
    (text, 1)
}

fn python_statement(lines: &[&str], at: usize, module: &mut Module) -> usize {
    let first = python_code(lines[at]).trim_start();
    let is_import = after_keyword(first, "import").is_some();
    let is_from = after_keyword(first, "from").is_some();
    if !is_import && !is_from {
        return 0;
    }
    let (text, taken) = python_lines(lines, at);
    let text = text.trim();
    let add = |module: &mut Module, source: String, names, whole, optional| {
        module.imports.push(Import {
            source,
            names,
            whole,
            reexport: false,
            target: None,
            optional,
        });
    };
    if let Some(rest) = after_keyword(text, "import") {
        // `import os, app.models as m`
        let mut read = Vec::new();
        for part in rest.split(',') {
            let path = part.split(" as ").next().unwrap_or("").trim();
            if !is_dotted(path) {
                return 0; // a sentence, not a statement
            }
            read.push(path.to_owned());
        }
        for path in read {
            add(module, path, Vec::new(), true, false);
        }
    } else if let Some(rest) = after_keyword(text, "from") {
        // `from .models import (Note, Tag as Label)`
        let Some((source, names)) = rest.split_once(" import ") else {
            return 0;
        };
        let source = source.trim();
        if !is_dotted(source) {
            return 0;
        }
        let names = names.trim().trim_start_matches('(').trim_end_matches(')');
        if names.trim() == "*" {
            add(module, source.to_owned(), Vec::new(), true, false);
        } else {
            let mut listed = Vec::new();
            for item in names.split(',').map(str::trim).filter(|i| !i.is_empty()) {
                let (theirs, ours) = match item.split_once(" as ") {
                    Some((t, o)) => (t.trim(), o.trim()),
                    None => (item, item),
                };
                if !is_dotted(theirs) || !is_dotted(ours) {
                    return 0;
                }
                listed.push((theirs.to_owned(), ours.to_owned()));
            }
            // Each name may be a module of its own: `from app import
            // models` is the file `app/models.py`, if there is one.
            for (theirs, _) in &listed {
                let joined = if source.chars().all(|c| c == '.') {
                    format!("{source}{theirs}")
                } else {
                    format!("{source}.{theirs}")
                };
                add(module, joined, Vec::new(), true, true);
            }
            add(module, source.to_owned(), listed, false, false);
        }
    }
    // The lines are not marked as lists of names (as JavaScript's are):
    // a Python module hands on what it imports to whoever imports it
    // (a package's `__init__.py` is often only that), so a name imported
    // there still counts as named.
    taken
}

/// The project's file a Python import names: `app.models` as
/// `app/models.py` or `app/models/__init__.py`, from the project folder,
/// a `src` folder, or beside the importing file; `.models` and `..` from
/// the importing file's package.
pub fn resolve_python(from: &str, source: &str, files: &HashMap<&str, usize>) -> Option<usize> {
    let dots = source.chars().take_while(|c| *c == '.').count();
    let path = source[dots..].replace('.', "/");
    let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
    let bases: Vec<String> = if dots > 0 {
        // One dot is the file's own package; each more is one up.
        let mut base = folder.to_owned();
        for _ in 1..dots {
            base = base.rsplit_once('/').map_or(String::new(), |(up, _)| up.to_owned());
        }
        vec![base]
    } else {
        vec![String::new(), "src".to_owned(), folder.to_owned()]
    };
    for base in bases {
        let joined = format!("{base}/{path}");
        let Some(joined) = tidy(&joined) else {
            continue;
        };
        let tries = if path.is_empty() {
            vec![format!("{joined}/__init__.py")]
        } else {
            vec![format!("{joined}.py"), format!("{joined}/__init__.py")]
        };
        for t in tries {
            let t = tidy(&t).unwrap_or(t);
            if let Some(&index) = files.get(t.as_str()) {
                return Some(index);
            }
        }
    }
    None
}

/// The endings a module's file may have, where the import leaves it off.
const ENDINGS: [&str; 11] = [
    ".js", ".ts", ".tsx", ".jsx", ".mjs", ".cjs", ".mts", ".cts", ".vue", ".svelte", ".d.ts",
];

/// The project's file that `source`, written in the file `from`, names:
/// its index in `files` (path inside the project → index). `None` for a
/// package (`lit`) and for a path that leads to no file that was read.
pub fn resolve(from: &str, source: &str, files: &HashMap<&str, usize>) -> Option<usize> {
    // `./icon.svg?raw`: the part after `?` is for the bundler.
    let source = source.split(['?', '#']).next().unwrap_or(source);
    // Where the path starts from. `./` and `../` are beside the importing
    // file. `@/` and `~/` are what bundlers are usually set up to read as
    // the `src` folder; a bare path may be meant from `src` or from the
    // project folder too (it is tried, and only counts if a file is there).
    let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
    let bases: Vec<String> = if source.starts_with("./") || source.starts_with("../") {
        vec![format!("{folder}/{source}")]
    } else if let Some(rest) = source.strip_prefix('/') {
        vec![rest.to_owned()]
    } else {
        let rest = source
            .strip_prefix("@/")
            .or_else(|| source.strip_prefix("~/"))
            .unwrap_or(source);
        vec![format!("src/{rest}"), rest.to_owned()]
    };
    for base in bases {
        let Some(path) = tidy(&base) else {
            continue;
        };
        let mut tries = vec![path.clone()];
        // TypeScript is imported under the name it will have once built:
        // `./shapes.js` for `shapes.ts`.
        for (written, real) in [(".js", ".ts"), (".js", ".tsx"), (".mjs", ".mts")] {
            if let Some(stem) = path.strip_suffix(written) {
                tries.push(format!("{stem}{real}"));
            }
        }
        tries.extend(ENDINGS.iter().map(|end| format!("{path}{end}")));
        tries.extend(ENDINGS.iter().map(|end| format!("{path}/index{end}")));
        if let Some(&index) = tries.iter().find_map(|t| files.get(t.as_str())) {
            return Some(index);
        }
    }
    None
}

/// `js/ui/../store.js` as `js/store.js`. `None` if the path climbs out of
/// the project.
fn tidy(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(theirs, ours)` pairs, written briefly.
    fn pairs(names: &[(&str, &str)]) -> Vec<(String, String)> {
        names
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn imports_are_read_in_their_usual_forms() {
        let module = scan(
            "\
import { state, saveState as save } from './store.js';
import Circle, { type Point } from \"./shapes\";
import * as covers from './covers.js'
import './setup.js';
import {
  uid,   // makes an id
  byId,
} from '../lib/ids.js';
import type { Shape } from './shapes';
",
        );
        assert!(module.is_module);
        // Each import as (source, names, whether it takes the whole file).
        type Read<'a> = (&'a str, Vec<(String, String)>, bool);
        let got: Vec<Read> = module
            .imports
            .iter()
            .map(|i| (i.source.as_str(), i.names.clone(), i.whole))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "./store.js",
                    pairs(&[("state", "state"), ("saveState", "save")]),
                    false
                ),
                (
                    "./shapes",
                    pairs(&[("Point", "Point"), ("default", "Circle")]),
                    false
                ),
                ("./covers.js", vec![], true),
                ("./setup.js", vec![], false),
                (
                    "../lib/ids.js",
                    pairs(&[("uid", "uid"), ("byId", "byId")]),
                    false
                ),
                ("./shapes", pairs(&[("Shape", "Shape")]), false),
            ]
        );
        // The statement over four lines is one list of names.
        assert!(module.lists.contains(&(5, 8)));
        assert!(module.lists_names_at(6));
        assert!(!module.lists_names_at(10));
    }

    #[test]
    fn exports_are_read_in_their_usual_forms() {
        let module = scan(
            "\
export function load() {}
export async function save() {}
export function* walk() {}
export default class Circle {}
export const origin = { x: 0 };
export let state = defaultState();
export const double = (n) => n * 2;
export interface Shape {}
export type Point = { x: number };
function hidden() {}
export { hidden as shown, load as default2 };
export * from './more.js';
export { default as Button, size } from './button.js';
",
        );
        let exported: Vec<(&str, &str)> = module
            .exports
            .iter()
            .map(|(e, l)| (e.as_str(), l.as_str()))
            .collect();
        assert_eq!(
            exported,
            vec![
                ("load", "load"),
                ("save", "save"),
                ("walk", "walk"),
                ("default", "Circle"),
                ("origin", "origin"),
                ("state", "state"),
                ("double", "double"),
                ("Shape", "Shape"),
                ("Point", "Point"),
                ("shown", "hidden"),
                ("default2", "load"),
            ]
        );
        let values: Vec<(&str, &str, usize)> = module
            .values
            .iter()
            .map(|v| (v.keyword, v.name.as_str(), v.line))
            .collect();
        assert_eq!(
            values,
            vec![
                ("const", "origin", 5),
                ("let", "state", 6),
                ("const", "double", 7)
            ]
        );
        // The two `export … from` lines hand other files' names on.
        let passed: Vec<(&str, bool, usize)> = module
            .imports
            .iter()
            .map(|i| (i.source.as_str(), i.whole, i.names.len()))
            .collect();
        assert_eq!(
            passed,
            vec![("./more.js", true, 0), ("./button.js", false, 2)]
        );
        assert!(module.imports.iter().all(|i| i.reexport));
        assert_eq!(module.exported_as("hidden").collect::<Vec<_>>(), ["shown"]);
    }

    #[test]
    fn a_default_export_has_a_name_or_none() {
        let named = scan("function App() {}\nexport default App;\n");
        assert_eq!(named.exports, pairs(&[("default", "App")]));
        assert!(named.lists_names_at(2));
        assert!(!named.default_is_unnamed());
        let unnamed = scan("function load() {}\nexport default { load };\n");
        assert!(unnamed.default_is_unnamed());
        // The object is written out: `load` in it is a real mention.
        assert!(!unnamed.lists_names_at(2));
    }

    #[test]
    fn text_that_only_looks_like_an_import_is_left_alone() {
        let module = scan(
            "\
const help = `
import your data from the old app, then press \"Go\"
`;
importFile.click();
const page = await import('./page.js');
const url = import.meta.url;
  import { indented } from './inside-a-string.js';
",
        );
        assert!(!module.is_module);
        // Only the `import(…)` call was taken, as the whole file.
        assert_eq!(module.imports.len(), 1);
        assert_eq!(module.imports[0].source, "./page.js");
        assert!(module.imports[0].whole);
    }

    #[test]
    fn a_path_is_looked_up_among_the_project_files() {
        let names = [
            "js/app.js",
            "js/store.js",
            "js/ui/index.js",
            "src/shapes.ts",
            "src/parts/button.tsx",
        ];
        let files: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        assert_eq!(resolve("js/app.js", "./store.js", &files), Some(1));
        assert_eq!(resolve("js/ui/index.js", "../store.js", &files), Some(1));
        // The ending left off, and a folder standing for its index file.
        assert_eq!(resolve("js/app.js", "./store", &files), Some(1));
        assert_eq!(resolve("js/app.js", "./ui", &files), Some(2));
        // TypeScript imported under its built name; `@/` for `src/`.
        assert_eq!(resolve("src/main.ts", "./shapes.js", &files), Some(3));
        assert_eq!(resolve("src/main.ts", "@/parts/button", &files), Some(4));
        // A package, a missing file, and a path out of the project.
        assert_eq!(resolve("js/app.js", "lit", &files), None);
        assert_eq!(resolve("js/app.js", "./gone.js", &files), None);
        assert_eq!(resolve("js/app.js", "../../etc/passwd", &files), None);
    }

    #[test]
    fn commonjs_is_read_like_import_and_export() {
        let module = scan(
            "\
const fs = require('fs');
const store = require('./store');
const { load, save: keep, ...rest } = require('./io');
const {
  check,
} = require(\"./check.js\");
const one = require('./tools').one;
import legacy = require('./legacy');
require('./setup');
app.use(require('./routes'));
function later() { return myrequire('./not'); }

module.exports = {
  load,
  saved: keep,
  start() { return 1; },
};
exports.version = version;
module.exports.extra = function () {};
",
        );
        assert!(module.is_module);
        type Read<'a> = (&'a str, Vec<(String, String)>, bool);
        let got: Vec<Read> = module
            .imports
            .iter()
            .map(|i| (i.source.as_str(), i.names.clone(), i.whole))
            .collect();
        assert_eq!(
            got,
            vec![
                ("fs", pairs(&[("default", "fs")]), true),
                ("./store", pairs(&[("default", "store")]), true),
                ("./io", pairs(&[("load", "load"), ("save", "keep")]), true),
                ("./check.js", pairs(&[("check", "check")]), false),
                ("./tools", pairs(&[("one", "one")]), false),
                ("./legacy", pairs(&[("default", "legacy")]), true),
                ("./setup", vec![], true),
                ("./routes", vec![], true),
            ]
        );
        assert_eq!(
            module.exports,
            pairs(&[
                ("load", "load"),
                ("saved", "keep"),
                ("start", "start"),
                ("default", ""),
                ("version", "version"),
                ("extra", "extra"),
            ])
        );
        // The require lines list names; the exports object has a body in
        // it, so its lines stay counted.
        assert!(module.lists_names_at(3));
        assert!(module.lists_names_at(5));
        assert!(!module.lists_names_at(16));
        assert!(module.lists_names_at(18));
    }

    #[test]
    fn commonjs_exports_in_their_other_forms() {
        let default_of = |text: &str| {
            let module = scan(text);
            (module.is_module, module.exports)
        };
        assert_eq!(
            default_of("function load() {}\nmodule.exports = load;\n"),
            (true, pairs(&[("default", "load")]))
        );
        assert_eq!(
            default_of("module.exports = class Store {};\n"),
            (true, pairs(&[("default", "Store")]))
        );
        assert_eq!(
            default_of("module.exports = (a) => a;\n"),
            (true, pairs(&[("default", "exports")]))
        );
        assert_eq!(
            default_of("module.exports = async function () {};\n"),
            (true, pairs(&[("default", "exports")]))
        );
        // What it holds is not written here: not a module, so nothing in
        // it is hidden by the import rule.
        assert!(!scan("module.exports = makeRouter();\n").is_module);
        assert!(!scan("module.exports = { ...base, extra };\n").is_module);
        assert!(!scan("Object.assign(module.exports, more);\n").is_module);
        // Handing another file on.
        let module = scan("module.exports = require('./real');\n");
        assert!(module.is_module);
        assert!(module.imports[0].reexport && module.imports[0].whole);
        // A comparison is not an export.
        assert!(!scan("if (module.exports == null) {}\n").is_module);
    }

    #[test]
    fn python_imports_are_read() {
        let module = scan_python(
            "\
import os, app.models as m
from . import views
from ..core.db import (
    connect,   # opens it
    Session as S,
)
from app.util import *
from helpers import fmt, \\
    parse
    import json
\"\"\"from the start, import nothing\"\"\"
",
        );
        assert!(!module.is_module);
        // (source, names, whole, optional)
        type Read<'a> = (&'a str, Vec<(String, String)>, bool, bool);
        let got: Vec<Read> = module
            .imports
            .iter()
            .map(|i| (i.source.as_str(), i.names.clone(), i.whole, i.optional))
            .collect();
        assert_eq!(
            got,
            vec![
                ("os", vec![], true, false),
                ("app.models", vec![], true, false),
                (".views", vec![], true, true),
                (".", pairs(&[("views", "views")]), false, false),
                ("..core.db.connect", vec![], true, true),
                ("..core.db.Session", vec![], true, true),
                (
                    "..core.db",
                    pairs(&[("connect", "connect"), ("Session", "S")]),
                    false,
                    false
                ),
                ("app.util", vec![], true, false),
                ("helpers.fmt", vec![], true, true),
                ("helpers.parse", vec![], true, true),
                ("helpers", pairs(&[("fmt", "fmt"), ("parse", "parse")]), false, false),
                ("json", vec![], true, false),
            ]
        );
        assert!(!module.lists_names_at(1) && !module.lists_names_at(4));
    }

    #[test]
    fn python_imports_lead_to_files() {
        let names = [
            "app/__init__.py",
            "app/models.py",
            "app/core/db/__init__.py",
            "app/web/views.py",
            "src/tools/fmt.py",
        ];
        let files: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        let r = |from, source| resolve_python(from, source, &files);
        assert_eq!(r("main.py", "app.models"), Some(1));
        assert_eq!(r("main.py", "app"), Some(0));
        assert_eq!(r("main.py", "tools.fmt"), Some(4)); // from `src/`
        assert_eq!(r("app/web/views.py", "..models"), Some(1));
        assert_eq!(r("app/web/views.py", "..core.db"), Some(2));
        assert_eq!(r("app/models.py", "."), Some(0));
        assert_eq!(r("app/web/x.py", ".views"), Some(3));
        assert_eq!(r("app/models.py", "os"), None);
        assert_eq!(r("app/models.py", "....way.up"), None);
    }

    #[test]
    fn a_component_keeps_its_script_lines_in_place() {
        let text = "\
<template>
  <Card :item=\"item\" />
</template>
<script setup lang=\"ts\">
  import Card from './Card.vue'
  import { fmt } from '../util/fmt'
</script>
<style>p { color: red }</style>
";
        let part = script_part(text);
        let lines: Vec<&str> = part.lines().collect();
        assert_eq!(lines.len(), 8);
        assert_eq!(lines[4], "import Card from './Card.vue'");
        assert_eq!(lines[1], "");
        assert_eq!(lines[7], "");
        let module = scan(&part);
        let sources: Vec<&str> = module.imports.iter().map(|i| i.source.as_str()).collect();
        assert_eq!(sources, ["./Card.vue", "../util/fmt"]);
        assert!(module.lists_names_at(6));
    }
}
