//! Completion and hover in the new code editor (`pop_editor.rs`), from
//! the project's language server (`lsp.rs`).
//!
//! egui-pop's editor asks an "assist provider" while code is typed: for
//! completions as a word grows or after `.` and `::`, and for what is
//! under the pointer when it rests. This one asks the language server the
//! project names for the file in `kognit.toml`, when that server is
//! running. It never starts one: starting runs a program the project
//! names, which Kognit asks the user about first (the agent's card, or
//! Tools ▸ Start <server>, e.g. Start rust-analyzer). With no server, or when it has no
//! answer in time, completion offers the file's own words, as egui-pop
//! does by itself.
//!
//! Go to definition (F12, Ctrl+click) asks the same server; with none
//! running, the code map answers by name (`find_definition`).
//!
//! The editor's requests come on the interface thread and must not wait
//! there, so each is sent to the server and its answer awaited on the
//! tokio runtime; egui-pop takes the reply from any thread and shows it
//! at the next frame (dropping it if the text has moved on).

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui_pop_editors::assist::{
    self, AssistProvider, CompletionItem, Hover, ItemKind, Location, Reply, Request, WordCompletion,
};
use egui_pop_editors::buffer::{Pos, Span};
use serde_json::Value;

use crate::lsp::{char_column, Live, QueryKind};

/// How long a completion may take before the words are offered instead.
/// A server still reading the project keeps questions until it is ready.
const COMPLETION_WAIT: Duration = Duration::from_secs(3);
/// How long a hover may take before nothing is shown.
const HOVER_WAIT: Duration = Duration::from_secs(3);
/// How long a definition may take: the user pressed F12 and waits, and a
/// server still reading the project answers once it has.
const DEFINITION_WAIT: Duration = Duration::from_secs(10);
/// The most completions shown.
const MOST_ITEMS: usize = 200;

/// The editor's assist provider: the language server, else the words.
pub struct LspAssist {
    /// The server the project names for this file, if any.
    live: Option<Live>,
    /// The project folder, for the code map when no server answers.
    root: Option<PathBuf>,
    /// Where the answers are awaited.
    runtime: tokio::runtime::Handle,
    words: WordCompletion,
}

impl LspAssist {
    pub fn new(live: Option<Live>, root: Option<PathBuf>, runtime: tokio::runtime::Handle) -> Self {
        LspAssist {
            live,
            root,
            runtime,
            words: WordCompletion::default(),
        }
    }

    /// The file's own words for `request`, worked out now.
    fn words_for(&mut self, request: &Request) -> Vec<CompletionItem> {
        // `reply_here` makes a reply that is kept here instead of going
        // to the editor, so the words can be handed on later.
        let (answer, reply) = assist::reply_here(request);
        self.words.complete(request, reply);
        answer.take().unwrap_or_default()
    }
}

impl AssistProvider for LspAssist {
    fn name(&self) -> String {
        match &self.live {
            Some(live) => format!("language server ({})", live.label()),
            None => "words".into(),
        }
    }

    fn trigger_characters(&self) -> Vec<char> {
        // After `.` (a field, a method) and `::` (a path), a server has
        // names to offer; the words alone have nothing to go on there.
        if self.live.is_some() {
            vec!['.', ':']
        } else {
            Vec::new()
        }
    }

    fn complete(&mut self, request: &Request, reply: Reply<Vec<CompletionItem>>) {
        let words = self.words_for(request);
        let asked = self.live.as_ref().and_then(|live| {
            live.ask(
                request.state.text(),
                request.at.line,
                request.at.col,
                QueryKind::Completion,
            )
        });
        let Some(answer) = asked else {
            return reply.deliver(words);
        };
        self.runtime.spawn(async move {
            let items = match tokio::time::timeout(COMPLETION_WAIT, answer).await {
                Ok(Ok(Ok(result))) => completion_items(&result),
                _ => Vec::new(),
            };
            // Nothing from the server (still loading, or nothing to say):
            // the words, as without one.
            reply.deliver(if items.is_empty() { words } else { items });
        });
    }

