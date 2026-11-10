//! The outline of a document: its functions and types, or its headings.
//!
//! Shown in the Outline pane, one row each; a click goes to the line. It
//! is found by reading the text a line at a time and looking at how each
//! line starts (`fn name`, `class Name`, `## Heading`), which is quick,
//! needs no parser per language, and is right for code laid out the usual
//! way. It can miss a definition written unusually (split over lines, or
//! made by a macro); the outline is a map for getting around, not a
//! compiler's view.

use std::path::Path;

/// One row of the outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 1-based line the row jumps to.
    pub line: usize,
    /// How far in the row is drawn: a method under its `impl`, a `###`
    /// under its `##`.
    pub depth: usize,
    /// What the row says: `fn load`, `struct Tree`, a heading's text.
    pub label: String,
}

/// The kinds of file an outline is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Markdown,
    Rust,
    Python,
    /// GDScript: Godot's language, laid out like Python.
    Gdscript,
    /// JavaScript and TypeScript.
    Script,
    Go,
    Shell,
    Toml,
}

fn kind_of(path: Option<&Path>) -> Option<Kind> {
    let ext = path?.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "md" | "markdown" => Kind::Markdown,
        "rs" => Kind::Rust,
        "py" => Kind::Python,
        "gd" => Kind::Gdscript,
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => Kind::Script,
        "go" => Kind::Go,
        "sh" | "bash" => Kind::Shell,
        "toml" => Kind::Toml,
        _ => return None,
    })
}

/// Whether Kognit makes an outline for this kind of file at all (the pane
/// says so when it does not, rather than showing an empty list).
pub fn supported(path: Option<&Path>) -> bool {
    kind_of(path).is_some()
}

/// Whether this is a kind of *code* Kognit finds definitions in (not
/// Markdown or TOML, whose outlines are headings and tables), and how a
/// comment to the end of the line starts in it. For the code map
/// (`codemap.rs`), which builds on the outline.
pub fn code_comment(path: Option<&Path>) -> Option<&'static str> {
    match kind_of(path)? {
        Kind::Rust | Kind::Script | Kind::Go => Some("//"),
        Kind::Python | Kind::Gdscript | Kind::Shell => Some("#"),
        Kind::Markdown | Kind::Toml => None,
    }
}

/// The outline of `text`, a file of the kind `path`'s extension says.
pub fn outline(path: Option<&Path>, text: &str) -> Vec<Item> {
    match kind_of(path) {
        Some(Kind::Markdown) => markdown(text),
        Some(kind) => code(kind, text),
        None => Vec::new(),
    }
}

/// Markdown: the `#` headings, each as deep as its number of `#`s, leaving
/// out lines inside fenced code blocks (a `# comment` in a shell example
/// is not a heading).
fn markdown(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut in_code = false;
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let hashes = trimmed.chars().take_while(|&c| c == '#').count();
        // A heading is 1 to 6 `#`s, then a space, then its text.
        let rest = &trimmed[hashes..];
        if (1..=6).contains(&hashes) && rest.starts_with(' ') && !rest.trim().is_empty() {
            items.push(Item {
                line: i + 1,
                depth: hashes - 1,
                label: rest.trim().trim_end_matches('#').trim().to_owned(),
            });
        }
    }
    items
}

/// Code: each line that starts a definition, as deep as it is indented.
fn code(kind: Kind, text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let Some(label) = definition(kind, trimmed) else {
            continue;
        };
        // Indentation in columns, a tab counting as four; four columns to
        // a level. Capped, so odd alignment cannot push a row out of view.
        let columns: usize = line[..line.len() - trimmed.len()]
            .chars()
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        items.push(Item {
            line: i + 1,
            depth: (columns / 4).min(4),
            label,
        });
    }
    items
}

