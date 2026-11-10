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
    Csharp,
    Java,
    /// C and C++.
    Cpp,
    Kotlin,
    Swift,
    Php,
    Ruby,
    Lua,
    /// Visual Basic: VB.NET, and VB6 modules and classes.
    Vb,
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
        "cs" => Kind::Csharp,
        "java" => Kind::Java,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" => Kind::Cpp,
        "kt" | "kts" => Kind::Kotlin,
        "swift" => Kind::Swift,
        "php" => Kind::Php,
        "rb" => Kind::Ruby,
        "lua" => Kind::Lua,
        "vb" | "bas" | "cls" | "frm" => Kind::Vb,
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
        Kind::Rust
        | Kind::Script
        | Kind::Go
        | Kind::Csharp
        | Kind::Java
        | Kind::Cpp
        | Kind::Kotlin
        | Kind::Swift
        | Kind::Php => Some("//"),
        Kind::Python | Kind::Gdscript | Kind::Shell | Kind::Ruby => Some("#"),
        Kind::Lua => Some("--"),
        Kind::Vb => Some("'"),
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
    // How many columns one level of indentation is in this file: two for
    // code indented by two spaces, else four. Without it, a method two
    // spaces in would look as shallow as its class.
    let columns_of = |line: &str| -> usize {
        line.chars()
            .take_while(|c| c.is_whitespace())
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum()
    };
    let unit = text
        .lines()
        .take(2000)
        .filter(|l| !l.trim().is_empty() && !l.starts_with('\t'))
        .map(columns_of)
        .filter(|&c| c > 0)
        .min()
        .map_or(4, |smallest| if smallest <= 3 { 2 } else { 4 });
    let mut items = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        // Indented lines can be methods of a class; lines at the left
        // edge cannot (see `script_method`).
        let indented = trimmed.len() < line.len();
        let Some(label) = definition(kind, trimmed, indented) else {
            continue;
        };
        // Indentation in columns (a tab counting as four) over the file's
        // unit. Capped, so odd alignment cannot push a row out of view.
        items.push(Item {
            line: i + 1,
            depth: (columns_of(line) / unit).min(6),
            label,
        });
    }
    items
}

/// If `line` (with its indentation taken off) starts a definition, the
/// label for it: the keyword and the name, as written.
fn definition(kind: Kind, line: &str, indented: bool) -> Option<String> {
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
            let (rest, _) = strip_words(line, &["export", "default", "declare", "abstract"]);
            let (plain, _) = strip_words(rest, &["async"]);
            // A generator, `function* walk()` or `function *walk()`, is a
            // function: read it without its star.
            let generator = plain
                .strip_prefix("function")
                .map(str::trim_start)
                .and_then(|after| after.strip_prefix('*'))
                .map(|name| format!("function {}", name.trim_start()));
            keyword_and_name(
                generator.as_deref().unwrap_or(plain),
                &[
                    "function",
                    "class",
                    "interface",
                    "enum",
                    "type",
                    "namespace",
                ],
            )
            // `export default class extends Base {`: a class with no name.
            .filter(|label| label != "class extends")
            .or_else(|| script_arrow(rest))
            .or_else(|| script_assigned(rest))
            .or_else(|| script_method(rest, indented))
        }
        Kind::Csharp | Kind::Java | Kind::Cpp => c_family(line),
        Kind::Kotlin => {
            let (rest, _) = strip_words(line, C_MODIFIERS);
            // Kotlin's own: `enum class`, `sealed class`, `inline fun`…
            let (rest, _) = strip_words(
                rest,
                &[
                    "enum",
                    "sealed",
                    "annotation",
                    "inner",
                    "value",
                    "operator",
                    "infix",
                    "tailrec",
                    "external",
                    "actual",
                    "expect",
                ],
            );
            // `fun <T> name(…)`: the type parameters come before the name.
            let rest = match rest.strip_prefix("fun <").and_then(|r| r.split_once('>')) {
                Some((_, after)) => format!("fun {}", after.trim_start()),
                None => rest.to_owned(),
            };
            keyword_and_name(&rest, &["fun", "class", "interface", "object"])
        }
        Kind::Swift => {
            let (rest, _) = strip_words(line, C_MODIFIERS);
            keyword_and_name(
                rest,
                &["func", "class", "struct", "enum", "protocol", "extension"],
            )
        }
        Kind::Php => {
            let (rest, _) = strip_words(line, C_MODIFIERS);
            keyword_and_name(rest, &["function", "class", "interface", "trait"])
        }
        Kind::Ruby => ruby(line),
        Kind::Lua => {
            let rest = line.strip_prefix("local ").unwrap_or(line);
            keyword_and_name(rest, &["function"])
        }
        Kind::Vb => visual_basic(line),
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

