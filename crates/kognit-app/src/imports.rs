//! `import` and `export` in JavaScript and TypeScript.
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
            });
        }
    }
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
}