/// If `line` (with its indentation taken off) starts a definition, the
/// label for it: the keyword and the name, as written.
fn definition(kind: Kind, line: &str) -> Option<String> {
    match kind {
        Kind::Rust => {
            // Skip what may stand in front of the keyword.
            let mut rest = line;
            if let Some(after) = rest.strip_prefix("pub") {
                // `pub`, `pub(crate)`, `pub(in path)`.
                rest = match after.strip_prefix('(') {
                    Some(inner) => inner.split_once(')')?.1,
                    None => after,
                }
                .trim_start();
                // `pubx` is not `pub x`: something must have been skipped.
                if rest.len() == after.len() {
                    return None;
                }
            }
            for word in ["default ", "const ", "async ", "unsafe ", "extern \"C\" "] {
                // `const NAME: T` is a constant, not `const fn`: only skip
                // `const` when `fn` follows the modifiers.
                if let Some(after) = rest.strip_prefix(word) {
                    if word != "const " || after.contains("fn ") {
                        rest = after.trim_start();
                    }
                }
            }
            keyword_and_name(
                rest,
                &[
                    "fn",
                    "struct",
                    "enum",
                    "trait",
                    "mod",
                    "type",
                    "macro_rules!",
                ],
            )
            .or_else(|| {
                // `impl Trait for Type {`: the whole header is the name.
                let header = rest.strip_prefix("impl")?;
                if !header.starts_with([' ', '<']) {
                    return None;
                }
                let header = header.split('{').next()?.trim();
                Some(format!("impl {header}").trim().to_owned())
            })
        }
        Kind::Python => {
            let rest = line.strip_prefix("async ").unwrap_or(line);
            keyword_and_name(rest, &["def", "class"])
        }
        Kind::Gdscript => {
            let rest = line.strip_prefix("static ").unwrap_or(line);
            keyword_and_name(rest, &["func", "class", "class_name", "signal", "enum"])
        }
        Kind::Script => {
            let mut rest = line;
            for word in ["export ", "default ", "async "] {
                rest = rest.strip_prefix(word).unwrap_or(rest);
            }
            keyword_and_name(rest, &["function", "class", "interface"])
        }
        Kind::Go => keyword_and_name(line, &["func", "type"]),
        Kind::Shell => {
            // `function name` or `name() {`.
            if let Some(found) = keyword_and_name(line, &["function"]) {
                return Some(found);
            }
            let (name, after) = line.split_once("()")?;
            let name = name.trim();
            let is_name = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
            (is_name && after.trim_start().starts_with('{')).then(|| format!("{name}()"))
        }
        // A table header: `[package]`, `[[bin]]`.
        Kind::Toml => (line.starts_with('[') && line.trim_end().ends_with(']'))
            .then(|| line.trim().to_owned()),
        Kind::Markdown => None,
    }
}

/// If `line` is one of `keywords`, a space, and a name: `"<keyword> <name>"`.
/// The name runs to the first character that cannot be part of one, so
/// `fn load(path: &Path)` gives `fn load`. Go's `func (t *T) Name()` keeps
/// its receiver.
fn keyword_and_name(line: &str, keywords: &[&str]) -> Option<String> {
    for keyword in keywords {
        let Some(rest) = line.strip_prefix(keyword) else {
            continue;
        };
        // The keyword must end there: `fnord` is not `fn ord`.
        if !rest.starts_with([' ', '\t']) {
            continue;
        }
        let rest = rest.trim_start();
        // A Go method: keep `(t *T) Name`.
        if let Some(receiver) = rest.strip_prefix('(') {
            let (inside, after) = receiver.split_once(')')?;
            let name = name_at(after.trim_start());
            return (!name.is_empty()).then(|| format!("{keyword} ({inside}) {name}"));
        }
        let name = name_at(rest);
        if !name.is_empty() && follows_a_definition(keyword, rest[name.len()..].trim_start()) {
            return Some(format!("{keyword} {name}"));
        }
    }
    None
}

/// Whether `after`, the text following a name, is what follows the name
/// in a real definition of this kind. It is what tells `fn load(…)` from
/// a line of prose in a multi-line string that happens to start with
/// "fn " or "type ".
fn follows_a_definition(keyword: &str, after: &str) -> bool {
    let next = after.chars().next();
    match keyword {
        // A function's name is followed by its parameters (or by its type
        // parameters, `fn make<T>(`).
        "fn" | "def" | "func" => matches!(next, Some('(' | '<')),
        // JavaScript's `function name(`; a shell's `function name {`.
        "function" => matches!(next, Some('(' | '<' | '{')),
        // `type Name = …;`, `type Name<T> = …`, `type Name: Bound;`.
        "type" => {
            matches!(next, Some('=' | '<' | ':' | ';'))
                // Go: `type Tree struct {`.
                || after.starts_with("struct")
                || after.starts_with("interface")
                || after.starts_with("func")
        }
        "mod" => matches!(next, Some('{' | ';')),
        "struct" | "enum" | "trait" => {
            matches!(next, None | Some('{' | '(' | '<' | ';' | ':')) || after.starts_with("where")
        }
        _ => true,
    }
}

/// The name `text` starts with: letters, digits, `_`, and `.` or `:` as in
/// `Type.method` and `module::item`.
fn name_at(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == ':'))
        .unwrap_or(text.len());
    text[..end].trim_end_matches([':', '.'])
}

