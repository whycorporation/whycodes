//! Wall-clock budget for one unattended turn (`generate --time-limit`).
//!
//! A run that is killed from outside leaves whatever is on disk at that
//! moment. The model cannot see a clock, so it plans as if time were free and
//! is often cut off before it wrote the first version of what was asked for.
//! It is told the budget up front and what is left at a few marks.

use std::time::{Duration, Instant};

/// Shares of the budget (percent) after which the model is told what is left.
const MARKS: [u32; 3] = [50, 75, 90];

/// Which notes about the budget the model has had this turn.
#[derive(Debug, Clone)]
pub struct TimeNotes {
    started: Instant,
    total: Duration,
    /// Notes given so far: the opening one, then one per mark.
    told: usize,
}

impl TimeNotes {
    pub fn new(started: Instant, total: Duration) -> Self {
        Self {
            started,
            total,
            told: 0,
        }
    }

    /// What to tell the model before the next step, when a new mark passed.
    /// Marks skipped by one long step give a single note.
    pub fn due(&mut self, now: Instant) -> Option<String> {
        let spent = now.saturating_duration_since(self.started);
        let passed = 1 + MARKS
            .iter()
            .filter(|&&mark| spent * 100 >= self.total * mark)
            .count();
        if passed <= self.told {
            return None;
        }
        let first = self.told == 0;
        self.told = passed;
        let left = self.total.saturating_sub(spent).as_secs_f64().round();
        Some(if passed > MARKS.len() {
            format!(
                "[time limit] {left} s left. Make sure every file or result the task asks for \
                 exists now with the best you have, then stop."
            )
        } else if first {
            format!(
                "[time limit] This run ends in {left} s, finished or not. Write a first complete \
                 version of what the task asks for early, then improve it. Give commands that may \
                 run long a timeout that fits."
            )
        } else {
            format!(
                "[time limit] {left} s left. If a file or result the task asks for does not exist \
                 yet, write the best version you have now, then go on."
            )
        })
    }
}

/// Shown in place of an answer when the limit ended the turn.
pub fn stopped_note(limit: Duration) -> String {
    format!(
        "Stopped at the time limit ({} s) before a final answer; raise --time-limit to let it finish.",
        limit.as_secs()
    )
}

#[cfg(test)]
#[path = "time_limit_tests.rs"]
mod tests;