/// Words that may stand in front of a definition in the C-like languages
/// (C#, Java, C++, Kotlin, Swift, PHP): visibility and the like.
const C_MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "abstract",
    "sealed",
    "final",
    "partial",
    "readonly",
    "virtual",
    "override",
    "async",
    "unsafe",
    "extern",
    "synchronized",
    "native",
    "inline",
    "constexpr",
    "explicit",
    "friend",
    "open",
    "data",
    "suspend",
    "fileprivate",
    "mutating",
    "const",
];

/// Words that start a statement, not a definition: `if (x) {` has the
/// shape of a method (`name(…) {`) and must not be taken for one.
const CONTROL_WORDS: &[&str] = &[
    "if", "for", "foreach", "while", "switch", "catch", "using", "lock", "return", "else", "do",
    "try", "throw", "await", "yield", "case", "delete", "sizeof", "typeof", "new", "when", "fixed",
    "goto", "assert", "function", "with", "super", "this", "base", "elif", "unless", "until",
];

/// Take any of `words` (each followed by white space) off the front of
/// `line`, as often as they come. Also says whether any was there.
fn strip_words<'a>(line: &'a str, words: &[&str]) -> (&'a str, bool) {
    let mut rest = line;
    let mut any = false;
    // `'again` names the outer loop, so the inner one can restart it.
    'again: loop {
        for word in words {
            if let Some(after) = rest.strip_prefix(word) {
                if after.starts_with([' ', '\t']) {
                    rest = after.trim_start();
                    any = true;
                    continue 'again;
                }
            }
        }
        return (rest, any);
    }
}

/// Whether `value`, what is assigned to something, is a function:
/// `function (…) {`, `(a, b) => …` or `x => …`, perhaps after `async`.
fn is_function_value(value: &str) -> bool {
    let (value, _) = strip_words(value.trim_start(), &["async"]);
    if value.starts_with("function") {
        return true;
    }
    // An arrow function: its parameters, then `=>` straight after them.
    // (Not `a ? b : list.find(x => x.ok)`, which only holds one.)
    let after_params = match value.strip_prefix('(') {
        // `(a, b) => …`: skip to the bracket that closes the first.
        Some(inside) => {
            let mut depth = 1;
            let close = inside.char_indices().find_map(|(i, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(i)
            });
            match close {
                Some(i) => &inside[i + 1..],
                None => return false,
            }
        }
        // `x => …`: one name.
        None => &value[name_at(value).len()..],
    };
    let after_params = after_params.trim_start();
    // TypeScript may put the return type between: `(x): number => …`.
    let Some(body) = after_params.strip_prefix("=>") else {
        return after_params.starts_with(':') && after_params.contains("=>");
    };
    // TypeScript also writes a function's *type* this way, in an
    // interface or a parameter list: `onDone: (ok: boolean) => void,`.
    // What follows the arrow is then a type and nothing more.
    let body = body.trim().trim_end_matches([',', ';']);
    !TYPE_WORDS.contains(&body) && !body.starts_with("Promise<")
}

/// TypeScript's built-in types that an arrow can only "return" in a type,
/// not in code. (`null` and `undefined` are left out: `() => null` is a
/// real function.)
const TYPE_WORDS: &[&str] = &[
    "void", "boolean", "number", "string", "any", "unknown", "never", "object", "bigint", "symbol",
];

/// What follows `name` when it is being given a value: the text after
/// `=` (or `:` in an object, if `colon`), but not `==` or `=>`.
fn value_after(after_name: &str, colon: bool) -> Option<&str> {
    let after = after_name.trim_start();
    let value = match after.strip_prefix('=') {
        Some(v) => v,
        None if colon => after.strip_prefix(':')?,
        None => return None,
    };
    (!value.starts_with(['=', '>'])).then_some(value)
}

/// JavaScript and TypeScript: a function kept in a variable,
/// `const load = async (path) => {` or `const load = function (path) {`.
fn script_arrow(line: &str) -> Option<String> {
    let (rest, declared) = strip_words(line, &["const", "let", "var"]);
    if !declared {
        return None;
    }
    let name = name_at(rest);
    let value = value_after(&rest[name.len()..], false)?;
    (!name.is_empty() && is_function_value(value)).then(|| format!("function {name}"))
}

