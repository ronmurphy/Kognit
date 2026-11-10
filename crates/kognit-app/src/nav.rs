//! Back and forward: where the cursor has been.
//!
//! Kognit moves the user around a lot: a `path:line` link in the chat, a
//! row in Problems or Changes, the palette, Go to line. Each of those is a
//! *jump*, and before one happens the place being left is remembered here,
//! so Back returns to it and Forward undoes Back, as in a web browser.
//!
//! Only jumps are remembered, not ordinary typing and arrow keys: Back
//! should take one step per decision the user (or the agent's link) made.

use std::path::PathBuf;

/// A place in a file. Untitled documents have no path and are not kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// 1-based line.
    pub line: usize,
}

/// How many places are kept in each direction; the oldest go first.
const MAX_PLACES: usize = 50;

/// The two stacks. Back's top is the place left most recently.
#[derive(Debug, Default)]
pub struct NavHistory {
    back: Vec<Place>,
    forward: Vec<Place>,
}

impl NavHistory {
    /// A jump is about to leave `from`: remember it. Going somewhere new
    /// forgets the forward places, as a browser does when a link is
    /// followed after going back.
    pub fn record(&mut self, from: Place) {
        // The same place twice in a row would make Back seem to do nothing.
        if self.back.last() != Some(&from) {
            push(&mut self.back, from);
        }
        self.forward.clear();
    }

    /// Step back from `current`: the place to go to, if there is one.
    /// `current` becomes the first forward place.
    pub fn go_back(&mut self, current: Option<Place>) -> Option<Place> {
        let mut target = self.back.pop()?;
        // Skip a remembered place that is where the cursor already is.
        if Some(&target) == current.as_ref() {
            target = self.back.pop()?;
        }
        if let Some(current) = current {
            push(&mut self.forward, current);
        }
        Some(target)
    }

    /// Step forward again from `current`, after a Back.
    pub fn go_forward(&mut self, current: Option<Place>) -> Option<Place> {
        let target = self.forward.pop()?;
        if let Some(current) = current {
            push(&mut self.back, current);
        }
        Some(target)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Forget everything (the folder was closed or changed: its places
    /// belong to it).
    pub fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
    }
}

/// Push onto a stack, dropping the oldest entry when it is full.
fn push(stack: &mut Vec<Place>, place: Place) {
    stack.push(place);
    if stack.len() > MAX_PLACES {
        stack.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(file: &str, line: usize) -> Place {
        Place {
            path: PathBuf::from(file),
            line,
        }
    }

    #[test]
    fn back_and_forward_walk_the_jumps_like_a_browser() {
        let mut nav = NavHistory::default();
        assert!(!nav.can_go_back() && !nav.can_go_forward());
        assert_eq!(nav.go_back(Some(at("a", 1))), None);
        // a:10 -> b:5 -> c:7 (two jumps; the cursor is now at c:7).
        nav.record(at("a", 10));
        nav.record(at("b", 5));
        assert_eq!(nav.go_back(Some(at("c", 7))), Some(at("b", 5)));
        assert_eq!(nav.go_back(Some(at("b", 5))), Some(at("a", 10)));
        assert!(!nav.can_go_back());
        // Forward retraces the same steps.
        assert_eq!(nav.go_forward(Some(at("a", 10))), Some(at("b", 5)));
        assert_eq!(nav.go_forward(Some(at("b", 5))), Some(at("c", 7)));
        assert!(!nav.can_go_forward());
        // Back once, then a new jump: the forward places are forgotten.
        assert_eq!(nav.go_back(Some(at("c", 7))), Some(at("b", 5)));
        nav.record(at("b", 5));
        assert!(!nav.can_go_forward());
    }

    #[test]
    fn repeats_are_skipped_and_the_history_is_bounded() {
        let mut nav = NavHistory::default();
        nav.record(at("a", 1));
        nav.record(at("a", 1));
        // Back from the very place remembered goes one further, or nowhere.
        assert_eq!(nav.go_back(Some(at("a", 1))), None);
        for line in 0..(MAX_PLACES + 20) {
            nav.record(at("a", line));
        }
        let mut steps = 0;
        while nav.go_back(None).is_some() {
            steps += 1;
        }
        assert_eq!(steps, MAX_PLACES);
        nav.record(at("a", 1));
        nav.clear();
        assert!(!nav.can_go_back());
    }
}
