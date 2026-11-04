//! A single, reversible text edit.
//!
//! An [`Edit`] says "replace characters `start..end` with `text`". Every
//! change to a document, whether typed, pasted, or made by the AI, can be
//! expressed as one of these. Storing edits (rather than whole-document
//! snapshots) is what makes undo cheap.
//!
//! Indices are in **chars**, not bytes. Rust strings are UTF-8, so a byte
//! index can land in the middle of a multi-byte character and panic when you
//! slice. Char indices are safe to hand to an LLM or display to a user.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Replace the char range `start..end` with `text`.
///
/// An insertion is an `Edit` where `start == end`.
/// A deletion is an `Edit` where `text` is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

impl Edit {
    pub fn new(start: usize, end: usize, text: impl Into<String>) -> Self {
        Self {
            start,
            end,
            text: text.into(),
        }
    }

    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Self::new(at, at, text)
    }

    pub fn delete(start: usize, end: usize) -> Self {
        Self::new(start, end, "")
    }

    /// Replace the *whole* document with `text`.
    pub fn replace_all(current_char_len: usize, text: impl Into<String>) -> Self {
        Self::new(0, current_char_len, text)
    }

    /// Apply this edit to `content`, returning the inverse edit that undoes it.
    ///
    /// This is the one place in the codebase that mutates document text.
    /// Returning the inverse is the trick behind undo: to undo, apply the
    /// inverse; to redo, apply the inverse of the inverse.
    pub fn apply(&self, content: &mut String) -> Result<Edit, EditError> {
        let char_len = content.chars().count();
        if self.start > self.end {
            return Err(EditError::InvertedRange {
                start: self.start,
                end: self.end,
            });
        }
        if self.end > char_len {
            return Err(EditError::OutOfBounds {
                end: self.end,
                len: char_len,
            });
        }

        // Convert char offsets to byte offsets. `char_indices` walks the
        // string once; for an editor the size of a source file this is fine.
        // (A rope would make this O(log n). See ARCHITECTURE.md.)
        let start_byte = char_to_byte(content, self.start);
        let end_byte = char_to_byte(content, self.end);

        let removed: String = content[start_byte..end_byte].to_owned();
        content.replace_range(start_byte..end_byte, &self.text);

        let inserted_len = self.text.chars().count();
        Ok(Edit {
            start: self.start,
            end: self.start + inserted_len,
            text: removed,
        })
    }
}

/// Byte offset of the `char_idx`-th character. If `char_idx == len`, returns
/// the string's byte length (one past the end), which is what slicing needs.
pub fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EditError {
    #[error("edit range {start}..{end} is inverted (start > end)")]
    InvertedRange { start: usize, end: usize },
    #[error("edit end {end} is past the end of the document (len {len})")]
    OutOfBounds { end: usize, len: usize },
    #[error("text to replace was not found in the document")]
    NotFound,
    #[error("text to replace occurs {count} times; it must be unique")]
    Ambiguous { count: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_and_undo() {
        let mut s = String::from("hello world");
        let e = Edit::insert(5, ",");
        let inverse = e.apply(&mut s).unwrap();
        assert_eq!(s, "hello, world");
        inverse.apply(&mut s).unwrap();
        assert_eq!(s, "hello world");
    }

    #[test]
    fn works_with_multibyte_chars() {
        // 'é' is 2 bytes in UTF-8; char indices must still line up.
        let mut s = String::from("café au lait");
        let e = Edit::new(0, 4, "thé");
        e.apply(&mut s).unwrap();
        assert_eq!(s, "thé au lait");
    }

    #[test]
    fn rejects_out_of_bounds() {
        let mut s = String::from("abc");
        assert_eq!(
            Edit::delete(0, 10).apply(&mut s),
            Err(EditError::OutOfBounds { end: 10, len: 3 })
        );
    }
}
