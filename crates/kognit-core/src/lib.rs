//! # kognit-core
//!
//! The editor's model layer. Everything in here is plain data and plain
//! functions: no GUI, no threads, no network. That makes it trivially
//! testable (`cargo test -p kognit-core`) and means the GUI and the AI layer
//! both talk to the *same* document API, so an edit made by Claude goes
//! through exactly the same code path as an edit typed by you.
//!
//! Layout:
//! - [`document`] - the [`Document`] type: text, file path, dirty flag, undo/redo.
//! - [`edit`]     - the [`Edit`] value type (replace a range with new text).
//! - [`diff`]     - [`DiffReview`]: line-level hunks between two texts, each of
//!   which can be accepted or rejected independently.

pub mod diff;
pub mod document;
pub mod edit;

pub use diff::{Decision, DiffLine, DiffReview, Hunk, LineKind};
pub use document::Document;
pub use edit::{Edit, EditError};