/// The row the cursor is in: the last item at or above `line`. For
/// marking it in the pane.
pub fn current(items: &[Item], line: usize) -> Option<usize> {
    // `rposition` searches from the end.
    items.iter().rposition(|item| item.line <= line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(path: &str, text: &str) -> Vec<(usize, usize, String)> {
        outline(Some(Path::new(path)), text)
            .into_iter()
            .map(|i| (i.line, i.depth, i.label))
            .collect()
    }

    #[test]
    fn markdown_headings_but_not_comments_in_code_blocks() {
        let text = "# Title\n\ntext\n\n## Part one ##\n\n```sh\n# not a heading\n```\n\n### Deeper\n#nospace\n";
        assert_eq!(
            rows("a.md", text),
            [
                (1, 0, "Title".to_owned()),
                (5, 1, "Part one".to_owned()),
                (11, 2, "Deeper".to_owned()),
            ]
        );
    }

    #[test]
    fn rust_items_with_methods_under_their_impl() {
        let text = "\
use std::fmt;

pub struct Tree<T> {
    root: T,
}

impl<T: fmt::Debug> Tree<T> {
    pub fn new(root: T) -> Self {
        Self { root }
    }

    pub(crate) async fn load(&self) {}
    const fn size() -> usize { 0 }
}

pub const LIMIT: usize = 3;
enum Kind { A }
fn helper() {}
// fn in_a_comment() {}
let fnord = 1;
";
        assert_eq!(
            rows("a.rs", text),
            [
                (3, 0, "struct Tree".to_owned()),
                (7, 0, "impl <T: fmt::Debug> Tree<T>".to_owned()),
                (8, 1, "fn new".to_owned()),
                (12, 1, "fn load".to_owned()),
                (13, 1, "fn size".to_owned()),
                (17, 0, "enum Kind".to_owned()),
                (18, 0, "fn helper".to_owned()),
            ]
        );
    }

    #[test]
    fn other_languages_by_their_keywords() {
        let py = "class Dog:\n    def bark(self):\n        pass\n\nasync def main():\n    pass\n";
        assert_eq!(
            rows("a.py", py),
            [
                (1, 0, "class Dog".to_owned()),
                (2, 1, "def bark".to_owned()),
                (5, 0, "def main".to_owned()),
            ]
        );
        let gd = "class_name Player\nsignal died\n\nfunc _ready():\n\tpass\n\nstatic func make() -> Player:\n\tpass\n";
        assert_eq!(
            rows("player.gd", gd),
            [
                (1, 0, "class_name Player".to_owned()),
                (2, 0, "signal died".to_owned()),
                (4, 0, "func _ready".to_owned()),
                (7, 0, "func make".to_owned()),
            ]
        );
        let js = "export default async function load(x) {}\nclass View {}\nconst a = 1;\n";
        assert_eq!(
            rows("a.ts", js),
            [
                (1, 0, "function load".to_owned()),
                (2, 0, "class View".to_owned())
            ]
        );
        let go = "func (t *Tree) Walk() {}\ntype Tree struct {}\n";
        assert_eq!(
            rows("a.go", go),
            [
                (1, 0, "func (t *Tree) Walk".to_owned()),
                (2, 0, "type Tree".to_owned())
            ]
        );
        let sh = "stop() {\n  true\n}\nfunction start {\n  true\n}\necho hi\n";
        assert_eq!(
            rows("run.sh", sh),
            [
                (1, 0, "stop()".to_owned()),
                (4, 0, "function start".to_owned())
            ]
        );
        let toml = "name = \"x\"\n[package]\n[[bin]]\n";
        assert_eq!(
            rows("Cargo.toml", toml),
            [(2, 0, "[package]".to_owned()), (3, 0, "[[bin]]".to_owned())]
        );
        // A kind with no outline, and no file at all.
        assert!(rows("a.txt", "fn x() {}").is_empty());
        assert!(!supported(Some(Path::new("a.txt"))) && !supported(None));
        assert!(supported(Some(Path::new("a.rs"))));
    }

    #[test]
    fn the_current_row_is_the_last_one_at_or_above_the_cursor() {
        let items = outline(Some(Path::new("a.md")), "# A\n\n## B\ntext\n## C\n");
        assert_eq!(current(&items, 1), Some(0));
        assert_eq!(current(&items, 4), Some(1));
        assert_eq!(current(&items, 99), Some(2));
        assert_eq!(current(&[], 3), None);
    }
}