    fn hover(&mut self, request: &Request, reply: Reply<Option<Hover>>) {
        let line = request.state.lines(request.at.line, request.at.line + 1);
        let asked = self.live.as_ref().and_then(|live| {
            live.ask(
                request.state.text(),
                request.at.line,
                request.at.col,
                QueryKind::Hover,
            )
        });
        let Some(answer) = asked else {
            return reply.deliver(None);
        };
        let at_line = request.at.line;
        self.runtime.spawn(async move {
            let hover = match tokio::time::timeout(HOVER_WAIT, answer).await {
                Ok(Ok(Ok(result))) => hover_of(&result, at_line, &line),
                _ => None,
            };
            reply.deliver(hover);
        });
    }

    /// Ctrl+click on a name (F12 is Kognit's own, `app.rs`): where it is
    /// defined. Worked out on a thread of its own, as the code map may
    /// have to be read first; egui-pop goes to the first place given.
    fn definition(&mut self, request: &Request, reply: Reply<Vec<Location>>) {
        let (live, root) = (self.live.clone(), self.root.clone());
        let runtime = self.runtime.clone();
        // The editor is named by its file's path (`editor.rs`).
        let here = PathBuf::from(&request.editor);
        let text = request.state.text();
        let at = request.at;
        std::thread::spawn(move || {
            let found = find_definition(
                live.as_ref(),
                root.as_deref(),
                &runtime,
                &here,
                &text,
                (at.line, at.col),
            );
            reply.deliver(found.places);
        });
    }
}

/// Where a name is defined, and who said so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Definitions {
    /// The places: the file's path as the `editor`, and the name's span
    /// there (lines and columns from 0, in characters). Several when the
    /// code map knows more than one of that name.
    pub places: Vec<Location>,
    /// "the language server" or "the code map, by name"; `None` when
    /// there was nothing to ask (no name at the cursor).
    pub by: Option<&'static str>,
}

/// Where the name at `at` (line and column from 0, in characters) of
/// `text`, the file `here`, is defined. The running language server's
/// answer when there is one; else the code map's, which matches by name
/// and puts a definition in this file first. Waits for the answer: call
/// it off the interface thread.
pub fn find_definition(
    live: Option<&Live>,
    root: Option<&Path>,
    runtime: &tokio::runtime::Handle,
    here: &Path,
    text: &str,
    at: (usize, usize),
) -> Definitions {
    let (line, col) = at;
    let asked = live.and_then(|live| live.ask(text.to_owned(), line, col, QueryKind::Definition));
    if let Some(answer) = asked {
        // `block_on` waits here, on this thread, for the runtime's answer;
        // the timer is made inside it, where the runtime's clock is.
        let result =
            runtime.block_on(async { tokio::time::timeout(DEFINITION_WAIT, answer).await });
        if let Ok(Ok(Ok(value))) = result {
            // The server's word, even when it is "nowhere" (a built-in):
            // a match by name would only guess.
            return Definitions {
                places: locations_of(&value, here, text),
                by: Some("the language server"),
            };
        }
    }
    let Some(word) = word_at(text, line, col) else {
        return Definitions::default();
    };
    let places = root
        .map(|root| by_name(root, here, &word))
        .unwrap_or_default();
    Definitions {
        places,
        by: Some("the code map, by name"),
    }
}

/// The word (letters, digits, `_`) at or just before column `col` of
/// line `line`.
fn word_at(text: &str, line: usize, col: usize) -> Option<String> {
    let chars: Vec<char> = text.split('\n').nth(line)?.chars().collect();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let at = col.min(chars.len());
    let mut start = at;
    while start > 0 && is_word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at;
    while end < chars.len() && is_word(chars[end]) {
        end += 1;
    }
    (start < end).then(|| chars[start..end].iter().collect())
}