/// JavaScript: a function or class given to a property, the older ways
/// of defining one. `Tree.prototype.grow = function () {` is listed as
/// `Tree.grow()`; `window.load = (x) => {` and `exports.load = function`
/// as `window.load()` and `exports.load()`; `window.Tree = class Tree {`
/// as `class Tree`.
fn script_assigned(line: &str) -> Option<String> {
    // The target: a dotted name, `a.b.c`.
    let end = line
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(line.len());
    let target = &line[..end];
    let (object, name) = target.rsplit_once('.')?;
    if object.is_empty() || name.is_empty() {
        return None;
    }
    let value = value_after(&line[end..], false)?.trim_start();
    if value.starts_with("class") {
        // `= class Tree {`, or `= class {` named by what it is given to.
        return keyword_and_name(value, &["class"]).or_else(|| Some(format!("class {name}")));
    }
    if !is_function_value(value) {
        return None;
    }
    // `Tree.prototype.grow` is `Tree`'s `grow`; `module.exports.x` is
    // `exports.x`.
    let object = object.trim_end_matches(".prototype");
    let object = object.rsplit('.').next().unwrap_or(object);
    Some(format!("{object}.{name}()"))
}

/// JavaScript and TypeScript: a method in a class or an object, in any of
/// its forms: `load(path) {`, `load: function (path) {`,
/// `load: (path) => {`, and a class field `load = (path) => {`. Only on an
/// indented line (a class's or an object's body is), and never for a
/// statement that has the same shape (`if (x) {`, or a call that ends in
/// a callback, `setTimeout(() => {`).
fn script_method(line: &str, indented: bool) -> Option<String> {
    if !indented {
        return None;
    }
    let (rest, _) = strip_words(
        line,
        &[
            "static",
            "async",
            "get",
            "set",
            "public",
            "private",
            "protected",
            "readonly",
            "override",
            "abstract",
        ],
    );
    let name = name_at(rest);
    if name.is_empty() || name.contains(['.', ':']) || CONTROL_WORDS.contains(&name) {
        return None;
    }
    let after = &rest[name.len()..];
    // `name: function…`, `name: (…) =>`, `name = (…) =>`.
    if let Some(value) = value_after(after, true) {
        return is_function_value(value).then(|| format!("{name}()"));
    }
    // `name(params) {`: the brackets must close before the `{`. In
    // `setTimeout(() => {` they do not: that is a call.
    let params = after.strip_prefix('(')?;
    let mut depth = 1;
    let close = params.char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(i)
    })?;
    let tail = params[close + 1..].trim();
    // The body opens here, and may close here too: `area() { return 1 }`.
    // TypeScript may give the return type first: `): string {`.
    let is_body = tail.starts_with('{') || (tail.starts_with(':') && tail.contains('{'));
    is_body.then(|| format!("{name}()"))
}

/// C#, Java, C and C++: a type by its keyword, or a function or method by
/// its shape, `<type> <name>(…)` ending the way a definition does (`{`,
/// `)` with the brace on the next line, or C#'s `=> …`) and not the way a
/// statement or a declaration does (`;`).
fn c_family(line: &str) -> Option<String> {
    // An annotation or attribute may stand on the same line, in front.
    let mut rest = line;
    while rest.starts_with('@') || rest.starts_with('[') {
        let end = if rest.starts_with('[') {
            rest.find(']')? + 1
        } else {
            rest.find(char::is_whitespace)?
        };
        rest = rest[end..].trim_start();
    }
    let (rest, had_modifier) = strip_words(rest, C_MODIFIERS);
    // `enum class Colour` (C++) is an enum.
    let typed = rest
        .strip_prefix("enum class ")
        .map(|r| format!("enum {r}"));
    let types = [
        "class",
        "struct",
        "interface",
        "enum",
        "record",
        "namespace",
    ];
    if let Some(found) = keyword_and_name(typed.as_deref().unwrap_or(rest), &types) {
        return Some(found);
    }
    let open = rest.find('(')?;
    let tail = rest.trim_end();
    let ends_like_one =
        tail.ends_with('{') || tail.ends_with(')') || (tail.contains("=>") && !tail.ends_with(','));
    if !ends_like_one {
        return None;
    }
    // In front of the `(`: the return type's words, then the name.
    let words: Vec<&str> = rest[..open].split_whitespace().collect();
    let (name, type_words) = words.split_last()?;
    let is_type_word = |w: &&str| {
        w.chars()
            .all(|c| c.is_alphanumeric() || "_<>,[]?*&:.".contains(c))
    };
    let is_name = name
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == ':' || c == '~')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    if !is_name || !type_words.iter().all(is_type_word) {
        return None;
    }
    if CONTROL_WORDS.contains(name)
        || type_words
            .first()
            .is_some_and(|w| CONTROL_WORDS.contains(w))
    {
        return None;
    }
    // A name with nothing in front is a call (`Run(x)`), unless it had a
    // modifier (a constructor, `public Tree(…)`) or is C++'s `Tree::Tree(`.
    if type_words.is_empty() && !had_modifier && !name.contains("::") {
        return None;
    }
    Some(format!("{name}()"))
}

