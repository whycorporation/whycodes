//! A reply that announces a next step and then stops.
//!
//! Models sometimes end a step with "Now I'll run the tests:" and no tool
//! call, so the turn ends before the announced work and the user has to type
//! "continue". Detection is by shape, not by word lists:
//!
//! - the last line ends with a colon or an ellipsis: it introduces something,
//!   and nothing follows it;
//! - or no tool has run this turn, the request was not small talk, and the
//!   whole reply is one short sentence ("Let me check the file first.").
//!
//! On 336 recorded end-of-turn replies these two rules matched 12, and every
//! one was an announcement left undone.

/// A one-sentence reply longer than this is an answer, not an announcement.
const SHORT_REPLY_CHARS: usize = 80;

/// The note sent once when [`announces_unfinished_step`] holds.
pub(crate) const STALL_NOTE: &str = "Your reply announced a next step but made no tool call, so \
     nothing ran. If you meant to do it, make the tool call now. If you are finished or need the \
     user, give your final answer without repeating the announcement.";

/// Whether `reply`, which ended a step without a tool call, announces work
/// it did not do. `tools_ran` covers the whole user turn; `small_talk` is the
/// request's classification (a greeting gets a short answer on purpose).
pub(crate) fn announces_unfinished_step(reply: &str, tools_ran: bool, small_talk: bool) -> bool {
    let reply = reply.trim();
    let last = reply
        .lines()
        .next_back()
        .unwrap_or_default()
        .trim_end_matches(['*', '_', '`', ' ']);
    if last.ends_with([':', '…']) || last.ends_with("...") {
        return true;
    }
    !tools_ran && !small_talk && is_one_short_sentence(reply)
}

/// One line, at most [`SHORT_REPLY_CHARS`], ending in a full stop, with no
/// question and no earlier sentence break.
fn is_one_short_sentence(reply: &str) -> bool {
    let Some(body) = reply.strip_suffix('.') else {
        return false;
    };
    reply.chars().count() <= SHORT_REPLY_CHARS
        && !body.contains(['\n', '?'])
        && ![". ", "! "].iter().any(|stop| body.contains(stop))
}

#[cfg(test)]
mod tests {
    use super::announces_unfinished_step as stalls;

    #[test]
    fn a_last_line_that_introduces_nothing_is_an_announcement() {
        for reply in [
            "Now I'll build and run the tests:",
            "The fix is in.\n\n**Running the suite now:**",
            "Checking the logs…",
            "Waiting for the build...",
            "Şimdi derleyip testleri çalıştırıyorum:\n",
        ] {
            assert!(stalls(reply, true, false), "{reply:?}");
        }
    }

    #[test]
    fn one_short_sentence_before_any_tool_is_an_announcement() {
        assert!(stalls("Let me check the file first.", false, false));
        assert!(stalls(
            "  Önce dosyanın yerini doğrulayayım. ",
            false,
            false
        ));
    }

    #[test]
    fn answers_questions_and_small_talk_are_not() {
        // Work already ran this turn: a short sentence is its summary.
        assert!(!stalls("All three tests pass.", true, false));
        // A greeting gets a short answer on purpose.
        assert!(!stalls("Hi, how's it going.", false, true));
        // A question to the user, a refusal of two sentences, a long answer.
        assert!(!stalls("Which file should I change?", false, false));
        assert!(!stalls("Which one? The first.", false, false));
        assert!(!stalls("No. I won't write that.", false, false));
        assert!(!stalls("Done! Deployed it.", false, false));
        assert!(!stalls(&format!("{}.", "x".repeat(80)), false, false));
        assert!(!stalls("First line\nsecond line.", false, false));
        assert!(!stalls("No full stop at the end", false, false));
        assert!(!stalls("", false, false));
    }
}