/// The places a server's definition answer gives: one location, a list of
/// them, or a list of "links" (`targetUri` and `targetSelectionRange`,
/// the name itself, where `targetRange` is the whole definition).
fn locations_of(answer: &Value, here: &Path, text: &str) -> Vec<Location> {
    let list = match answer {
        Value::Array(list) => list.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    };
    list.iter()
        .filter_map(|place| {
            let uri = place["uri"].as_str().or(place["targetUri"].as_str())?;
            let range = if place.get("targetSelectionRange").is_some() {
                &place["targetSelectionRange"]
            } else if place.get("range").is_some() {
                &place["range"]
            } else {
                &place["targetRange"]
            };
            let path = url::Url::parse(uri).ok()?.to_file_path().ok()?;
            // Columns come in UTF-16 units: counted again in characters
            // on the line they are on, read from the file (or from the
            // text here, which may be unsaved).
            let file_text = if same_file(&path, here) {
                text.to_owned()
            } else {
                std::fs::read_to_string(&path).unwrap_or_default()
            };
            let pos = |p: &Value| {
                let line = p["line"].as_u64().unwrap_or(0) as usize;
                let units = p["character"].as_u64().unwrap_or(0) as usize;
                let line_text = file_text.split('\n').nth(line).unwrap_or("");
                Pos::new(line, char_column(line_text, units))
            };
            Some(Location {
                editor: path.display().to_string(),
                span: Span::new(pos(&range["start"]), pos(&range["end"])),
            })
        })
        .collect()
}

/// Whether two paths are the same file (links and `..` resolved).
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The definitions the code map knows by this name, each at the name on
/// its line; one in the file `here` first.
fn by_name(root: &Path, here: &Path, word: &str) -> Vec<Location> {
    let map = crate::codemap::shared(root);
    let Ok(report) = map.name_report(word) else {
        return Vec::new();
    };
    let mut places: Vec<Location> = report
        .defs
        .iter()
        .filter_map(|&i| {
            let def = map.defs.get(i)?;
            let path = root.join(map.rel(def.file));
            let line = def.line.checked_sub(1)?;
            let text = std::fs::read_to_string(&path).ok()?;
            let line_text = text.split('\n').nth(line)?;
            // The name where it stands on the line as a word of its own
            // (`func reload(` finds `reload`, not the start of `reloads`).
            let start = whole_word_column(line_text, &def.name).unwrap_or(0);
            let end = start + def.name.chars().count();
            Some(Location {
                editor: path.display().to_string(),
                span: Span::new(Pos::new(line, start), Pos::new(line, end)),
            })
        })
        .collect();
    // Stable: the code map's order otherwise.
    places.sort_by_key(|place| !same_file(Path::new(&place.editor), here));
    places
}

/// The column (in characters) where `word` first stands on `line` as a
/// whole word.
fn whole_word_column(line: &str, word: &str) -> Option<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<char> = line.chars().collect();
    let wanted: Vec<char> = word.chars().collect();
    (0..chars.len()).find(|&i| {
        chars[i..].starts_with(&wanted)
            && (i == 0 || !is_word(chars[i - 1]))
            && chars.get(i + wanted.len()).is_none_or(|&c| !is_word(c))
    })
}

