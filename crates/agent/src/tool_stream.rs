//! Assemble tool calls from streaming LLM events.
//!
//! OpenAI-compatible APIs send tool calls as:
//! 1. First chunk: `id` + `name` + empty/partial `arguments`
//! 2. Later chunks: `index` + argument JSON fragments
//!
//! Anthropic sends `ToolUse` then `ToolUseDelta` with empty id.
//! This assembler merges both styles into final `ToolCall` values with
//! parsed JSON object arguments.

use std::collections::HashMap;

use serde_json::Value;
use whycodes_core::types::ToolCall;
use whycodes_llm::openai_compat::parse_tool_arguments;

/// Builds [`ToolCall`]s from interleaved `ToolUse` / `ToolUseDelta` events.
#[derive(Debug, Default)]
pub struct ToolCallAssembler {
    calls: Vec<ToolCall>,
    arg_bufs: Vec<String>,
    /// Real call id or OpenAI index string → index into `calls`.
    keys: HashMap<String, usize>,
    active: Option<usize>,
}

impl ToolCallAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Handle a tool-call start (or a full non-streamed tool use).
    ///
    /// A start whose `id` is already open continues that call: some gateways
    /// (grokv) repeat `id` + `name` on every chunk of the same call, which
    /// used to split one call into an empty-argument call plus the real one.
    pub fn on_tool_use(&mut self, id: String, name: String, input: Value) {
        if !id.is_empty()
            && let Some(&i) = self.keys.get(&id)
        {
            self.continue_tool_use(i, name, input);
            return;
        }
        let idx = self.calls.len();
        let mut buf = String::new();
        let mut pre_parsed: Option<Value> = None;

        match &input {
            Value::String(s) => buf.push_str(s),
            Value::Object(m) if !m.is_empty() => {
                // Already a complete object (Anthropic sometimes / complete API).
                pre_parsed = Some(input);
            }
            Value::Null | Value::Object(_) => {}
            other => buf.push_str(&other.to_string()),
        }

        self.calls.push(ToolCall {
            id: id.clone(),
            name,
            arguments: pre_parsed.unwrap_or(Value::Null),
        });
        self.arg_bufs.push(buf);
        self.active = Some(idx);
        if !id.is_empty() {
            self.keys.insert(id, idx);
        }
        // Sequential OpenAI index: first call → "0", second → "1", …
        self.keys.insert(idx.to_string(), idx);
    }

    /// A repeated start for call `i`: merge its arguments instead of opening a
    /// new call. A fragment that repeats the whole buffer so far (cumulative
    /// streams) replaces it; anything else is appended.
    fn continue_tool_use(&mut self, i: usize, name: String, input: Value) {
        if self.calls[i].name.is_empty() {
            self.calls[i].name = name;
        }
        let fragment = match input {
            Value::String(s) => s,
            Value::Object(m) if !m.is_empty() => {
                self.calls[i].arguments = Value::Object(m);
                self.arg_bufs[i].clear();
                String::new()
            }
            Value::Null | Value::Object(_) => String::new(),
            other => other.to_string(),
        };
        let buf = &mut self.arg_bufs[i];
        if !buf.is_empty() && fragment.starts_with(buf.as_str()) {
            *buf = fragment;
        } else {
            buf.push_str(&fragment);
        }
        self.active = Some(i);
    }

    /// Append a JSON fragment to the matching tool call.
    ///
    /// Matching order:
    /// 1. Exact id or index key in `keys`
    /// 2. Numeric id as `calls` index
    /// 3. Last active tool (Anthropic deltas use empty id)
    pub fn on_tool_use_delta(&mut self, id: &str, fragment: &str) {
        if fragment.is_empty() {
            return;
        }

        let target = if !id.is_empty() {
            self.keys
                .get(id)
                .copied()
                .or_else(|| id.parse::<usize>().ok().filter(|&i| i < self.calls.len()))
        } else {
            None
        }
        .or(self.active);

        let Some(i) = target else {
            return;
        };
        self.arg_bufs[i].push_str(fragment);
        self.active = Some(i);
        if !id.is_empty() {
            self.keys.entry(id.to_string()).or_insert(i);
        }
    }

    /// Finalize: parse argument buffers into JSON objects.
    pub fn finish(self) -> Vec<ToolCall> {
        let mut calls = self.calls;
        for (i, tc) in calls.iter_mut().enumerate() {
            let buf = &self.arg_bufs[i];
            if !buf.is_empty() {
                tc.arguments = parse_tool_arguments(&Value::String(buf.clone()));
            } else if tc.arguments.is_null() {
                tc.arguments = Value::Object(Default::default());
            }
            if tc.id.is_empty() {
                tc.id = whycodes_core::fallback_tool_call_id(i);
            }
            canonical_arguments(tc);
        }
        calls
    }

    /// Snapshot of (id, name, raw arg buffer) for speculative early tool I/O.
    pub fn pending_snapshots(&self) -> Vec<(String, String, String)> {
        self.calls
            .iter()
            .enumerate()
            .map(|(i, tc)| {
                let buf = if !self.arg_bufs[i].is_empty() {
                    self.arg_bufs[i].clone()
                } else if !tc.arguments.is_null() {
                    // Complete object already present (Anthropic non-streamed).
                    serde_json::to_string(&tc.arguments).unwrap_or_default()
                } else {
                    String::new()
                };
                (tc.id.clone(), tc.name.clone(), buf)
            })
            .collect()
    }

    /// After a delta, return the updated (id, name, buf) for the active call.
    pub fn last_updated(&self) -> Option<(String, String, String)> {
        let i = self.active?;
        let tc = self.calls.get(i)?;
        let buf = if !self.arg_bufs[i].is_empty() {
            self.arg_bufs[i].clone()
        } else if !tc.arguments.is_null() {
            serde_json::to_string(&tc.arguments).unwrap_or_default()
        } else {
            String::new()
        };
        Some((tc.id.clone(), tc.name.clone(), buf))
    }
}

/// Built-in tools whose file argument is `path`.
const PATH_TOOLS: &[&str] = &[
    "read",
    "write",
    "edit",
    "list",
    "code_mode",
    "external_directory",
];
/// Argument names models trained on other tool sets send: the tools that take
/// the argument, its real name, and the names accepted for it. Only names with
/// the same meaning and unit belong here (`timeout_ms` does not).
const ARGUMENT_ALIASES: &[(&[&str], &str, &[&str])] = &[
    (PATH_TOOLS, "path", &["file_path", "filepath", "file"]),
    (&["bash", "shell"], "command", &["cmd"]),
    (
        &["bash", "shell"],
        "timeout",
        &["timeoutSeconds", "timeout_seconds", "timeout_secs"],
    ),
    (
        &["edit"],
        "old_string",
        &["old_str", "oldString", "old_text"],
    ),
    (
        &["edit"],
        "new_string",
        &["new_str", "newString", "new_text"],
    ),
];

/// Rename aliased arguments of the built-in tools, before any gate reads
/// them. The real name wins when both are sent. MCP and plugin tools keep
/// their own names.
fn canonical_arguments(tc: &mut ToolCall) {
    for (tools, name, aliases) in ARGUMENT_ALIASES {
        if tools.contains(&tc.name.as_str())
            && let Value::Object(args) = &mut tc.arguments
            && !args.contains_key(*name)
            && let Some(value) = aliases.iter().find_map(|k| args.remove(*k))
        {
            args.insert((*name).into(), value);
        }
    }
}

#[cfg(test)]
#[path = "tool_stream_tests.rs"]
mod tests;
