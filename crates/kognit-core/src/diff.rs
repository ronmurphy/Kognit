//! Reviewable diffs.
//!
//! When the AI finishes a turn we have two texts: the document as it was when
//! the user pressed Send (`before`) and the AI's final version (`after`). A
//! [`DiffReview`] splits the difference into [`Hunk`]s, each of which the user
//! can accept or reject. [`DiffReview::merged_text`] then produces the text
//! with exactly the accepted hunks applied.
//!
//! The diff is line based, like `git diff`, because that is what people are
//! used to reading. It is computed with the `similar` crate.

use std::ops::Range;

use similar::{ChangeTag, TextDiff};

/// How many unchanged lines to show around each change.
const CONTEXT_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Line text without its trailing newline.
    pub text: String,
}

/// One contiguous region of change, plus a little context either side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// Line range in `before` this hunk covers (including context lines).
    pub old_range: Range<usize>,
    /// The matching line range in `after`.
    pub new_range: Range<usize>,
    pub lines: Vec<DiffLine>,
    pub decision: Decision,
}

impl Hunk {
    pub fn added(&self) -> usize {
        self.lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .count()
    }
    pub fn removed(&self) -> usize {
        self.lines
            .iter()
            .filter(|l| l.kind == LineKind::Removed)
            .count()
    }

    /// One line saying where this change is and how it starts, for telling
    /// its author which change was reverted: `lines 12-14, starting
    /// "+ let x = 1;"`. The numbers are 1-based lines of `after` (the
    /// author's version), without the context lines around the change.
    pub fn summary(&self) -> String {
        // Show an added line if there is one (the author wrote it), else
        // the first removed line.
        let shown = if self.added() > 0 {
            LineKind::Added
        } else {
            LineKind::Removed
        };
        // Walk the hunk, counting lines of `after`: context and added
        // lines are in it, removed lines are not.
        let mut line = self.new_range.start + 1; // 1-based
        let mut first: Option<usize> = None;
        let mut last = line;
        let mut start_text: Option<String> = None;
        for l in &self.lines {
            if l.kind != LineKind::Context {
                first.get_or_insert(line);
                last = line;
            }
            if l.kind == shown && start_text.is_none() {
                let sign = if shown == LineKind::Added { '+' } else { '-' };
                // Long lines are cut: this is a pointer, not the change.
                let short: String = l.text.trim().chars().take(60).collect();
                start_text = Some(format!("{sign} {short}"));
            }
            if l.kind != LineKind::Removed {
                line += 1;
            }
        }
        let first = first.unwrap_or(line);
        let place = if self.added() == 0 {
            // Only removals: nothing of it is in `after`.
            format!("at line {first}")
        } else if first == last {
            format!("line {first}")
        } else {
            format!("lines {first}-{last}")
        };
        format!("{place}, starting \"{}\"", start_text.unwrap_or_default())
    }
}

#[derive(Debug, Clone)]
pub struct DiffReview {
    before: String,
    after: String,
    pub hunks: Vec<Hunk>,
}

impl DiffReview {
    pub fn new(before: impl Into<String>, after: impl Into<String>) -> Self {
        let before = before.into();
        let after = after.into();
        let hunks = compute_hunks(&before, &after);
        Self {
            before,
            after,
            hunks,
        }
    }

    pub fn before(&self) -> &str {
        &self.before
    }

    pub fn after(&self) -> &str {
        &self.after
    }

    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }

    pub fn set_all(&mut self, decision: Decision) {
        for h in &mut self.hunks {
            h.decision = decision;
        }
    }

    pub fn count(&self, decision: Decision) -> usize {
        self.hunks.iter().filter(|h| h.decision == decision).count()
    }

    /// `before` with every *accepted* hunk applied. Pending hunks count as
    /// rejected, so call `set_all` or decide each one first.
    ///
    /// Works by walking `before` line by line: outside hunks copy the old
    /// lines; inside an accepted hunk copy the new lines instead. Because
    /// hunks are disjoint and sorted, one pass is enough.
    pub fn merged_text(&self) -> String {
        // `split_inclusive` keeps the '\n' on each line, so joining the
        // pieces back together reproduces the text byte for byte.
        let old: Vec<&str> = self.before.split_inclusive('\n').collect();
        let new: Vec<&str> = self.after.split_inclusive('\n').collect();

        let mut out = String::with_capacity(self.after.len().max(self.before.len()));
        let mut cursor = 0;
        for h in &self.hunks {
            out.extend(old[cursor..h.old_range.start].iter().copied());
            if h.decision == Decision::Accepted {
                out.extend(new[h.new_range.clone()].iter().copied());
            } else {
                out.extend(old[h.old_range.clone()].iter().copied());
            }
            cursor = h.old_range.end;
        }
        out.extend(old[cursor..].iter().copied());
        out
    }
}