/// The completions in a server's answer: a list, or `{ items: [...] }`.
/// In the server's order (its `sortText`), at most `MOST_ITEMS`.
pub fn completion_items(result: &Value) -> Vec<CompletionItem> {
    let list = result
        .as_array()
        .or_else(|| result["items"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut items: Vec<(String, CompletionItem)> = list
        .iter()
        .filter_map(|item| {
            let label = item["label"].as_str()?.trim().to_owned();
            // What goes in: the edit's text, else the insert text, else
            // the label. Format 2 is a snippet (`${1:name}`), which this
            // editor cannot step through: its placeholders are kept as
            // plain text.
            let insert = item["textEdit"]["newText"]
                .as_str()
                .or_else(|| item["insertText"].as_str())
                .unwrap_or(&label)
                .to_owned();
            let insert = if item["insertTextFormat"] == 2 {
                plain_snippet(&insert)
            } else {
                insert
            };
            let sort = item["sortText"].as_str().unwrap_or(&label).to_owned();
            let completion = CompletionItem::new(label)
                .insert(insert)
                .detail(item["detail"].as_str().unwrap_or("").trim())
                .kind(item_kind(item["kind"].as_u64().unwrap_or(0)));
            Some((sort, completion))
        })
        .collect();
    // `sort_by` keeps the server's order among equal keys.
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items
        .into_iter()
        .map(|(_, item)| item)
        .take(MOST_ITEMS)
        .collect()
}

/// The protocol's kinds of completion (numbers), in egui-pop's fewer.
fn item_kind(kind: u64) -> ItemKind {
    match kind {
        2 => ItemKind::Method,
        3 | 4 => ItemKind::Function, // function, constructor
        5 | 10 => ItemKind::Field,   // field, property
        6 => ItemKind::Variable,
        7 | 8 | 13 | 22 | 25 => ItemKind::Type, // class, interface, enum, struct, type parameter
        9 => ItemKind::Module,
        14 => ItemKind::Keyword,
        15 => ItemKind::Snippet,
        20 | 21 => ItemKind::Constant, // enum member, constant
        _ => ItemKind::Text,
    }
}

/// A snippet as plain text: `${1:name}` becomes `name`, and the tab
/// stops (`$0`, `$1`) go.
fn plain_snippet(snippet: &str) -> String {
    let mut out = String::new();
    let mut chars = snippet.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // An escaped character stands for itself.
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '$' if chars.peek() == Some(&'{') => {
                chars.next();
                // Skip the number and the colon; keep the placeholder up
                // to its closing brace.
                while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                    chars.next();
                }
                if chars.peek() == Some(&':') {
                    chars.next();
                }
                let mut depth = 1;
                let mut inner = String::new();
                for c in chars.by_ref() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    inner.push(c);
                }
                // A placeholder can hold another: made plain the same way.
                out.push_str(&plain_snippet(&inner));
            }
            '$' if chars.peek().is_some_and(|c| c.is_ascii_digit()) => {
                while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                    chars.next();
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// What a hover answer says, for the editor's hover box: its first code
/// block (a signature, a type) in the code font, the rest as text. `line`
/// is the text of line `at_line`, to turn the answer's range (counted in
/// UTF-16) into characters.
pub fn hover_of(result: &Value, at_line: usize, line: &str) -> Option<Hover> {
    let contents = &result["contents"];
    // The answer is a `{kind, value}`, a plain string, a `{language,
    // value}`, or a list of those.
    let piece = |v: &Value| -> String {
        if let Some(s) = v.as_str() {
            s.to_owned()
        } else if let Some(language) = v["language"].as_str() {
            format!("```{language}\n{}\n```", v["value"].as_str().unwrap_or(""))
        } else {
            v["value"].as_str().unwrap_or("").to_owned()
        }
    };
    let markdown = match contents.as_array() {
        Some(list) => list.iter().map(piece).collect::<Vec<_>>().join("\n\n"),
        None => piece(contents),
    };
    let (code, text) = split_hover(&markdown);
    let text = tidy_docs(&text);
    if code.is_none() && text.is_empty() {
        return None;
    }
    // The range it is about, on the hovered line only.
    let span = result["range"].as_object().and_then(|range| {
        let start = &range["start"];
        let end = &range["end"];
        let on_line = |p: &Value| p["line"].as_u64() == Some(at_line as u64);
        // An empty range (Godot gives one) marks no word: leave it out.
        if !(on_line(start) && on_line(end)) || start == end {
            return None;
        }
        let col = |p: &Value| char_column(line, p["character"].as_u64().unwrap_or(0) as usize);
        Some(Span::new(
            Pos::new(at_line, col(start)),
            Pos::new(at_line, col(end)),
        ))
    });
    Some(Hover { text, code, span })
}

/// A hover's Markdown cut in two: the code blocks before the first rule
/// (`---`), which say what the thing is (its module, its signature), to
/// be shown in the code font; and the rest (its documentation), with the
/// rules and the fences dropped. With no code before a rule, all of it
/// is text, except a first paragraph indented with tabs: Godot's way of
/// giving the signature.
fn split_hover(markdown: &str) -> (Option<String>, String) {
    let (code, text) = split_fenced(markdown);
    if code.is_some() {
        return (code, text);
    }
    // Markdown's other way to write code: lines indented by a tab. Read
    // from the Markdown as given (the text above has been trimmed).
    let lines: Vec<&str> = markdown
        .lines()
        .skip_while(|l| l.trim().is_empty())
        .collect();
    let indented = lines.iter().take_while(|l| l.starts_with('\t')).count();
    // A whole paragraph of them: what follows is a blank line, or nothing.
    let whole = lines.get(indented).is_none_or(|l| l.trim().is_empty());
    if indented > 0 && whole {
        let code: Vec<&str> = lines[..indented].iter().map(|l| &l[1..]).collect();
        let (_, rest) = split_fenced(&lines[indented..].join("\n"));
        return (Some(code.join("\n").trim().to_owned()), rest);
    }
    (None, text)
}

/// `split_hover` for code in fences (```): rust-analyzer's way.
fn split_fenced(markdown: &str) -> (Option<String>, String) {
    let mut code: Vec<&str> = Vec::new();
    let mut text: Vec<&str> = Vec::new();
    let mut in_fence = false;
    let mut past_rule = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && line.trim() == "---" {
            past_rule = true;
            continue;
        }
        if in_fence && !past_rule {
            code.push(line);
        } else {
            text.push(line);
        }
    }
    let code = code.join("\n").trim().to_owned();
    let code = (!code.is_empty()).then_some(code);
    (code, text.join("\n").trim().to_owned())
}

/// The most lines of documentation a hover shows; the rest is cut, with
/// "…" (a type's whole documentation can run to pages).
const MOST_DOC_LINES: usize = 12;

/// Documentation as plain text for the hover box, which does not draw
/// Markdown: a link `[text](address)` is its text, a link to a name
/// (`[`Name`]`) the name, and the backticks around code go. Cut at
/// `MOST_DOC_LINES`.
fn tidy_docs(markdown: &str) -> String {
    let chars: Vec<char> = markdown.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            // The text up to the matching `]`.
            if let Some(close) = chars[i + 1..].iter().position(|&c| c == ']') {
                let close = i + 1 + close;
                let text: String = chars[i + 1..close].iter().collect();
                let mut next = close + 1;
                // A link has an address after it, in `(...)`, which is
                // dropped; or names code, in backticks. Anything else
                // (`v[0]`) is not a link and stays as it is.
                let address = (chars.get(next) == Some(&'('))
                    .then(|| chars[next..].iter().position(|&c| c == ')'))
                    .flatten();
                let names_code = text.starts_with('`') && text.ends_with('`');
                if address.is_some() || names_code {
                    if let Some(end) = address {
                        next += end + 1;
                    }
                    out.push_str(&text);
                    i = next;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    let out = out.replace('`', "");
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() > MOST_DOC_LINES {
        let mut cut = lines[..MOST_DOC_LINES].join("\n");
        cut.push_str("\n…");
        cut
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completions_are_read_from_either_form_of_answer() {
        let item = |label: &str, sort: &str, kind: u64| json!({ "label": label, "sortText": sort, "kind": kind, "detail": " fn() " });
        // A bare list, and a list in `items`; sorted by `sortText`.
        let list = json!([item("len", "b", 2), item("is_empty", "a", 2)]);
        let items = completion_items(&list);
        assert_eq!(items[0].label, "is_empty");
        assert_eq!(items[1].label, "len");
        assert_eq!(items[0].kind, ItemKind::Method);
        assert_eq!(items[0].detail, "fn()");
        let wrapped = json!({ "isIncomplete": false, "items": [item("Vec", "a", 22)] });
        let items = completion_items(&wrapped);
        assert_eq!(items[0].kind, ItemKind::Type);
        // What is inserted: the edit's text before the insert text.
        let edited = json!([{
            "label": "push(…)",
            "insertText": "push",
            "textEdit": { "newText": "push(${1:value})$0", "range": {} },
            "insertTextFormat": 2
        }]);
        assert_eq!(completion_items(&edited)[0].text(), "push(value)");
        assert!(completion_items(&Value::Null).is_empty());
    }

    #[test]
    fn hover_docs_are_plain_text() {
        let docs = "The base theme's counterpart\n([`Counterpart`](https://docs.rs/x/enum.Counterpart.html)), \
                    see [`Themes`] and `resolve`.";
        assert_eq!(
            tidy_docs(docs),
            "The base theme's counterpart\n(Counterpart), see Themes and resolve."
        );
        // A `[` that is not a link stays.
        assert_eq!(tidy_docs("let a = v[0];"), "let a = v[0];");
        let long: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        let cut = tidy_docs(&long);
        assert!(cut.ends_with("line 12\n…"), "{cut}");
    }

    #[test]
    fn snippets_become_plain_text() {
        assert_eq!(
            plain_snippet("fn ${1:name}(${2}) {\n    $0\n}"),
            "fn name() {\n    \n}"
        );
        assert_eq!(plain_snippet("vec![${1:${2:a}, b}]"), "vec![a, b]");
        assert_eq!(plain_snippet("cost \\$5"), "cost $5");
    }

    #[test]
    fn a_hover_shows_its_signature_as_code() {
        // rust-analyzer's way: Markdown, a code block, a rule, the docs.
        let answer = json!({
            "contents": {
                "kind": "markdown",
                "value": "```rust\nkognit::lsp\n```\n\n```rust\npub fn utf16_column(line: &str, column: usize) -> usize\n```\n\n---\n\nA column in characters."
            },
            "range": { "start": { "line": 3, "character": 4 }, "end": { "line": 3, "character": 16 } }
        });
        let line = "    utf16_column(x, 1)";
        let hover = hover_of(&answer, 3, line).expect("a hover");
        assert_eq!(
            hover.code.as_deref(),
            Some("kognit::lsp\npub fn utf16_column(line: &str, column: usize) -> usize")
        );
        assert_eq!(hover.text, "A column in characters.");
        assert_eq!(hover.span, Some(Span::new(Pos::new(3, 4), Pos::new(3, 16))));
        // Plain strings, and nothing.
        let plain = hover_of(&json!({ "contents": "i32" }), 0, "").unwrap();
        assert_eq!((plain.code, plain.text.as_str()), (None, "i32"));
        assert!(hover_of(&json!({ "contents": "" }), 0, "").is_none());
        assert!(hover_of(&Value::Null, 0, "").is_none());

        // Godot's way (its real answer for a function in OFR, 2026-11-14):
        // the signature indented by a tab, the docs, and a link to where
        // it is defined; and an empty range.
        let godot = json!({
            "contents": { "kind": "markdown", "value": "\tfunc sync_music(effective_depth: int, at_home: bool = false) -> void\n\nSelects the generated ambience.\n\nDefined in [res://src/audio/sound_deck.gd](file:///home/me/ofr/src/audio/sound_deck.gd)" },
            "range": { "start": { "line": 3, "character": 9 }, "end": { "line": 3, "character": 9 } }
        });
        let hover = hover_of(&godot, 3, "\t\tsound.sync_music(1)").expect("a hover");
        assert_eq!(
            hover.code.as_deref(),
            Some("func sync_music(effective_depth: int, at_home: bool = false) -> void")
        );
        assert_eq!(
            hover.text,
            "Selects the generated ambience.\n\nDefined in res://src/audio/sound_deck.gd"
        );
        assert_eq!(hover.span, None);
    }

    #[test]
    fn columns_convert_between_characters_and_utf16() {
        // `é` is one unit, `🦀` two.
        let line = "é🦀x";
        assert_eq!(crate::lsp::utf16_column(line, 2), 3);
        assert_eq!(char_column(line, 3), 2);
        assert_eq!(char_column(line, 99), 3);
    }

    /// A project whose kognit.toml names the fake server
    /// (`tools/fake-lsp.py`) for `.rs` files, with one file in it.
    fn fake_project(name: &str, code: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("kognit-lsp-assist-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let server =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fake-lsp.py");
        let toml = format!(
            "[language_servers.rust]\ncommand = \"python3\"\nargs = [{:?}]\nextensions = [\"rs\"]\n",
            server.canonicalize().unwrap().display().to_string()
        );
        std::fs::write(dir.join(crate::workspace::PROJECT_CONFIG), toml).unwrap();
        let file = dir.join("main.rs");
        std::fs::write(&file, code).unwrap();
        (dir, file)
    }

    /// Ask `ask` with a reply kept here, and wait for the answer.
    fn answer_of<T>(request: &Request, ask: impl FnOnce(Reply<T>)) -> Option<T> {
        let (answer, reply) = assist::reply_here(request);
        ask(reply);
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < until {
            if let Some(value) = answer.take() {
                return Some(value);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn completion_and_hover_come_from_the_running_server() {
        let code = "fn reload_all() {}\nfn main() {\n    rel\n}\n";
        let (dir, file) = fake_project("live", code);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let live = crate::lsp::Live::for_file(&dir, &file).expect("the project names a server");
        let state = egui_pop_editors::EditorState::new("main.rs", code);
        let request = |line, col, trigger| Request {
            id: assist::RequestId(1),
            editor: "main.rs".into(),
            state: state.clone(),
            version: state.version(),
            at: Pos::new(line, col),
            trigger,
        };
        let typing = request(2, 7, assist::Trigger::Typing);

        // Not running: the file's words, and no hover.
        let up = || crate::lsp::project_servers(&dir)[0].running;
        assert!(!up());
        // What starting it by itself would run (`auto_lsp.rs`): the
        // project's name for it and its whole command line.
        let named = crate::lsp::server_of_file(&dir, &file).expect("named for .rs");
        assert_eq!(
            (named.name.as_str(), named.command.as_str()),
            ("rust", "python3")
        );
        assert!(
            named.command_line.starts_with("python3 /")
                && named.command_line.ends_with("fake-lsp.py")
        );
        assert!(!named.running);
        assert!(crate::lsp::server_of_file(&dir, &dir.join("kognit.toml")).is_none());
        let mut provider = LspAssist::new(
            Some(live.clone()),
            Some(dir.clone()),
            runtime.handle().clone(),
        );
        let words = answer_of(&typing, |r| provider.complete(&typing, r)).unwrap();
        assert_eq!(
            words.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["reload_all"]
        );
        let over_main = request(1, 4, assist::Trigger::Explicit);
        assert_eq!(
            answer_of(&over_main, |r| provider.hover(&over_main, r)),
            Some(None)
        );

        // Started (as Tools ▸ Start rust-analyzer does): its answers.
        {
            let _inside = runtime.enter();
            crate::lsp::start_named(&dir, "rust", None).unwrap();
        }
        assert!(up());
        assert!(crate::lsp::server_of_file(&dir, &file).unwrap().running);
        let items = answer_of(&typing, |r| provider.complete(&typing, r)).unwrap();
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["main", "reload_all", "answer_to_everything"]);
        assert_eq!(items[2].kind, ItemKind::Constant);
        let hover = answer_of(&over_main, |r| provider.hover(&over_main, r))
            .flatten()
            .expect("a hover over `main`");
        assert_eq!(hover.code.as_deref(), Some("fn main()"));
        assert_eq!(hover.text, "A fake hover.");
        assert_eq!(hover.span, Some(Span::new(Pos::new(1, 3), Pos::new(1, 7))));

        crate::lsp::stop_folder(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_servers_definition_answer_is_read_in_every_form() {
        let here = std::path::Path::new("/p/main.rs");
        // One location, in this file: its columns read on the text here
        // (the crab is two UTF-16 units and one character).
        let text = "x\nlet 🦀 = reload_all;\n";
        let one = json!({
            "uri": "file:///p/main.rs",
            "range": { "start": { "line": 1, "character": 10 }, "end": { "line": 1, "character": 20 } }
        });
        let found = locations_of(&one, here, text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].editor, "/p/main.rs");
        assert_eq!(found[0].span, Span::new(Pos::new(1, 9), Pos::new(1, 19)));
        // A list, and links (the name is the selection range).
        let link = json!([{
            "targetUri": "file:///p/main.rs",
            "targetRange": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } },
            "targetSelectionRange": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }
        }]);
        let found = locations_of(&link, here, text);
        assert_eq!(found[0].span, Span::new(Pos::new(0, 0), Pos::new(0, 1)));
        assert_eq!(locations_of(&json!([one, one]), here, text).len(), 2);
        // Nowhere.
        assert!(locations_of(&Value::Null, here, text).is_empty());
        assert!(locations_of(&json!([]), here, text).is_empty());
    }

    #[test]
    fn a_name_is_found_as_a_whole_word() {
        assert_eq!(
            word_at("a reload_all(x)", 0, 5).as_deref(),
            Some("reload_all")
        );
        // Just after the word still finds it.
        assert_eq!(
            word_at("a reload_all(x)", 0, 12).as_deref(),
            Some("reload_all")
        );
        // Between two spaces: no word.
        assert_eq!(word_at("a  b", 0, 2), None);
        assert_eq!(word_at("", 0, 0), None);
        assert_eq!(
            whole_word_column("fn reloads() { reload() }", "reload"),
            Some(15)
        );
        assert_eq!(whole_word_column("func reload():", "reload"), Some(5));
        assert_eq!(whole_word_column("reloaded", "reload"), None);
    }

    #[test]
    fn a_definition_comes_from_the_server_else_from_the_code_map() {
        let code = "fn main() {\n    reload_all();\n}\nfn reload_all() {}\n";
        let (dir, file) = fake_project("definition", code);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let live = crate::lsp::Live::for_file(&dir, &file).unwrap();
        // `reload_all` on line 1, column 6.
        let ask = |live: Option<&crate::lsp::Live>, at| {
            find_definition(live, Some(&dir), runtime.handle(), &file, code, at)
        };
        let reload = Span::new(Pos::new(3, 3), Pos::new(3, 13));

        // No server running: the code map, by the name.
        let found = ask(Some(&live), (1, 6));
        assert_eq!(found.by, Some("the code map, by name"));
        assert_eq!(found.places.len(), 1);
        assert!(same_file(
            std::path::Path::new(&found.places[0].editor),
            &file
        ));
        assert_eq!(found.places[0].span, reload);

        // Running: the server's answer.
        {
            let _inside = runtime.enter();
            crate::lsp::start_named(&dir, "rust", None).unwrap();
        }
        let found = ask(Some(&live), (1, 6));
        assert_eq!(found.by, Some("the language server"));
        assert_eq!(found.places[0].span, reload);
        // The server knows nothing of `println`: its "nowhere" stands;
        // the code map is not asked to guess.
        let found = ask(Some(&live), (2, 0));
        assert_eq!(found.by, Some("the language server"));
        assert!(found.places.is_empty());
        // Blank space: nothing to look for.
        let none = ask(None, (2, 5));
        assert!(none.places.is_empty());

        crate::lsp::stop_folder(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
