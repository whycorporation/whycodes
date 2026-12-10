//! Keeps keys the user was already typing from answering a permission or
//! question prompt that opened under their fingers.
//!
//! A prompt can open at any moment of a running turn. Without this, the
//! Enter that was meant to queue a follow-up message approved the tool call
//! instead, before the prompt was even painted.

use std::time::{Duration, Instant};

/// A key this recent means the user is still typing.
const TYPING: Duration = Duration::from_millis(500);
/// How long a prompt opened mid-typing ignores answer keys.
const HOLD: Duration = Duration::from_millis(600);

/// Status line shown when a key is ignored.
pub(crate) const HELD_NOTE: &str = "You were typing — press the key again to answer";

/// When the user last typed outside a prompt, and until when the open
/// prompt ignores answers.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct TypeAhead {
    last_key: Option<Instant>,
    hold_until: Option<Instant>,
}

impl TypeAhead {
    /// A key was typed outside a permission or question prompt.
    pub(crate) fn typed_at(&mut self, now: Instant) {
        self.last_key = Some(now);
    }

    /// Enter sent what was typed: no key is in flight any more.
    pub(crate) fn submitted(&mut self) {
        self.last_key = None;
    }

    /// A prompt opened: hold its answers when the user typed just before.
    pub(crate) fn prompt_opened_at(&mut self, now: Instant) {
        let typing = self
            .last_key
            .is_some_and(|key| now.duration_since(key) < TYPING);
        self.hold_until = typing.then(|| now + HOLD);
    }

    /// Whether a key pressed at `now` must not answer the open prompt.
    pub(crate) fn holds_at(&self, now: Instant) -> bool {
        self.hold_until.is_some_and(|until| now < until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_opened_while_typing_holds_answers_briefly() {
        let start = Instant::now();
        let mut guard = TypeAhead::default();
        // Nobody typed: the prompt answers at once.
        guard.prompt_opened_at(start);
        assert!(!guard.holds_at(start));

        // Typed 100 ms before the prompt: answers wait out the hold.
        guard.typed_at(start);
        let opened = start + Duration::from_millis(100);
        guard.prompt_opened_at(opened);
        assert!(guard.holds_at(opened));
        assert!(guard.holds_at(opened + HOLD - Duration::from_millis(1)));
        assert!(!guard.holds_at(opened + HOLD));

        // Typed, then sent with Enter: nothing is in flight, so no hold.
        guard.typed_at(opened);
        guard.submitted();
        guard.prompt_opened_at(opened);
        assert!(!guard.holds_at(opened));

        // Typed long before the prompt: no hold, and an earlier one is cleared.
        guard.typed_at(start);
        guard.prompt_opened_at(start + TYPING);
        assert!(!guard.holds_at(start + TYPING));
    }
}