fn compute_hunks(before: &str, after: &str) -> Vec<Hunk> {
    let diff = TextDiff::from_lines(before, after);
    let mut hunks = Vec::new();

    // `grouped_ops` clusters nearby changes and pads each cluster with
    // `CONTEXT_LINES` of unchanged lines, exactly like a unified diff.
    for group in diff.grouped_ops(CONTEXT_LINES) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let old_range = first.old_range().start..last.old_range().end;
        let new_range = first.new_range().start..last.new_range().end;

        let mut lines = Vec::new();
        for op in &group {
            for change in diff.iter_changes(op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => LineKind::Context,
                    ChangeTag::Delete => LineKind::Removed,
                    ChangeTag::Insert => LineKind::Added,
                };
                lines.push(DiffLine {
                    kind,
                    text: change.value().trim_end_matches(['\n', '\r']).to_owned(),
                });
            }
        }
        // Skip a group that is somehow all context (shouldn't happen).
        if lines.iter().all(|l| l.kind == LineKind::Context) {
            continue;
        }
        hunks.push(Hunk {
            old_range,
            new_range,
            lines,
            decision: Decision::Pending,
        });
    }
    debug_assert!(hunks_are_disjoint(&hunks));
    hunks
}

fn hunks_are_disjoint(hunks: &[Hunk]) -> bool {
    hunks
        .windows(2)
        .all(|w| w[0].old_range.end <= w[1].old_range.start)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE: &str =
        "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\n";

    #[test]
    fn identical_texts_have_no_hunks() {
        assert!(DiffReview::new(BEFORE, BEFORE).is_empty());
    }

    #[test]
    fn a_hunk_says_where_it_is_and_how_it_starts() {
        // A replaced line, two added lines, and a removed line, far apart.
        let before = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk\nl\nm\nn\no\np\nq\nr\ns\nt\n";
        let after = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nnew 1\nnew 2\nk\nl\nm\nn\no\np\nq\nr\nt\n";
        let r = DiffReview::new(before, after);
        let said: Vec<String> = r.hunks.iter().map(Hunk::summary).collect();
        assert_eq!(
            said,
            [
                "line 2, starting \"+ B\"",
                "lines 11-12, starting \"+ new 1\"",
                "at line 21, starting \"- s\"",
            ]
        );
    }

    #[test]
    fn far_apart_changes_become_separate_hunks() {
        let after = BEFORE
            .replace("line 1\n", "LINE 1\n")
            .replace("line 10\n", "LINE 10\n");
        let r = DiffReview::new(BEFORE, &after);
        assert_eq!(r.hunks.len(), 2);
        assert_eq!(r.hunks[0].removed(), 1);
        assert_eq!(r.hunks[0].added(), 1);
    }

    #[test]
    fn accept_all_reproduces_after_and_reject_all_reproduces_before() {
        let after = BEFORE
            .replace("line 1\n", "LINE 1\n")
            .replace("line 10\n", "LINE 10\nline 11\n");
        let mut r = DiffReview::new(BEFORE, &after);
        r.set_all(Decision::Accepted);
        assert_eq!(r.merged_text(), after);
        r.set_all(Decision::Rejected);
        assert_eq!(r.merged_text(), BEFORE);
    }

    #[test]
    fn partial_acceptance_applies_only_chosen_hunks() {
        let after = BEFORE
            .replace("line 1\n", "LINE 1\n")
            .replace("line 10\n", "LINE 10\n");
        let mut r = DiffReview::new(BEFORE, &after);
        r.hunks[0].decision = Decision::Rejected;
        r.hunks[1].decision = Decision::Accepted;
        assert_eq!(r.merged_text(), BEFORE.replace("line 10\n", "LINE 10\n"));
    }

    #[test]
    fn handles_missing_trailing_newline_and_whole_rewrite() {
        let r = DiffReview::new("a\nb", "x\ny\nz");
        assert_eq!(r.hunks.len(), 1);
        let mut r = r;
        r.set_all(Decision::Accepted);
        assert_eq!(r.merged_text(), "x\ny\nz");
    }

    #[test]
    fn insertion_into_empty_document() {
        let mut r = DiffReview::new("", "hello\nworld\n");
        assert_eq!(r.hunks.len(), 1);
        assert_eq!(r.hunks[0].added(), 2);
        r.set_all(Decision::Accepted);
        assert_eq!(r.merged_text(), "hello\nworld\n");
    }
}