/// Ruby: `def name`, `def self.name`, `class Name`, `module Name`.
fn ruby(line: &str) -> Option<String> {
    let Some(rest) = line.strip_prefix("def ") else {
        return keyword_and_name(line, &["class", "module"]);
    };
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("self.").unwrap_or(rest);
    // A Ruby method's name may end in `?`, `!` or `=`.
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '?' || c == '!'))
        .unwrap_or(rest.len());
    (end > 0).then(|| format!("def {}", &rest[..end]))
}

/// Visual Basic: `Sub Name`, `Function Name`, `Class Name` and the like,
/// behind any modifiers, in any letter case.
fn visual_basic(line: &str) -> Option<String> {
    const MODIFIERS: &[&str] = &[
        "public",
        "private",
        "protected",
        "friend",
        "shared",
        "overrides",
        "overridable",
        "mustoverride",
        "notoverridable",
        "overloads",
        "partial",
        "shadows",
        "static",
        "readonly",
        "writeonly",
        "default",
        "async",
        "iterator",
        "mustinherit",
        "notinheritable",
    ];
    let mut words = line.split_whitespace();
    let mut word = words.next()?;
    while MODIFIERS.contains(&word.to_ascii_lowercase().as_str()) {
        word = words.next()?;
    }
    // `End Sub`, `Exit Function` and `Declare Function` start with another
    // word, so they never get this far as a keyword.
    let keyword = match word.to_ascii_lowercase().as_str() {
        "sub" => "Sub",
        "function" => "Function",
        "property" => "Property",
        "class" => "Class",
        "module" => "Module",
        "structure" => "Structure",
        "interface" => "Interface",
        "enum" => "Enum",
        _ => return None,
    };
    let mut next = words.next()?;
    // VB6: `Property Get Name()`.
    if keyword == "Property" && ["get", "let", "set"].contains(&next.to_ascii_lowercase().as_str())
    {
        next = words.next()?;
    }
    let name = name_at(next);
    (!name.is_empty()).then(|| format!("{keyword} {name}"))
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
        "fn" | "def" | "func" | "fun" => matches!(next, Some('(' | '<')),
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
        // `struct point make(int x)` is a C function returning a struct,
        // not a struct called `point`.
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
    fn the_c_like_languages_by_shape_and_the_rest_by_keyword() {
        let cs = "\
namespace Shop
{
    public class Cart
    {
        public Cart(int size)
        {
        }

        [Fact] public async Task<int> TotalAsync(List<Item> items)
        {
            if (items.Count > 0) {
                return Sum(items);
            }
            var x = Compute(1);
            Console.WriteLine(x);
        }

        private int Size() => _size;
        int Declared(int x);
    }
}
";
        assert_eq!(
            rows("Cart.cs", cs),
            [
                (1, 0, "namespace Shop".to_owned()),
                (3, 1, "class Cart".to_owned()),
                (5, 2, "Cart()".to_owned()),
                (9, 2, "TotalAsync()".to_owned()),
                (18, 2, "Size()".to_owned()),
            ]
        );
        let java = "public class Dog extends Animal {\n    @Override public void bark() {\n        while (true) {\n        }\n    }\n    static int add(int a, int b) {\n        return a + b;\n    }\n}\n";
        assert_eq!(
            rows("Dog.java", java),
            [
                (1, 0, "class Dog".to_owned()),
                (2, 1, "bark()".to_owned()),
                (6, 1, "add()".to_owned()),
            ]
        );
        let c = "struct point make(int x)\n{\n}\nstatic int add(int a, int b) {\n    return add2(a, b);\n}\nint proto(int x);\nvoid Tree::grow() {\n}\n";
        assert_eq!(
            rows("a.cpp", c),
            [
                (1, 0, "make()".to_owned()),
                (4, 0, "add()".to_owned()),
                (8, 0, "Tree::grow()".to_owned()),
            ]
        );
        let vb = "Public Class Form1\n    Private Sub Button1_Click(sender As Object) Handles Button1.Click\n    End Sub\n    Public Shared Function Add(a As Integer) As Integer\n        Exit Function\n    End Function\nEnd Class\n";
        assert_eq!(
            rows("Form1.vb", vb),
            [
                (1, 0, "Class Form1".to_owned()),
                (2, 1, "Sub Button1_Click".to_owned()),
                (4, 1, "Function Add".to_owned()),
            ]
        );
        let ts = "export const load = async (path: string) => {\n};\nconst limit = (2 + 3) * 4;\nexport class View {\n    static render(x) {\n        if (x) {\n        }\n    }\n}\ntype Id = string;\n";
        assert_eq!(
            rows("view.ts", ts),
            [
                (1, 0, "function load".to_owned()),
                (4, 0, "class View".to_owned()),
                (5, 1, "render()".to_owned()),
                (10, 0, "type Id".to_owned()),
            ]
        );
        let rb = "module Shop\n  class Cart\n    def self.build\n    end\n    def empty?\n    end\n  end\nend\n";
        assert_eq!(
            rows("cart.rb", rb),
            [
                (1, 0, "module Shop".to_owned()),
                (2, 1, "class Cart".to_owned()),
                (3, 2, "def build".to_owned()),
                (5, 2, "def empty?".to_owned()),
            ]
        );
        assert_eq!(
            rows(
                "a.kt",
                "class Cart {\n    private fun total(): Int {\n    }\n}\nenum class Rule { ALLOW, BLOCK }\ninline fun <T> pick(x: T): T = x\nprivate companion object {\n"
            ),
            [
                (1, 0, "class Cart".to_owned()),
                (2, 1, "fun total".to_owned()),
                (5, 0, "class Rule".to_owned()),
                (6, 0, "fun pick".to_owned()),
            ]
        );
        assert_eq!(
            rows(
                "a.swift",
                "struct Cart {\n    mutating func add(_ x: Int) {\n    }\n}\n"
            ),
            [
                (1, 0, "struct Cart".to_owned()),
                (2, 1, "func add".to_owned())
            ]
        );
        assert_eq!(
            rows(
                "a.lua",
                "local function helper(x)\nend\nfunction M.run(x)\nend\n"
            ),
            [
                (1, 0, "function helper".to_owned()),
                (3, 0, "function M.run".to_owned())
            ]
        );
        assert_eq!(
            rows(
                "a.php",
                "class Cart {\n    public static function total($x) {\n    }\n}\n"
            ),
            [
                (1, 0, "class Cart".to_owned()),
                (2, 1, "function total".to_owned())
            ]
        );
    }

    #[test]
    fn javascript_in_its_older_and_newer_forms() {
        // Two-space indentation, as most JavaScript has: a method is one
        // level in, not level with its class.
        let js = "\
class Combat {
  async start(enemies) {
    setTimeout(() => {
      this.tick();
    }, 10);
    if (enemies.length) {
    }
    list.forEach(function (e) {
    });
  }
  tick = () => {
  };
}
const api = {
  load: function (path) {
  },
  save: async (path) => {
  },
  scale: (2 + 3) * 4,
};
Combat.prototype.stop = function () {
};
window.combat = (x) => {
};
module.exports.helper = function (x) {
};
window.Bridge = class Bridge {
};
window.name = \"x\";
const shown = pick === 'all' ? owned : (sets.find(b => b.id === pick) || {}).mine;
const total = (a + b) * list.map(x => x.n).length;
const twice = x => x * 2;
export function* walk(tree) {
}
export default class extends Combat {
}
class Circle {
  area() { return 3 * this.r; }
  grow(by: number): void { this.r += by; }
}
interface Options {
  onDone: (ok: boolean) => void,
  count: () => number;
  load: (path: string) => Promise<string>
}
";
        assert_eq!(
            rows("combat.js", js),
            [
                (1, 0, "class Combat".to_owned()),
                (2, 1, "start()".to_owned()),
                (11, 1, "tick()".to_owned()),
                (15, 1, "load()".to_owned()),
                (17, 1, "save()".to_owned()),
                (21, 0, "Combat.stop()".to_owned()),
                (23, 0, "window.combat()".to_owned()),
                (25, 0, "exports.helper()".to_owned()),
                (27, 0, "class Bridge".to_owned()),
                (32, 0, "function twice".to_owned()),
                // A generator, and methods written on one line.
                (33, 0, "function walk".to_owned()),
                (37, 0, "class Circle".to_owned()),
                (38, 1, "area()".to_owned()),
                (39, 1, "grow()".to_owned()),
                // The functions' types inside it are not functions.
                (41, 0, "interface Options".to_owned()),
            ]
        );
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
