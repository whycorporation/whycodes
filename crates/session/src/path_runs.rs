//! Search hits of one file under one path line, for outgoing requests.
//!
//! `grep -n` and the search tools repeat the path on every hit. In recorded
//! runs that was 5% of all tool output. The request copy states it once, the
//! way `rg --heading` prints it:
//!
//! ```text
//! src/a.rs:3:one          src/a.rs
//! src/a.rs:9:two     ->   3:one
//!                         9:two
//! ```
//!
//! Nothing else changes, and the stored transcript keeps the full lines: the
//! chat view reads them, and a later cut in the middle of a run must not lose
//! the path.

use whycodes_core::types::{ContentBlock, Message, MessageContent, Role};

/// Rewrite the tool results that hold runs of hits. `None` when none does.
pub fn headed_messages(messages: &[Message]) -> Option<Vec<Message>> {
    let mut out: Option<Vec<Message>> = None;
    for (i, msg) in messages.iter().enumerate() {
        if msg.role != Role::Tool {
            continue;
        }
        if let Some(content) = headed_content(&msg.content) {
            out.get_or_insert_with(|| messages.to_vec())[i].content = content;
        }
    }
    out
}

fn headed_content(content: &MessageContent) -> Option<MessageContent> {
    match content {
        MessageContent::Text(text) => headed(text).map(MessageContent::Text),
        MessageContent::Blocks(blocks) => {
            let mut blocks = blocks.clone();
            let mut changed = false;
            for block in &mut blocks {
                if let ContentBlock::Text { text } | ContentBlock::ToolResult { content: text, .. } =
                    block
                    && let Some(new) = headed(text)
                {
                    *text = new;
                    changed = true;
                }
            }
            changed.then_some(MessageContent::Blocks(blocks))
        }
    }
}

/// `text` with each run of two or more hits of one file under its path.
/// Hits must have rising line numbers, so other `name:number:` text stays.
fn headed(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<&str> = Vec::new();
    // Lines before this index are already in `out`.
    let mut done = 0;
    let mut i = 0;
    while i < lines.len() {
        let Some(path) = hit_path(lines[i]) else {
            i += 1;
            continue;
        };
        let (start, end) = run_bounds(&lines, path, i, done);
        if end - start > 1 {
            out.extend(&lines[done..start]);
            out.push(path);
            out.extend(lines[start..end].iter().map(|l| tail(l, path)));
            // A line that would read as one more hit must not join the run.
            if lines
                .get(end)
                .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit()))
            {
                out.push("");
            }
            done = end;
        }
        i = end;
    }
    if done == 0 {
        return None;
    }
    out.extend(&lines[done..]);
    Some(out.join("\n"))
}

/// The run of `path` hits around `at`: context lines (`path-12-text`) before
/// the first match count, and so do `--` separators between two hits.
fn run_bounds(lines: &[&str], path: &str, at: usize, floor: usize) -> (usize, usize) {
    let mut start = at;
    let mut first = line_number(lines[at], path);
    while start > floor {
        let number = line_number(lines[start - 1], path);
        if number.is_none() || number >= first {
            break;
        }
        first = number;
        start -= 1;
    }
    let mut end = at + 1;
    let mut last = line_number(lines[at], path);
    while end < lines.len() {
        let hit = if lines[end] == "--" { end + 1 } else { end };
        let number = lines.get(hit).and_then(|l| line_number(l, path));
        if number.is_none() || number <= last {
            break;
        }
        last = number;
        end = hit + 1;
    }
    (start, end)
}

/// What a hit line says after its path; a separator line stays as it is.
fn tail<'a>(line: &'a str, path: &str) -> &'a str {
    line.strip_prefix(path).map_or(line, |rest| &rest[1..])
}

/// The path of a `path:12:text` or `path:12 a3:text` line.
fn hit_path(line: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(colon) = line[from..].find(':') {
        let at = from + colon;
        let path = &line[..at];
        if path.contains(char::is_whitespace) {
            return None;
        }
        if line_number(line, path).is_some() {
            return looks_like_path(path).then_some(path);
        }
        from = at + 1;
    }
    None
}

/// A file name has a letter in it, and a dot or a slash somewhere.
fn looks_like_path(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    path.starts_with(|c: char| c.is_alphanumeric() || "./_@~\\".contains(c))
        && path.contains(['.', '/', '\\'])
        && name.contains(char::is_alphabetic)
}

