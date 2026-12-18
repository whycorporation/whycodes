//! A `read` whose output is already in the conversation, word for word.
//!
//! Models often read the same file range again to "check" it. When the new
//! output is identical to an earlier tool result that is still intact in the
//! session, the new result names that call instead of repeating the text.
//! Matching is on the stored text itself: an edit, a different range, or an
//! earlier copy that was spilled or compacted away all make the texts differ,
//! so the full output is returned again.

use whycodes_core::types::{Message, MessageContent, Role, ToolCall, ToolResult};

/// Shorter results are cheap to repeat and not worth the indirection.
const MIN_COLLAPSE_CHARS: usize = 1_024;

/// Replace each `read` result that repeats an intact earlier result with a
/// note naming that call.
pub(crate) fn collapse_repeated_reads(
    messages: &[Message],
    calls: &[ToolCall],
    results: &mut [ToolResult],
) {
    for result in results.iter_mut() {
        let is_read = calls
            .iter()
            .any(|c| c.id == result.tool_call_id && c.name == "read");
        if !is_read || result.is_error || result.content.len() < MIN_COLLAPSE_CHARS {
            continue;
        }
        if let Some(earlier) = earlier_identical(messages, &result.content) {
            result.content = format!(
                "[unchanged: this output is identical to the result of call {earlier} above, \
                 which is still in context; not repeated]"
            );
        }
    }
}

/// The tool call id of the latest tool message whose text equals `content`.
fn earlier_identical<'a>(messages: &'a [Message], content: &str) -> Option<&'a str> {
    messages
        .iter()
        .rev()
        .find_map(|m| match (&m.role, &m.content) {
            (Role::Tool, MessageContent::Text(text)) if text == content => {
                m.tool_call_id.as_deref()
            }
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        }
    }

    fn tool_message(id: &str, text: &str) -> Message {
        Message {
            role: Role::Tool,
            content: MessageContent::Text(text.into()),
            tool_call_id: Some(id.into()),
            name: None,
            created_at: None,
        }
    }

    fn result(id: &str, content: &str, is_error: bool) -> ToolResult {
        ToolResult {
            tool_call_id: id.into(),
            content: content.into(),
            is_error,
        }
    }

    #[test]
    fn a_repeated_read_names_the_earlier_call() {
        let body = "1: fn main() {}\n".repeat(100);
        let messages = vec![
            tool_message("r1", "something else"),
            tool_message("r2", &body),
        ];
        let mut results = vec![result("r3", &body, false)];
        collapse_repeated_reads(&messages, &[call("r3", "read")], &mut results);
        assert!(results[0].content.contains("call r2 above"), "{results:?}");
    }

    #[test]
    fn changed_short_failed_or_other_tool_output_is_kept() {
        let body = "1: fn main() {}\n".repeat(100);
        let messages = vec![tool_message("r1", &body)];
        let calls = [
            call("a", "read"),
            call("b", "read"),
            call("c", "read"),
            call("d", "bash"),
        ];
        let changed = body.replace("main", "start");
        let mut results = vec![
            result("a", &changed, false),
            result("b", "short", false),
            result("c", &body, true),
            result("d", &body, false),
        ];
        let before: Vec<String> = results.iter().map(|r| r.content.clone()).collect();
        collapse_repeated_reads(&messages, &calls, &mut results);
        let after: Vec<String> = results.iter().map(|r| r.content.clone()).collect();
        assert_eq!(after, before);
    }
}
