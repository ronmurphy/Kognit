//! Markdown bullet lists kept as files that people and agents both edit:
//! `.kognit/memory.md` (the Memory pane) and `TASKLIST.md` (the To do
//! pane).
//!
//! A bullet is a line starting `- ` (or `* `), plus the lines indented two
//! spaces under it. The panes change one bullet at a time and leave every
//! other line of the file as it is, so headings, paragraphs and anything a
//! person wrote by hand survive.

use std::ops::Range;
use std::path::Path;

/// One bullet: its text without the marker (continuation lines joined
/// with '\n', their two-space indent removed), and the lines it spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bullet {
    pub body: String,
    pub lines: Range<usize>,
}

/// The bullets in `text`, in file order.
pub fn bullets(text: &str) -> Vec<Bullet> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        // `let ... else` runs the else branch when the pattern does not
        // match: lines that are not bullets are skipped.
        let Some(first) = lines[i]
            .strip_prefix("- ")
            .or_else(|| lines[i].strip_prefix("* "))
        else {
            i += 1;
            continue;
        };
        let start = i;
        let mut body = first.to_owned();
        i += 1;
        // Continuation lines are indented two spaces under the bullet.
        while let Some(more) = lines.get(i).and_then(|l| l.strip_prefix("  ")) {
            body.push('\n');
            body.push_str(more);
            i += 1;
        }
        out.push(Bullet {
            body,
            lines: start..i,
        });
    }
    out
}

/// `body` written as a bullet: `- ` in front, later lines indented.
pub fn format(body: &str) -> String {
    format!("- {}", body.trim().replace('\n', "\n  "))
}

/// `text` with `lines` replaced by `new` (or removed when it is None).
pub fn splice(text: &str, lines: &Range<usize>, new: Option<&str>) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i == lines.start {
            if let Some(new) = new {
                out.push_str(new);
                out.push('\n');
            }
        }
        if !lines.contains(&i) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Replace the first bullet in the file at `path` whose body `is_target`
/// accepts with `new`, or delete it when `new` is None.
///
/// The file is read again first and the bullet found by its content, not
/// its line number: an agent may have written to the file since the pane
/// last read it, and a line number would then point at a different
/// bullet. Errs if no bullet matches any more.
pub fn change_in_file(
    path: &Path,
    is_target: impl Fn(&str) -> bool,
    new: Option<&str>,
) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let Some(at) = bullets(&text).into_iter().find(|b| is_target(&b.body)) else {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return Err(format!(
            "That item is no longer in {name}; it was changed outside this pane."
        ));
    };
    std::fs::write(path, splice(&text, &at.lines, new)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bullets_keep_continuations_and_skip_other_lines() {
        let text = "# Title\n\n- one\n* two\n  more\nprose\n- three\n";
        let b = bullets(text);
        assert_eq!(b.len(), 3);
        assert_eq!(b[1].body, "two\nmore");
        assert_eq!(b[1].lines, 3..5);
        assert_eq!(format("a\nb"), "- a\n  b");
        assert_eq!(
            splice(text, &b[1].lines, Some("- 2")),
            "# Title\n\n- one\n- 2\nprose\n- three\n"
        );
        assert_eq!(
            splice(text, &b[0].lines, None),
            "# Title\n\n* two\n  more\nprose\n- three\n"
        );
    }
}