/// The line number of a hit or context line of `path`.
fn line_number(line: &str, path: &str) -> Option<u64> {
    let rest = line.strip_prefix(path)?.strip_prefix([':', '-'])?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let after = &rest[digits..];
    // The search tools put a short edit tag after the number: `12 a3:text`.
    let after = after.strip_prefix(' ').map_or(after, |tagged| {
        tagged.trim_start_matches(|c: char| c.is_ascii_alphanumeric())
    });
    if !after.starts_with([':', '-']) {
        return None;
    }
    rest[..digits].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn becomes(from: &str, to: &str) {
        assert_eq!(headed(from).as_deref(), Some(to));
    }

    #[test]
    fn hits_of_one_file_share_a_path_line() {
        becomes(
            "src/a.rs:3:one\nsrc/a.rs:9:two:2\nsrc/b.rs:1:x\nc.rs:4 k9:fn a\nc.rs:8 a3-}\ndone",
            "src/a.rs\n3:one\n9:two:2\nsrc/b.rs:1:x\nc.rs\n4 k9:fn a\n8 a3-}\ndone",
        );
    }

    #[test]
    fn context_lines_and_separators_stay_in_the_run() {
        becomes(
            "x\na-1.rs-4-l\na-1.rs:5:m\na-1.rs-6-r\n--\na-1.rs-20-l\na-1.rs:21:m\n--\nb.rs:1:z",
            "x\na-1.rs\n4-l\n5:m\n6-r\n--\n20-l\n21:m\n--\nb.rs:1:z",
        );
    }

    #[test]
    fn a_numbered_line_after_a_run_is_kept_apart() {
        becomes("a.rs:1:x\na.rs:2:y\n7:z", "a.rs\n1:x\n2:y\n\n7:z");
        becomes("C:\\p\\a.rs:1:x\nC:\\p\\a.rs:2:y", "C:\\p\\a.rs\n1:x\n2:y");
    }

    #[test]
    fn other_text_is_left_alone() {
        for text in [
            "",
            "a.rs:1:x",
            "a.rs:2:x\na.rs:2:y",
            "a.rs:5:x\na.rs:2:y",
            "a.rs-1-x\na.rs-2-y",
            "a.rs:10\na.rs:12",
            "a.rs:1 +0x1d\na.rs:2 +0x1d",
            "10:12:01 up\n10:13:02 down",
            "2026/01/02:10:11 a\n2026/01/02:11:11 b",
            "[02/Jan/2026:10:11:12] a\n[02/Jan/2026:11:11:12] b",
            "see a.rs:1:x\nsee a.rs:2:x",
            "db/2024-01-02-a.sql\ndb/2024-02-03-b.sql",
            "a.rs:99999999999999999999:x\na.rs:99999999999999999999:y",
        ] {
            assert_eq!(headed(text), None, "{text}");
        }
    }

    #[test]
    fn only_tool_messages_with_runs_are_copied() {
        let hits = "a.rs:1:x\na.rs:2:y";
        let msg = |role, content| Message {
            role,
            content,
            tool_call_id: None,
            name: None,
            created_at: None,
        };
        let text = |s: &str| MessageContent::Text(s.into());
        let blocks = |s: &str| {
            MessageContent::Blocks(vec![
                ContentBlock::Text { text: "t".into() },
                ContentBlock::ToolResult {
                    tool_use_id: "1".into(),
                    content: s.into(),
                    is_error: None,
                },
            ])
        };
        let plain = [
            msg(Role::User, text(hits)),
            msg(Role::Tool, text("ok")),
            msg(Role::Tool, blocks("ok")),
        ];
        assert!(headed_messages(&plain).is_none());

        let found = [
            msg(Role::User, text(hits)),
            msg(Role::Tool, text(hits)),
            msg(Role::Tool, blocks(hits)),
        ];
        let out = headed_messages(&found).unwrap_or_default();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].content.as_text(), Some(hits));
        assert_eq!(out[1].content.as_text(), Some("a.rs\n1:x\n2:y"));
        assert_eq!(
            format!("{:?}", out[2].content),
            format!("{:?}", blocks("a.rs\n1:x\n2:y"))
        );
    }
}
